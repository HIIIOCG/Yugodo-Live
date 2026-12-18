//! Which AIs are changing the window, and which conversation each one is.
//!
//! An AI joins once (`POST /api/agents/join`) with its name and, when its
//! tool tells it, the conversation it runs in (for Claude Code the
//! `CLAUDE_CODE_SESSION_ID` and `CLAUDE_CODE_HOST_SESSION_ID` environment
//! variables). It gets an id back and sends it as the `X-Agent` header with
//! every later request. The window then:
//!
//! * records the author of every undo step the AI makes ([`Author`]);
//! * shows each active AI in the 3D view with its colour, name and last
//!   change, and its cursor where its injected mouse input is;
//! * lists them in `GET /api/agents` and `GET /api/window` (`agents`).
//!
//! What an AI says about itself is not checked: the interface only listens on
//! 127.0.0.1, so anything that can reach it runs on this computer anyway.
//! Joining again with the same `session` gives back the same id, so a tool can
//! join before every call without piling up entries.

use crate::Res;
use crate::nodes::ParamChange;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// An AI counts as active (shown in the window) this long after its last
/// request.
pub const ACTIVE_FOR: Duration = Duration::from_secs(120);
/// An AI is forgotten this long after its last request.
pub const FORGET_AFTER: Duration = Duration::from_secs(30 * 60);
/// The card an AI just changed is marked in the panel this long.
pub const MARK_FOR: Duration = Duration::from_secs(10);
/// Most AIs remembered at once; the one seen longest ago goes first.
pub const MAX_AGENTS: usize = 32;

const MAX_NAME: usize = 64;
const MAX_TEXT: usize = 256;

/// Colours given out in turn, readable on the dark 3D view.
const PALETTE: [[u8; 3]; 8] = [
    [255, 138, 76],
    [92, 184, 255],
    [130, 222, 120],
    [236, 120, 220],
    [255, 214, 82],
    [120, 230, 220],
    [190, 150, 255],
    [255, 112, 128],
];

/// What an AI says about itself when it joins.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct JoinRequest {
    /// Shown in the window, for example "Claude Code" or "Codex".
    pub name: String,
    /// Kind and version, for example `AI_AGENT` (`claude-code_2-1-330_agent`).
    #[serde(default)]
    pub agent: Option<String>,
    /// Exact conversation to reopen after a user gesture in this window.
    #[serde(default)]
    pub chat_url: Option<String>,
    /// The conversation's id (Claude Code: `CLAUDE_CODE_SESSION_ID`).
    #[serde(default)]
    pub session: Option<String>,
    /// The conversation's id in the desktop app's sidebar
    /// (Claude Code: `CLAUDE_CODE_HOST_SESSION_ID`, `local_…`).
    #[serde(default)]
    pub host_session: Option<String>,
    /// What the conversation is about, in a few words.
    #[serde(default)]
    pub title: Option<String>,
    /// The folder the AI works in.
    #[serde(default)]
    pub cwd: Option<String>,
    /// The AI's own process (Claude Code: `CLAUDE_PID`).
    #[serde(default)]
    pub pid: Option<u32>,
}

/// Who made an undo step; kept with the step even after the AI is forgotten.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Author {
    pub id: String,
    #[serde(skip)]
    chat_url: Option<String>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone)]
struct Agent {
    id: String,
    request: JoinRequest,
    color: [u8; 3],
    joined: Instant,
    seen: Instant,
    /// Requests sent with this id.
    requests: u64,
    /// Undo steps this AI made.
    changes: u64,
    /// What it last did, and when.
    last_action: Option<(String, Instant)>,
    /// The parameters its last undo step changed.
    last_changes: Vec<ParamChange>,
    /// Parameters it changed lately, newest last (for the panel's marks).
    recent: Vec<(ParamChange, Instant)>,
    /// Its injected mouse, in physical pixels inside the window.
    cursor: Option<([f32; 2], Instant)>,
}

/// One AI as `GET /api/agents` lists it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AgentView {
    pub id: String,
    pub name: String,
    pub agent: Option<String>,
    pub session: Option<String>,
    pub host_session: Option<String>,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub pid: Option<u32>,
    /// `#rrggbb`, the colour the window shows it in.
    pub color: String,
    pub active: bool,
    pub joined_s_ago: f64,
    pub seen_s_ago: f64,
    pub requests: u64,
    pub changes: u64,
    pub last_action: Option<String>,
    pub last_action_s_ago: Option<f64>,
    /// The parameters its last undo step changed (`node`, `param`,
    /// `before`, `after`).
    pub last_changes: Vec<ParamChange>,
    pub cursor: Option<[f32; 2]>,
}

/// What the window draws for one active AI.
#[derive(Debug, Clone, PartialEq)]
pub struct Badge {
    /// The AI's id: its cursor keeps its place between frames by it.
    pub id: String,
    pub name: String,
    pub title: Option<String>,
    pub color: [u8; 3],
    pub last_action: Option<String>,
    pub last_action_s_ago: Option<f64>,
    /// The parameters its last undo step changed.
    pub last_changes: Vec<ParamChange>,
    /// Physical pixels inside the window.
    pub cursor: Option<[f32; 2]>,
    /// How long ago the injected mouse last moved, in seconds.
    pub cursor_s_ago: Option<f64>,
    /// The node (card) it changed last, and how long ago, in the last
    /// [`MARK_FOR`]: its cursor goes there.
    pub target: Option<(String, f64)>,
}

#[derive(Debug, Default)]
pub struct Registry {
    agents: Vec<Agent>,
    joins: u64,
    last_chat: Option<String>,
}

pub type Shared = Arc<Mutex<Registry>>;

pub fn shared() -> Shared {
    Arc::new(Mutex::new(Registry::default()))
}

pub fn lock(shared: &Shared) -> MutexGuard<'_, Registry> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Trim, drop control characters, refuse what is too long.
fn clean(text: Option<String>, field: &str, max: usize) -> Res<Option<String>> {
    let Some(text) = text else { return Ok(None) };
    let text: String = text.trim().chars().filter(|c| !c.is_control()).collect();
    if text.chars().count() > max {
        return Err(format!("{field} is longer than {max} characters"));
    }
    Ok((!text.is_empty()).then_some(text))
}

/// Resolve under the registry lock, then release it before calling the OS.
pub(crate) fn return_to_chat(agents: &Shared, open: impl FnOnce(&str) -> Res<()>) -> Result<(), (u16, String)> {
    let target = lock(agents).last_chat().map(str::to_owned)
        .ok_or_else(|| (409, "No exact chat is registered for the last operator.".to_owned()))?;
    open(&target).map_err(|error| (503, error))
}

/// Open only the registered conversation, using the OS URI handler directly.
pub(crate) fn open_chat(url: &str) -> Res<()> {
    if !crate::chat_target::valid(url) {
        return Err("Invalid chat address.".into());
    }
    #[cfg(windows)]
    {
        use std::ptr::null;
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let target: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
        // ShellExecute's default verb dispatches the URI to its registered handler.
        let result = unsafe { ShellExecuteW(std::ptr::null_mut(), null(), target.as_ptr(), null(), null(), SW_SHOWNORMAL) };
        if result as isize <= 32 {
            return Err(format!("Could not open the registered chat (OS code {}).", result as isize));
        }
    }
    #[cfg(not(windows))]
    {
        let program = if cfg!(target_os = "macos") { "/usr/bin/open" } else { "xdg-open" };
        let status = std::process::Command::new(program).arg(url).status()
            .map_err(|e| format!("Could not open the registered chat: {e}"))?;
        if !status.success() {
            return Err("No application opened the registered chat.".into());
        }
    }
    Ok(())
}

fn hex(color: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2])
}

fn ago(now: Instant, then: Instant) -> f64 {
    (now.saturating_duration_since(then).as_secs_f64() * 10.0).round() / 10.0
}

impl Agent {
    fn author(&self) -> Author {
        Author {
            id: self.id.clone(),
            chat_url: self.request.chat_url.clone(),
            name: self.request.name.clone(),
            session: self.request.session.clone(),
            host_session: self.request.host_session.clone(),
            title: self.request.title.clone(),
        }
    }

    fn view(&self, now: Instant) -> AgentView {
        AgentView {
            id: self.id.clone(),
            name: self.request.name.clone(),
            agent: self.request.agent.clone(),
            session: self.request.session.clone(),
            host_session: self.request.host_session.clone(),
            title: self.request.title.clone(),
            cwd: self.request.cwd.clone(),
            pid: self.request.pid,
            color: hex(self.color),
            active: now.saturating_duration_since(self.seen) < ACTIVE_FOR,
            joined_s_ago: ago(now, self.joined),
            seen_s_ago: ago(now, self.seen),
            requests: self.requests,
            changes: self.changes,
            last_action: self.last_action.as_ref().map(|(text, _)| text.clone()),
            last_action_s_ago: self.last_action.as_ref().map(|(_, at)| ago(now, *at)),
            last_changes: self.last_changes.clone(),
            cursor: self.cursor.map(|(at, _)| at),
        }
    }
}

impl Registry {
    /// Register an AI, or update the one of the same conversation. Returns
    /// its id.
    pub fn join(&mut self, request: JoinRequest, now: Instant) -> Res<AgentView> {
        let name = clean(Some(request.name), "name", MAX_NAME)?.ok_or("name is empty")?;
        if request.chat_url.as_deref().is_some_and(|url| !crate::chat_target::valid(url)) {
            return Err("chat_url must identify an exact Codex, ChatGPT or Claude chat".into());
        }
        let request = JoinRequest {
            chat_url: request.chat_url,
            name,
            agent: clean(request.agent, "agent", MAX_TEXT)?,
            session: clean(request.session, "session", MAX_TEXT)?,
            host_session: clean(request.host_session, "host_session", MAX_TEXT)?,
            title: clean(request.title, "title", MAX_TEXT)?,
            cwd: clean(request.cwd, "cwd", MAX_TEXT)?,
            pid: request.pid,
        };
        self.forget_old(now);
        let same = request
            .session
            .as_ref()
            .and_then(|session| self.agents.iter().position(|a| a.request.session.as_ref() == Some(session)));
        if let Some(index) = same {
            let agent = &mut self.agents[index];
            // A later join may leave out what an earlier one said.
            let old = std::mem::take(&mut agent.request);
            agent.request = JoinRequest {
                name: request.name,
                chat_url: request.chat_url.or(old.chat_url),
                agent: request.agent.or(old.agent),
                session: request.session,
                host_session: request.host_session.or(old.host_session),
                title: request.title.or(old.title),
                cwd: request.cwd.or(old.cwd),
                pid: request.pid.or(old.pid),
            };
            agent.seen = now;
            return Ok(agent.view(now));
        }
        if self.agents.len() >= MAX_AGENTS
            && let Some(oldest) = self.agents.iter().enumerate().min_by_key(|(_, a)| a.seen).map(|(i, _)| i)
        {
            self.agents.remove(oldest);
        }
        self.joins += 1;
        // Colours go to the first one no active AI is using.
        let used: Vec<[u8; 3]> = self.agents.iter().map(|a| a.color).collect();
        let color = PALETTE
            .iter()
            .copied()
            .find(|c| !used.contains(c))
            .unwrap_or(PALETTE[(self.joins as usize - 1) % PALETTE.len()]);
        let agent = Agent {
            id: format!("agent-{}", self.joins),
            request,
            color,
            joined: now,
            seen: now,
            requests: 0,
            changes: 0,
            last_action: None,
            last_changes: Vec::new(),
            recent: Vec::new(),
            cursor: None,
        };
        let view = agent.view(now);
        self.agents.push(agent);
        Ok(view)
    }

    /// A request came with this id: who it is.
    pub fn touch(&mut self, id: &str, now: Instant) -> Option<Author> {
        self.forget_old(now);
        let agent = self.agents.iter_mut().find(|a| a.id == id)?;
        agent.seen = now;
        agent.requests += 1;
        Some(agent.author())
    }

    /// Snapshot the target at the time of the change, independently of later
    /// joins, reads, expiry or departure. An unidentified writer clears it.
    pub fn operated(&mut self, author: Option<&Author>) {
        self.last_chat = author.and_then(|author| author.chat_url.clone());
    }

    pub fn last_chat(&self) -> Option<&str> {
        self.last_chat.as_deref()
    }

    pub fn leave(&mut self, id: &str) -> bool {
        let before = self.agents.len();
        self.agents.retain(|a| a.id != id);
        self.agents.len() != before
    }

    /// What the AI just did. `changes` are the parameters of the undo step
    /// it made, `None` when it made none.
    pub fn note_action(&mut self, id: &str, text: &str, changes: Option<&[ParamChange]>, now: Instant) {
        if let Some(agent) = self.agents.iter_mut().find(|a| a.id == id) {
            agent.last_action = Some((text.to_string(), now));
            if let Some(changes) = changes {
                agent.changes += 1;
                agent.last_changes = changes.to_vec();
                agent.recent.retain(|(_, at)| now.saturating_duration_since(*at) < MARK_FOR);
                agent.recent.extend(changes.iter().map(|c| (c.clone(), now)));
                let extra = agent.recent.len().saturating_sub(64);
                agent.recent.drain(..extra);
            }
        }
    }

    /// The AI's injected mouse moved (physical pixels inside the window).
    pub fn set_cursor(&mut self, id: &str, at: [f32; 2], now: Instant) {
        if let Some(agent) = self.agents.iter_mut().find(|a| a.id == id) {
            agent.cursor = Some((at, now));
        }
    }

    pub fn list(&self, now: Instant) -> Vec<AgentView> {
        self.agents.iter().map(|a| a.view(now)).collect()
    }

    /// The active AIs, for the window to draw.
    pub fn badges(&self, now: Instant) -> Vec<Badge> {
        self.agents
            .iter()
            .filter(|a| now.saturating_duration_since(a.seen) < ACTIVE_FOR)
            .map(|a| Badge {
                id: a.id.clone(),
                name: a.request.name.clone(),
                title: a.request.title.clone(),
                color: a.color,
                last_action: a.last_action.as_ref().map(|(text, _)| text.clone()),
                last_action_s_ago: a.last_action.as_ref().map(|(_, at)| ago(now, *at)),
                last_changes: a.last_changes.clone(),
                cursor: a
                    .cursor
                    .filter(|(_, at)| now.saturating_duration_since(*at) < ACTIVE_FOR)
                    .map(|(at, _)| at),
                // Not rounded: the window times the cursor's motion by them.
                cursor_s_ago: a.cursor.map(|(_, at)| now.saturating_duration_since(at).as_secs_f64()),
                target: a
                    .recent
                    .last()
                    .filter(|(_, at)| now.saturating_duration_since(*at) < MARK_FOR)
                    .map(|(change, at)| (change.node.clone(), now.saturating_duration_since(*at).as_secs_f64())),
            })
            .collect()
    }

    /// The cards an AI changed in the last [`MARK_FOR`]: node id, and the
    /// AI's colour, name and what it changed there. The newest wins when two
    /// AIs changed the same card.
    pub fn marks(&self, now: Instant) -> Vec<(String, Mark)> {
        // Every recent change of every AI, newest first.
        let mut recent: Vec<(&Agent, &ParamChange, Instant)> = self
            .agents
            .iter()
            .flat_map(|a| a.recent.iter().map(move |(c, at)| (a, c, *at)))
            .filter(|(_, _, at)| now.saturating_duration_since(*at) < MARK_FOR)
            .collect();
        recent.sort_by_key(|(_, _, at)| std::cmp::Reverse(*at));
        let mut marks: Vec<(String, Mark)> = Vec::new();
        for &(agent, change, _) in &recent {
            if marks.iter().any(|(node, _)| *node == change.node) {
                continue;
            }
            // That AI's latest value of each parameter of this card.
            let mut params: Vec<(&str, &serde_json::Value)> = Vec::new();
            for &(a, c, _) in &recent {
                if a.id == agent.id && c.node == change.node && !params.iter().any(|(p, _)| *p == c.param) {
                    params.push((&c.param, &c.after));
                }
            }
            let text: Vec<String> = params.iter().map(|(p, v)| format!("{p} → {}", short_value(v))).collect();
            marks.push((
                change.node.clone(),
                Mark { name: agent.request.name.clone(), color: agent.color, text: text.join(", ") },
            ));
        }
        marks
    }

    fn forget_old(&mut self, now: Instant) {
        self.agents.retain(|a| now.saturating_duration_since(a.seen) < FORGET_AFTER);
    }
}

/// A card an AI just changed, for the panel.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub name: String,
    pub color: [u8; 3],
    /// `yaw → 77`: the parameters of that card it changed, new values.
    pub text: String,
}

fn cut(text: String) -> String {
    let short: String = text.chars().take(24).collect();
    if short.len() < text.len() { format!("{short}…") } else { short }
}

/// A value as short text: numbers with at most two decimals, text cut.
pub fn short_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() != 0.0 => {
                let text = format!("{f:.2}");
                text.trim_end_matches('0').trim_end_matches('.').to_string()
            }
            Some(f) => format!("{f}"),
            None => n.to_string(),
        },
        serde_json::Value::Bool(true) => "on".into(),
        serde_json::Value::Bool(false) => "off".into(),
        serde_json::Value::Null => "-".into(),
        serde_json::Value::String(text) => cut(text.clone()),
        other => cut(other.to_string()),
    }
}

/// `30 → 77`.
pub fn change_values(change: &ParamChange) -> String {
    format!("{} → {}", short_value(&change.before), short_value(&change.after))
}

/// `camera.yaw 30 → 77`.
pub fn describe(change: &ParamChange) -> String {
    format!("{}.{} {}", change.node, change.param, change_values(change))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(name: &str, session: Option<&str>) -> JoinRequest {
        JoinRequest {
            name: name.to_string(),
            session: session.map(str::to_string),
            ..JoinRequest::default()
        }
    }

    #[test]
    fn joining_or_reading_never_redirects_an_existing_return_target() {
        let now = Instant::now();
        let mut registry = Registry::default();
        let exact = "codex://threads/11111111-1111-4111-8111-111111111111";
        let mut same = request("Codex", Some("working"));
        same.chat_url = Some(exact.into());
        let id = registry.join(same.clone(), now).unwrap().id;
        let active = registry.touch(&id, now).unwrap();
        registry.operated(Some(&active));
        same.chat_url = Some("https://example.com".into());
        assert!(registry.join(same.clone(), now).is_err());
        same.chat_url = None;
        registry.join(same, now).unwrap();
        registry.join(request("Another AI", Some("reader")), now).unwrap();
        registry.list(now);
        registry.leave(&id);
        assert_eq!(registry.last_chat(), Some(exact));
        assert!(serde_json::to_value(&active).unwrap().get("chat_url").is_none());
        assert!(open_chat("file:///tmp/anything").is_err());
    }

    #[test]
    fn joining_again_from_the_same_conversation_keeps_the_id() {
        let mut registry = Registry::default();
        let now = Instant::now();
        let a = registry.join(request("Claude Code", Some("s1")), now).unwrap();
        let b = registry.join(request("Codex", Some("s2")), now).unwrap();
        assert_ne!(a.id, b.id);
        assert_ne!(a.color, b.color);
        let mut again = request("Claude Code", Some("s1"));
        again.title = Some("場景燈光".into());
        let a2 = registry.join(again, now).unwrap();
        assert_eq!(a2.id, a.id);
        assert_eq!(a2.title.as_deref(), Some("場景燈光"));
        // Leaving the title out later keeps it.
        let a3 = registry.join(request("Claude Code", Some("s1")), now).unwrap();
        assert_eq!(a3.title.as_deref(), Some("場景燈光"));
        assert_eq!(registry.list(now).len(), 2);
        // Without a session every join is a new AI.
        let c = registry.join(request("Cursor", None), now).unwrap();
        let d = registry.join(request("Cursor", None), now).unwrap();
        assert_ne!(c.id, d.id);
    }

    #[test]
    fn requests_name_their_author_and_old_agents_are_forgotten() {
        let mut registry = Registry::default();
        let start = Instant::now();
        let mut join = request("Claude Code", Some("s1"));
        join.host_session = Some("local_x".into());
        let id = registry.join(join, start).unwrap().id;
        let author = registry.touch(&id, start).unwrap();
        assert_eq!(author.name, "Claude Code");
        assert_eq!(author.host_session.as_deref(), Some("local_x"));
        assert!(registry.touch("agent-99", start).is_none());
        let change = ParamChange {
            node: "camera".into(),
            param: "yaw".into(),
            before: serde_json::json!(30.0),
            after: serde_json::json!(77.25),
        };
        registry.note_action(&id, "攝影機", Some(std::slice::from_ref(&change)), start);
        assert_eq!(describe(&change), "camera.yaw 30 → 77.25");
        assert_eq!(short_value(&serde_json::json!(true)), "on");
        let marks = registry.marks(start);
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].0, "camera");
        assert_eq!(marks[0].1.text, "yaw → 77.25");
        // A later change of another card: both stay marked, newest first.
        let light = ParamChange {
            node: "light".into(),
            param: "azimuth".into(),
            before: serde_json::json!(0.0),
            after: serde_json::json!(120.0),
        };
        let soon = start + Duration::from_secs(1);
        registry.note_action(&id, "光", Some(std::slice::from_ref(&light)), soon);
        let marks = registry.marks(soon);
        assert_eq!(marks.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["light", "camera"]);
        registry.note_action(&id, "攝影機", Some(std::slice::from_ref(&change)), start);
        assert!(registry.marks(soon + MARK_FOR).is_empty());
        registry.set_cursor(&id, [10.0, 20.0], start);
        let badges = registry.badges(start);
        assert_eq!(badges.len(), 1);
        assert_eq!(badges[0].cursor, Some([10.0, 20.0]));
        assert_eq!(badges[0].last_action.as_deref(), Some("攝影機"));
        assert_eq!(badges[0].last_changes, vec![change]);
        assert_eq!(registry.list(start)[0].changes, 3);
        assert_eq!(badges[0].target.as_ref().map(|(n, _)| n.as_str()), Some("camera"));
        // Quiet for a while: still listed, no longer shown.
        let later = start + ACTIVE_FOR + Duration::from_secs(1);
        assert!(registry.badges(later).is_empty());
        assert!(!registry.list(later)[0].active);
        // Quiet for long: forgotten.
        assert!(registry.touch(&id, start + FORGET_AFTER).is_none());
        assert!(registry.list(start + FORGET_AFTER).is_empty());
    }

    #[test]
    fn join_checks_what_it_is_told() {
        let mut registry = Registry::default();
        let now = Instant::now();
        assert!(registry.join(request("  ", None), now).is_err());
        assert!(registry.join(request(&"x".repeat(65), None), now).is_err());
        let view = registry.join(request(" Claude\u{7}Code ", None), now).unwrap();
        assert_eq!(view.name, "ClaudeCode");
        assert!(registry.leave(&view.id));
        assert!(!registry.leave(&view.id));
        for i in 0..MAX_AGENTS + 3 {
            registry.join(request(&format!("ai {i}"), None), now).unwrap();
        }
        assert_eq!(registry.list(now).len(), MAX_AGENTS);
    }
}

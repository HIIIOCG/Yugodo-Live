//! Auto UI: the suggestion bubbles that float over the 3D view and the
//! chat panel, chosen from what the window is showing right now.
//!
//! This module is the one place that decides which suggestions exist and
//! how they are walked through. The window hands it [`Facts`] (a few typed
//! values read from its live state) a few times a second; the [`Engine`]
//! applies a small table of rules and keeps an ordered list of at most
//! [`MAX_SUGGESTIONS`] suggestions. The first round ([`ROOT`]) has up to four
//! direct actions followed by "Talk to AI"; each detail round fits three or four bubbles.
//! Bubbles navigate, edit a message, show a picker, or apply a checked choice. The window draws the round it is in, the control
//! interface publishes everything (`GET /api/window/suggestions`), the chat
//! panel reads it over its direct line (`GET /panel/suggestions`) and the
//! AI reads it with the `yugodo_suggestions` tool: the same ids, order and
//! text everywhere.
//!
//! Nothing in here touches the window, the GPU or the network, and time is
//! always passed in, so the rules run in unit tests as they run in the app.
//!
//! What the engine remembers:
//! * between runs ([`Memory`], saved in the user's preferences.json): the
//!   switch, the suggestions the user closed, the setups that are finished
//!   and whether the bubbles are folded into their button;
//! * for this run only: when the stage settled, which suggestions are
//!   resting after a click (their setup is open), what the stage looked
//!   like when the run started (to notice that the user changed it), and
//!   the round the window is in.

use crate::i18n::Lang;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// Version of the published shape ([`Snapshot`]).
pub const SCHEMA_VERSION: u32 = 3;
/// Suggestions offered at once, at most.
pub const MAX_SUGGESTIONS: usize = 5;
/// Initial setup offers four direct actions plus the chat bubble.
pub const MAX_ROOT_BUBBLES: usize = 5;
/// A detail round has at most four bubbles, including chat and back.
pub const MAX_BUBBLES: usize = 4;
/// The first round.
pub const ROOT: &str = "root";
/// The composer and prompts linked from every round.
pub const TALK_AI: &str = "talk_ai";
/// A "back" bubble's id.
pub const BACK: &str = "back";
/// The stage must stay loaded this long before the first cards come up.
pub const SETTLE: Duration = Duration::from_millis(800);
/// After a click opened a card's setup, the card rests this long; it
/// comes back when the setup is still not done then.
pub const COOLDOWN: Duration = Duration::from_secs(30);

/// The cards there are. The order here is not the order shown
/// ([`Id::priority`] is).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Id {
    AddCharacter,
    PairPhone,
    TrackBody,
    ChangeCharacter,
    ChangeScene,
    CheckFraming,
}

impl Id {
    pub const ALL: [Id; 6] = [Id::AddCharacter, Id::PairPhone, Id::TrackBody, Id::ChangeCharacter, Id::ChangeScene, Id::CheckFraming];

    /// The stable name: in the API, the preferences file and the panel.
    pub fn as_str(self) -> &'static str {
        match self {
            Id::AddCharacter => "add_character",
            Id::PairPhone => "pair_phone",
            Id::TrackBody => "track_body",
            Id::ChangeCharacter => "change_character",
            Id::ChangeScene => "change_scene",
            Id::CheckFraming => "check_framing",
        }
    }

    pub fn parse(text: &str) -> Option<Id> {
        Id::ALL.into_iter().find(|id| id.as_str() == text)
    }

    /// Higher comes first.
    pub fn priority(self) -> u32 {
        match self {
            Id::AddCharacter => 100,
            Id::PairPhone => 90,
            Id::TrackBody => 80,
            Id::ChangeCharacter => 70,
            Id::ChangeScene => 60,
            Id::CheckFraming => 55,
        }
    }

    /// Name of the card's icon (Lucide); the window and the panel each map
    /// it to their own drawing.
    pub fn icon(self) -> &'static str {
        match self {
            Id::AddCharacter => "user-plus",
            Id::PairPhone => "smartphone",
            Id::TrackBody => "webcam",
            Id::ChangeCharacter => "users",
            Id::ChangeScene => "layers",
            Id::CheckFraming => "camera",
        }
    }

    pub fn title(self) -> Text {
        match self {
            Id::AddCharacter => Text::new("加入角色", "Add a character"),
            Id::PairPhone => Text::new("連接手機做臉部追蹤", "Connect phone for face tracking"),
            Id::TrackBody => Text::new("用 webcam 捕捉身體動作", "Track body with webcam"),
            Id::ChangeCharacter => Text::new("更換角色", "Change character"),
            Id::ChangeScene => Text::new("更換場景", "Change scene"),
            Id::CheckFraming => Text::new("預覽構圖", "Preview framing"),
        }
    }

    /// One short line saying what the card is for.
    pub fn hint(self) -> Text {
        match self {
            Id::AddCharacter => Text::new("舞台上還沒有角色，選一個放上來", "The stage is empty. Pick a character to put on it."),
            Id::PairPhone => Text::new("用 iPhone 掃 QR code，角色就會跟著你的表情", "Scan a QR code with your iPhone and the character follows your face."),
            Id::TrackBody => Text::new("選一台攝影機，角色會跟著你的上半身和手動", "Pick a camera and the character follows your upper body and hands."),
            Id::ChangeCharacter => Text::new("換成清單裡的其他角色", "Switch to another character from the list."),
            Id::ChangeScene => Text::new("把空的攝影棚換成一個場景", "Swap the empty studio for a scene."),
            Id::CheckFraming => Text::new("比較全身和臉部特寫，選一個鏡位", "Compare the full-body and face shots and pick one."),
        }
    }

    /// What the user can say to the AI to get the same thing done in chat.
    pub fn prompt(self) -> Text {
        match self {
            Id::AddCharacter => Text::new("請帶我選一個角色放到舞台上。", "Help me choose a character for the stage."),
            Id::PairPhone => Text::new("請帶我用 iPhone 設定這個角色的臉部追蹤。", "Help me set up iPhone face tracking for this character."),
            Id::TrackBody => Text::new("請帶我用 webcam 設定這個角色的身體動作捕捉。", "Help me set up webcam body tracking for this character."),
            Id::ChangeCharacter => Text::new("請列出我可以切換的角色，讓我選一個。", "Show me the characters I can switch to."),
            Id::ChangeScene => Text::new("請列出可用的場景，讓我選一個切換。", "Show me the available scenes and let me choose one."),
            Id::CheckFraming => Text::new("請讓我比較全身和臉部構圖，我想自己選。", "Help me compare body and face framing so I can choose a shot."),
        }
    }

    /// The round this suggestion's bubble leads to.
    pub fn round(self) -> &'static str {
        match self {
            Id::AddCharacter | Id::ChangeCharacter => "character",
            Id::PairPhone => "phone",
            Id::TrackBody => "body",
            Id::ChangeScene => "scene",
            Id::CheckFraming => "framing",
        }
    }

    /// The operation reached from this bubble. Entering a round alone never starts tracking.
    pub fn action(self) -> Action {
        match self {
            Id::PairPhone => Action { kind: "inline", target: "face_tracking", needs_window: false, choices_from: None, choices: Vec::new() },
            Id::TrackBody => Action { kind: "choose", target: "body_tracking", needs_window: false, choices_from: None, choices: Vec::new() },
            Id::AddCharacter | Id::ChangeCharacter => Action { kind: "choose", target: "character", needs_window: false, choices_from: Some("models"), choices: Vec::new() },
            Id::ChangeScene => Action { kind: "choose", target: "scene", needs_window: false, choices_from: Some("scenes"), choices: Vec::new() },
            Id::CheckFraming => Action {
                kind: "choose",
                target: "framing",
                needs_window: false,
                choices_from: None,
                choices: vec![
                    Choice { value: FRAMING_BODY, label: Text::new("全身", "Full body") },
                    Choice { value: FRAMING_FACE, label: Text::new("臉部", "Face") },
                    Choice { value: FRAMING_KEEP, label: Text::new("維持現在", "Keep current") },
                ],
            },
        }
    }
}

/// The framing card's choices.
pub const FRAMING_BODY: &str = "body";
pub const FRAMING_FACE: &str = "face";
pub const FRAMING_KEEP: &str = "keep";

/// The same text in the two interface languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Text {
    #[serde(rename = "zh-TW")]
    pub zh_tw: &'static str,
    pub en: &'static str,
}

impl Text {
    pub const fn new(zh_tw: &'static str, en: &'static str) -> Text {
        Text { zh_tw, en }
    }

    pub fn get(&self, lang: Lang) -> &'static str {
        match lang {
            Lang::ZhTw => self.zh_tw,
            Lang::En => self.en,
        }
    }
}

/// The language a surface shows the cards in, from a locale it was given
/// (the chat app's `hostContext.locale`) or, without one, a fallback (the
/// browser's or the window's own language). As the panel does: Traditional
/// Chinese for zh-TW / zh-HK / zh-MO / zh-Hant and a bare `zh`; English for
/// everything else, Simplified Chinese included.
pub fn pick_lang(locale: Option<&str>, fallback: Option<&str>) -> Lang {
    fn of(locale: &str) -> Option<Lang> {
        let l = locale.trim().to_ascii_lowercase().replace('_', "-");
        if l.is_empty() {
            return None;
        }
        let parts: Vec<&str> = l.split('-').collect();
        if parts[0] != "zh" {
            return Some(Lang::En);
        }
        let has = |tags: &[&str]| parts[1..].iter().any(|p| tags.contains(p));
        Some(if has(&["hans", "cn", "sg", "my"]) && !has(&["hant"]) { Lang::En } else { Lang::ZhTw })
    }
    locale.and_then(of).or_else(|| fallback.and_then(of)).unwrap_or(Lang::En)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub value: &'static str,
    pub label: Text,
}

/// What a click on a card does, for whoever draws it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Action {
    /// `inline`: show the setup inside the bubble. `choose`: browse and apply one offered value.
    pub kind: &'static str,
    /// `face_tracking`, `body_tracking`, `character`, `scene`, `framing`.
    pub target: &'static str,
    /// Compatibility with older panels. Inline flows set this to false.
    pub needs_window: bool,
    /// Where the values to choose from are listed: `models`
    /// (`GET /api/models`) or `scenes` (the window status' `scenes`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choices_from: Option<&'static str>,
    /// The values themselves, when they are few and fixed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Choice>,
}

/// One card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Suggestion {
    pub id: &'static str,
    pub priority: u32,
    pub icon: &'static str,
    pub title: Text,
    pub hint: Text,
    pub prompt: Text,
    pub action: Action,
}

impl From<Id> for Suggestion {
    fn from(id: Id) -> Suggestion {
        Suggestion { id: id.as_str(), priority: id.priority(), icon: id.icon(), title: id.title(), hint: id.hint(), prompt: id.prompt(), action: id.action() }
    }
}

/// What every surface reads: the cards to show now, in order.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Snapshot {
    /// Exactly one live chat panel can receive a user-authored draft.
    pub chat_available: bool,
    /// A newly added feature has a brief, passive hint on each surface.
    pub feature_tip: bool,
    pub ai_generation: u64,
    pub schema_version: u32,
    /// Goes up whenever the list or the switch changes. An action names the
    /// revision it was clicked in; an older one is refused.
    pub revision: u64,
    /// The Auto UI switch.
    pub enabled: bool,
    /// The window's interface language (`zh-TW` or `en`); the panel shows
    /// the chat app's language instead.
    pub language: &'static str,
    /// The window is out of sight in the tray: a card whose action
    /// `needs_window` brings it forward.
    pub window_hidden: bool,
    /// Cards the user closed or finished that "show suggestions again"
    /// would bring back.
    pub remembered: usize,
    pub suggestions: Vec<Suggestion>,
    /// The same suggestions as bubbles to walk through, round by round.
    pub menu: Menu,
}

impl Default for Snapshot {
    fn default() -> Snapshot {
        Snapshot { ai_generation: 0, chat_available: false, feature_tip: false, schema_version: SCHEMA_VERSION, revision: 0, enabled: true, language: Lang::En.code(), window_hidden: false, remembered: 0, suggestions: Vec::new(), menu: Menu::default() }
    }
}

/// Text in the two interface languages that is not fixed (a character's
/// title is the same in both).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Words {
    #[serde(rename = "zh-TW")]
    pub zh_tw: String,
    pub en: String,
}

impl Words {
    pub fn same(text: &str) -> Words {
        Words { zh_tw: text.to_string(), en: text.to_string() }
    }

    pub fn get(&self, lang: Lang) -> &str {
        match lang {
            Lang::ZhTw => &self.zh_tw,
            Lang::En => &self.en,
        }
    }
}

impl From<Text> for Words {
    fn from(text: Text) -> Words {
        Words { zh_tw: text.zh_tw.to_string(), en: text.en.to_string() }
    }
}

/// What a leaf bubble does: the suggestion it belongs to and, when the user
/// picked one, the value. The window checks both again when it is asked
/// (`do=run`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Run {
    pub id: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    /// Compatibility with older panels. Inline flows set this to false.
    pub needs_window: bool,
}

/// One bubble of a round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bubble {
    /// Local carousel choices; applying a choice is an explicit click.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<Named>,
    /// Unique in its round. A bubble that leads to a suggestion's round
    /// has the suggestion's id.
    pub id: String,
    pub icon: &'static str,
    pub label: Words,
    /// A short qualifier rendered with less emphasis beside the main label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secondary: Option<Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<Text>,
    /// `enter`: the bubbles fold away and round `round` takes their place.
    /// `back`: to the round before. `action`: a leaf, does `run`.
    /// `prompt`: prepare a message; `chat`: compose; `qr`: pairing code;
    /// `picker`: page through options locally and apply the selected value.
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<Run>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Words>,
    /// The user can close it for good (`do=dismiss` with its id).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dismiss: bool,
}

impl Bubble {
    fn new(id: impl Into<String>, icon: &'static str, label: impl Into<Words>, kind: &'static str) -> Bubble {
        Bubble { options: Vec::new(), id: id.into(), icon, label: label.into(), secondary: None, hint: None, kind, round: None, run: None, prompt: None, dismiss: false }
    }

    fn back() -> Bubble {
        Bubble::new(BACK, "arrow-left", Text::new("返回", "Back"), "back")
    }

    fn action(id: impl Into<String>, icon: &'static str, label: impl Into<Words>, of: Id, choice: Option<&str>, needs_window: bool) -> Bubble {
        Bubble { run: Some(Run { id: of.as_str(), choice: choice.map(str::to_string), needs_window }), ..Bubble::new(id, icon, label, "action") }
    }
}

/// One round: the bubbles on screen together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Round {
    pub id: &'static str,
    /// The round "back" leads to; none for the first round.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<&'static str>,
    pub title: Text,
    pub bubbles: Vec<Bubble>,
}

/// The actor that the setup actions operate on, in normalized screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PrimaryActor {
    pub bounds: [f32; 4],
    /// Live shoulder span [left x, mean y, right x], when a rig is available.
    pub shoulders: Option<[f32; 3]>,
}

/// The bubbles as a small tree of rounds. Empty (`rounds`) while Auto UI is
/// off or the stage has not settled.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Menu {
    #[serde(skip)]
    pub capture_row: Option<usize>,
    pub primary_actor: Option<PrimaryActor>,
    /// Projected actor bounds [left, top, right, bottom], normalized to the 3D viewport.
    pub avoid: Vec<[f32; 4]>,
    /// Where the window is: the rounds entered from the first one, in
    /// order (empty: the first round). The chat panel keeps its own place.
    pub path: Vec<&'static str>,
    /// The window's bubbles are folded into their button (remembered).
    pub collapsed: bool,
    /// The same for the chat panel's.
    pub panel_collapsed: bool,
    /// The user selected Next on the first welcome for each surface.
    pub welcome_seen: bool,
    pub panel_welcome_seen: bool,
    pub shortcuts: Vec<Shortcut>,
    pub rounds: Vec<Round>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shortcut {
    pub round: &'static str,
    pub id: &'static str,
    pub icon: &'static str,
    pub label: Text,
    pub active: bool,
}

impl Menu {
    pub fn round(&self, id: &str) -> Option<&Round> {
        self.rounds.iter().find(|round| round.id == id)
    }

    /// The round the window is in.
    pub fn current(&self) -> Option<&Round> {
        self.round(self.path.last().copied().unwrap_or(ROOT))
    }
}

/// A character or a scene the window can load, for a bubble.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Named {
    /// The value to load it with (a name inside the models / scenes folder).
    pub name: String,
    /// What to call it on the bubble.
    pub title: String,
}

/// Sentences for the "Talk to AI" round: what the first suggestions would
/// have the AI do, then general ones; always three.
fn talk_prompts(list: &[Id]) -> Vec<Text> {
    const GENERAL: [Text; 3] = [
        Text::new("請看一下現在的 Yugodo 畫面，告訴我接下來可以做什麼。", "Look at my Yugodo window and tell me what I can do next."),
        Text::new("請幫我調整鏡頭和燈光，讓角色在畫面上更好看。", "Adjust the camera and the light so the character looks its best."),
        Text::new("請讓角色換一個表情和動作。", "Give the character a different expression and motion."),
    ];
    let mut prompts: Vec<Text> = list.iter().take(2).map(|id| id.prompt()).collect();
    let general = 3 - prompts.len();
    prompts.extend(GENERAL.into_iter().take(general));
    prompts
}

/// The rounds for these suggestions (in their order) on this stage.
fn build_rounds(list: &[Id], facts: &Facts, shortcuts: &[Shortcut]) -> Vec<Round> {
    let enter = |id: Id, dismiss: bool| {
        let (label, secondary) = match id {
            Id::PairPhone => (Text::new("連接手機", "Connect phone"), Some(Text::new("臉部追蹤", "Face tracking"))),
            Id::TrackBody => (Text::new("開啟 webcam", "Open webcam"), Some(Text::new("身體追蹤", "Body tracking"))),
            _ => (id.title(), None),
        };
        Bubble { hint: Some(id.hint()), secondary, round: Some(id.round()), dismiss, ..Bubble::new(id.as_str(), id.icon(), label, "enter") }
    };
    let talk_title = Text::new("與 AI 對話", "Talk to AI");
    let talk = || Bubble::new(TALK_AI, "message", talk_title, "chat_link");
    let mut root: Vec<Bubble> = list.iter().filter(|id| !shortcuts.iter().any(|s| s.round == id.round()))
        .take(MAX_ROOT_BUBBLES - 1).map(|id| enter(*id, false)).collect();
    // With fewer than two available actions, offer contextual questions instead of empty slots.
    for (i, prompt) in talk_prompts(list).into_iter().take(2usize.saturating_sub(root.len())).enumerate() {
        root.push(Bubble { prompt: Some(prompt.into()), ..Bubble::new(format!("guide:{i}"), "message", prompt, "prompt") });
    }
    root.push(talk());
    let framing_on_root = root.iter().any(|b| b.round == Some("framing"));
    let framing_in_character = !framing_on_root && list.contains(&Id::CheckFraming);
    let mut rounds = vec![Round { id: ROOT, parent: None, title: Text::new("建議", "Suggestions"), bubbles: root }];
    let picker = |id: Id, options: &[Named]| Bubble {
        options: options.to_vec(),
        run: Some(Run { id: id.as_str(), choice: None, needs_window: false }),
        ..Bubble::new(format!("{}:choose", id.round()), id.icon(), id.title(), "picker")
    };
    let mut detail_ids = list.to_vec();
    if !list.contains(&Id::CheckFraming) && matches!(facts.character, Character::Shown { .. }) { detail_ids.push(Id::CheckFraming); }
    for shortcut in shortcuts {
        if let Some(id) = Id::parse(shortcut.id) && !detail_ids.contains(&id) { detail_ids.push(id); }
    }
    for id in detail_ids {
        let mut bubbles = match id {
            Id::PairPhone => {
                let qr = Bubble::new("phone:qr", "qr-code", Text::new("用 iPhone 掃描開啟 iFacialMocap", "Scan to open iFacialMocap"), "qr");
                let action = if facts.pairing && facts.face == Source::Receiving {
                    Bubble::action("phone:stop", "smartphone", Text::new("停止手機追蹤", "Stop phone tracking"), id, Some("stop"), false)
                } else if facts.pairing && facts.face == Source::Waiting {
                    Bubble::action("phone:stop", "smartphone", Text::new("等待手機連線 · 停止配對", "Waiting for phone · Stop pairing"), id, Some("stop"), false)
                } else {
                    let start = if facts.face == Source::Error { Text::new("配對失敗 · 再試一次", "Pairing failed · Try again") } else { Text::new("開始配對", "Start pairing") };
                    Bubble::action("phone:start", "smartphone", start, id, Some("start"), false)
                };
                vec![qr, action]
            }
            Id::TrackBody => {
                let mut controls = vec![picker(id, &facts.cameras), Bubble::action("body:list", "webcam", Text::new("重新尋找攝影機", "Refresh cameras"), id, Some("list"), false)];
                if facts.webcam_source && matches!(facts.body, Source::Receiving | Source::Waiting) {
                    controls.push(Bubble::action("body:stop", "webcam", Text::new("停止攝影機追蹤", "Stop webcam tracking"), id, Some("stop"), false));
                }
                controls
            }
            Id::AddCharacter | Id::ChangeCharacter => {
                let mut choices = vec![picker(id, &facts.characters)];
                if framing_in_character { choices.push(enter(Id::CheckFraming, true)); }
                choices
            }
            Id::ChangeScene => vec![picker(id, &facts.scenes)],
            Id::CheckFraming => id.action().choices.into_iter().filter(|c| c.value != FRAMING_KEEP)
                .map(|c| Bubble::action(format!("framing:{}", c.value), "camera", c.label, id, Some(c.value), false)).collect(),
        };
        bubbles.extend([talk(), Bubble::back()]);
        let parent = if id == Id::CheckFraming && framing_in_character { "character" } else { ROOT };
        rounds.push(Round { id: id.round(), parent: Some(parent), title: id.title(), bubbles });
    }
    let mut chat = vec![Bubble::new("chat", "sparkles", talk_title, "chat")];
    for (i, prompt) in talk_prompts(list).into_iter().take(2).enumerate() {
        chat.push(Bubble { prompt: Some(prompt.into()), ..Bubble::new(format!("say:{i}"), "message", prompt, "prompt") });
    }
    chat.push(Bubble::back());
    rounds.push(Round { id: TALK_AI, parent: Some(ROOT), title: talk_title, bubbles: chat });
    rounds
}

impl Snapshot {
    /// The cards in one language as a few lines of text (for the AI tool
    /// and for apps that show no panel).
    pub fn lines(&self, lang: Lang) -> Vec<String> {
        self.suggestions
            .iter()
            .map(|s| format!("{} ({}): {} | prompt: {}", s.title.get(lang), s.id, s.hint.get(lang), s.prompt.get(lang)))
            .collect()
    }
}

/// What is saved in the user's preferences (not in a workspace, not undone).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    /// Opened settings rounds, in first-use order.
    pub visited: Option<Vec<String>>,
    /// The Auto UI switch; on unless the user turned it off.
    pub enabled: bool,
    /// Cards the user closed.
    pub dismissed: BTreeSet<String>,
    /// Setups that are finished.
    pub done: BTreeSet<String>,
    /// The bubbles over the 3D view are folded into their button.
    pub collapsed: bool,
    /// The bubbles in the chat panel are.
    pub panel_collapsed: bool,
    /// The user selected Next on the first welcome for each surface.
    pub welcome_seen: bool,
    pub panel_welcome_seen: bool,
}

impl Default for Memory {
    fn default() -> Memory {
        Memory { visited: None, enabled: true, dismissed: BTreeSet::new(), done: BTreeSet::new(), collapsed: true, panel_collapsed: true, welcome_seen: false, panel_welcome_seen: false }
    }
}

impl Memory {
    fn hides(&self, id: Id) -> bool {
        self.dismissed.contains(id.as_str()) || self.done.contains(id.as_str())
    }
}

/// The character the cards are about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Character {
    /// No character on stage and nothing hidden on purpose.
    #[default]
    None,
    /// One is loaded and shown.
    Shown {
        /// It has a rig (it can be tracked).
        rigged: bool,
    },
    /// Characters are loaded but the user hid them all.
    Hidden,
}

/// What a tracking source is doing, as far as the cards care.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    /// Nothing chosen.
    #[default]
    Off,
    /// Started; nothing usable has arrived yet (pairing, model loading).
    Waiting,
    /// Usable motion is arriving.
    Receiving,
    /// The source reported an error.
    Error,
}

/// What the window says about itself. Plain values only: the engine never
/// looks at the window.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Facts {
    /// A character or a scene is still loading.
    pub loading: bool,
    pub character: Character,
    /// The model of that character (a name inside the models folder).
    pub model: Option<String>,
    /// Characters the window can load.
    pub models_available: usize,
    pub face: Source,
    pub body: Source,
    /// The iPhone pairing flow exists in this build.
    pub phone_pairing: bool,
    /// Webcam capture exists in this build (Windows).
    pub webcam: bool,
    pub webcam_source: bool,
    /// The scene on screen (a name inside the scenes folder), when one is
    /// loaded and shown.
    pub scene: Option<String>,
    /// Feature packs put props on the stage.
    pub props: bool,
    /// Scenes the window can load.
    pub scenes_available: usize,
    /// The camera as numbers (preset, yaw, pitch, distance, pan), only to
    /// notice that it was moved.
    pub view: [i32; 7],
    /// Other characters available in the picker.
    pub characters: Vec<Named>,
    /// Other scenes available in the picker.
    pub scenes: Vec<Named>,
    pub cameras: Vec<Named>,
    pub pairing: bool,
}

/// What the stage looked like when this run's cards first came up.
#[derive(Debug, Clone, PartialEq)]
struct Baseline {
    model: Option<String>,
    scene: Option<String>,
    view: [i32; 7],
    face: Source,
    body: Source,
}

impl Baseline {
    fn of(facts: &Facts) -> Baseline {
        Baseline { model: facts.model.clone(), scene: facts.scene.clone(), view: facts.view, face: facts.face, body: facts.body }
    }
}

/// Why an action was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Auto UI is switched off.
    Disabled,
    /// No card has that id.
    UnknownId,
    /// The list changed since the click (the revision is old).
    Stale,
    /// The card is not on the list now.
    NotOffered,
    /// The menu has no such round now.
    NoRound,
}

impl Refusal {
    pub fn message(&self) -> &'static str {
        match self {
            Refusal::Disabled => "Auto UI is switched off",
            Refusal::UnknownId => "no suggestion has that id",
            Refusal::Stale => "the suggestions changed since that revision; read them again",
            Refusal::NotOffered => "that suggestion is not offered right now",
            Refusal::NoRound => "the menu has no such round right now",
        }
    }

    /// HTTP status of the refusal.
    pub fn status(&self) -> u16 {
        match self {
            Refusal::UnknownId | Refusal::NoRound => 400,
            _ => 409,
        }
    }
}

#[path = "ai_bubbles.rs"]
mod ai_bubbles;
pub use ai_bubbles::AiOption;

/// The rules and their memory.
#[derive(Debug, Clone)]
pub struct Engine {
    memory: Memory,
    /// The memory changed and is not saved yet.
    unsaved: bool,
    facts: Option<Facts>,
    baseline: Option<Baseline>,
    /// Since when the stage has been loaded without a break.
    settled_since: Option<Instant>,
    /// Cards resting after a click, and until when.
    resting: BTreeMap<Id, Instant>,
    revision: u64,
    list: Vec<Id>,
    ai_options: Vec<AiOption>,
    ai_generation: u64,
    /// The bubbles for `list`, round by round (empty while nothing shows).
    rounds: Vec<Round>,
    shortcuts: Vec<Shortcut>,
    /// The rounds the window entered from the first one.
    path: Vec<&'static str>,
}

impl Engine {
    pub fn new(mut memory: Memory) -> Engine {
        // Older versions only recorded completed setups. Recover those links once.
        let migrate = memory.visited.is_none() && !memory.done.is_empty();
        memory.visited.get_or_insert_with(|| {
            let mut rounds = Vec::new();
            for id in Id::ALL {
                if memory.done.contains(id.as_str()) && !memory.dismissed.contains(id.as_str()) && !rounds.iter().any(|r| r == id.round()) {
                    rounds.push(id.round().to_owned());
                }
            }
            rounds
        });
        Engine { memory, unsaved: migrate, facts: None, baseline: None, settled_since: None, resting: BTreeMap::new(), revision: 1, ai_generation: 0, ai_options: Vec::new(), list: Vec::new(), shortcuts: Vec::new(), rounds: Vec::new(), path: Vec::new() }
    }

    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    pub fn enabled(&self) -> bool {
        self.memory.enabled
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The cards to show, in order.
    pub fn list(&self) -> &[Id] {
        &self.list
    }

    /// Whether the memory changed since the last call (the caller saves it).
    pub fn take_unsaved(&mut self) -> bool {
        std::mem::take(&mut self.unsaved)
    }

    /// When the list can next change by time alone (the stage settling, a
    /// rest ending), for a caller that does not look at fixed intervals.
    pub fn next_deadline(&self) -> Option<Instant> {
        let settle = self.settled_since.filter(|_| self.baseline.is_none()).map(|since| since + SETTLE);
        self.resting.values().copied().chain(settle).min()
    }

    /// Take the window's facts at `now`. True when the list changed.
    pub fn update(&mut self, facts: &Facts, now: Instant) -> bool {
        // The stage counts as settled once nothing has been loading for a while.
        if facts.loading {
            self.settled_since = None;
        } else if self.settled_since.is_none() {
            self.settled_since = Some(now);
        }
        let settled = self.settled_since.is_some_and(|since| now.duration_since(since) >= SETTLE);
        if settled {
            self.notice_progress(facts);
        }
        self.resting.retain(|_, until| *until > now);
        let stage_changed = self.facts.as_ref().is_some_and(|old| {
            old.model != facts.model || old.scene != facts.scene || old.character != facts.character
                || old.face != facts.face || old.body != facts.body
        });
        if stage_changed {
            self.ai_options.clear();
        }
        self.facts = Some(facts.clone());
        if self.relist(settled) { return true; }
        // A different stage can offer the same menu. Invalidate AI responses
        // prepared for the previous stage even if its options look identical.
        if stage_changed { self.revision += 1; }
        stage_changed
    }

    /// Finished setups, seen as changes of the facts since the run started:
    /// they are remembered, and their cards stay away.
    fn notice_progress(&mut self, facts: &Facts) {
        let Some(base) = self.baseline.as_mut() else {
            self.baseline = Some(Baseline::of(facts));
            return;
        };
        let mut done = Vec::new();
        if facts.model != base.model {
            // From one character to another; a first character is what
            // "add a character" asks for and needs no memory.
            if base.model.is_some() && facts.model.is_some() {
                done.push(Id::ChangeCharacter);
            }
            base.model = facts.model.clone();
        }
        if facts.scene != base.scene {
            if facts.scene.is_some() {
                done.push(Id::ChangeScene);
            }
            base.scene = facts.scene.clone();
        }
        if facts.view != base.view {
            done.push(Id::CheckFraming);
            base.view = facts.view;
        }
        // Tracking that starts to deliver (a source that already ran when
        // the window opened, a test recording, is not the user's setup).
        if facts.face == Source::Receiving && base.face != Source::Receiving {
            done.push(Id::PairPhone);
        }
        if facts.body == Source::Receiving && base.body != Source::Receiving {
            done.push(Id::TrackBody);
        }
        base.face = facts.face;
        base.body = facts.body;
        for id in done {
            self.mark_done(id);
        }
    }

    fn mark_done(&mut self, id: Id) {
        if self.memory.done.insert(id.as_str().to_string()) {
            self.unsaved = true;
        }
    }

    /// Whether the facts ask for this card (memory and rests aside).
    fn wanted(id: Id, facts: &Facts) -> bool {
        let shown = matches!(facts.character, Character::Shown { .. });
        match id {
            Id::AddCharacter => facts.character == Character::None && facts.models_available > 0,
            Id::PairPhone => shown && facts.phone_pairing && (facts.face == Source::Off || facts.pairing && facts.face != Source::Receiving),
            Id::TrackBody => facts.character == Character::Shown { rigged: true } && facts.webcam && matches!(facts.body, Source::Off | Source::Error),
            Id::ChangeCharacter => shown && facts.models_available > 1,
            Id::ChangeScene => facts.scene.is_none() && !facts.props && facts.scenes_available > 0,
            Id::CheckFraming => shown,
        }
    }

    /// Work the list out again. True when it changed.
    fn relist(&mut self, settled: bool) -> bool {
        let list = match (&self.facts, self.memory.enabled && settled) {
            (Some(facts), true) => rank(
                Id::ALL
                    .into_iter()
                    .filter(|id| Self::wanted(*id, facts) && !self.memory.hides(*id) && !self.resting.contains_key(id))
                    .collect(),
            ),
            _ => Vec::new(),
        };
        let shortcuts: Vec<_> = self.facts.iter().filter(|_| self.memory.enabled && settled)
            .flat_map(|facts| self.memory.visited.iter().flatten().filter_map(|round| {
                let shown = matches!(facts.character, Character::Shown { .. });
                let id = match round.as_str() {
                    "phone" if shown && facts.phone_pairing => Id::PairPhone,
                    "body" if facts.webcam && facts.character == (Character::Shown { rigged: true }) => Id::TrackBody,
                    "character" if shown => Id::ChangeCharacter,
                    "character" if facts.character == Character::None => Id::AddCharacter,
                    "scene" => Id::ChangeScene,
                    "framing" if shown => Id::CheckFraming,
                    _ => return None,
                };
                let active = match id {
                    Id::PairPhone => facts.pairing && facts.face == Source::Receiving,
                    Id::TrackBody => facts.webcam_source && facts.body == Source::Receiving,
                    _ => false,
                };
                Some(Shortcut { round: id.round(), id: id.as_str(), icon: id.icon(), label: id.title(), active })
            })).collect();
        let mut rounds = match (&self.facts, self.memory.enabled && settled) {
            (Some(facts), true) => build_rounds(&list, facts, &shortcuts),
            _ => Vec::new(),
        };
        self.apply_ai_options(&mut rounds);
        if list == self.list && rounds == self.rounds && shortcuts == self.shortcuts {
            return false;
        }
        self.shortcuts = shortcuts;
        self.list = list;
        self.rounds = rounds;
        // A round that is gone (its suggestion is finished, rests or was
        // closed) takes the window back to where the path still holds.
        if let Some(gone) = self.path.iter().position(|id| !self.rounds.iter().any(|round| round.id == *id)) {
            self.path.truncate(gone);
        }
        self.revision += 1;
        true
    }

    /// The rounds the window entered from the first one (empty: it is in
    /// the first round).
    pub fn path(&self) -> &[&'static str] {
        &self.path
    }

    /// The bubbles as they are now, round by round.
    pub fn rounds(&self) -> &[Round] {
        &self.rounds
    }

    /// Go into a round: the bubbles fold away and that round's take their
    /// place. `revision` is the menu the click was made in.
    pub fn enter(&mut self, round: &str, revision: u64) -> Result<(), Refusal> {
        if !self.memory.enabled {
            return Err(Refusal::Disabled);
        }
        if revision != self.revision {
            return Err(Refusal::Stale);
        }
        // Follow links from the current round first: the shared AI round must
        // return to the exact picker or setup the user entered it from.
        let current = self.path.last().copied().unwrap_or(ROOT);
        if let Some(target) = self.rounds.iter().find(|r| r.id == round)
            && self.rounds.iter().find(|r| r.id == current).is_some_and(|r| r.bubbles.iter().any(|b| b.round == Some(target.id) || (target.id == TALK_AI && b.kind == "chat_link")))
            && !self.path.contains(&target.id)
        {
            self.path.push(target.id);
            return Ok(());
        }
        // Direct navigation from an API client uses the declared parent.
        let find = |id: &str| self.rounds.iter().find(|r| r.id == id).ok_or(Refusal::NoRound);
        let mut at = find(round)?;
        let mut way = Vec::new();
        while let Some(parent) = at.parent {
            way.push(at.id);
            at = find(parent)?;
        }
        way.reverse();
        self.path = way;
        Ok(())
    }

    /// Remember opening a settings round without running its action or moving the other surface.
    pub fn visit(&mut self, round: &str, revision: u64) -> Result<(), Refusal> {
        if !self.enabled() { return Err(Refusal::Disabled); }
        if revision != self.revision { return Err(Refusal::Stale); }
        if !Id::ALL.iter().any(|id| id.round() == round) || !self.rounds.iter().any(|r| r.id == round) {
            return Err(Refusal::NoRound);
        }
        let visited = self.memory.visited.get_or_insert_default();
        if !visited.iter().any(|r| r == round) {
            visited.push(round.to_owned());
            self.unsaved = true;
            self.relist(true);
        }
        Ok(())
    }

    /// One round back; false in the first round.
    pub fn back(&mut self) -> bool {
        self.path.pop().is_some()
    }

    /// Fold the bubbles into their button, or unfold them: the window's
    /// (`panel` false) or the chat panel's. Remembered.
    pub fn set_collapsed(&mut self, panel: bool, collapsed: bool) {
        let slot = if panel { &mut self.memory.panel_collapsed } else { &mut self.memory.collapsed };
        if *slot != collapsed {
            *slot = collapsed;
            self.unsaved = true;
        }
    }

    pub fn acknowledge_welcome(&mut self, panel: bool) {
        let seen = if panel { &mut self.memory.panel_welcome_seen } else { &mut self.memory.welcome_seen };
        if !*seen {
            *seen = true;
            self.unsaved = true;
        }
    }

    fn settled_at(&self, now: Instant) -> bool {
        self.settled_since.is_some_and(|since| now.duration_since(since) >= SETTLE)
    }

    /// An action names a card and the revision it was clicked in: both must
    /// be current.
    pub fn check(&self, id: &str, revision: u64) -> Result<Id, Refusal> {
        if !self.memory.enabled {
            return Err(Refusal::Disabled);
        }
        let id = Id::parse(id).ok_or(Refusal::UnknownId)?;
        if revision != self.revision {
            return Err(Refusal::Stale);
        }
        if !self.list.contains(&id) {
            return Err(Refusal::NotOffered);
        }
        Ok(id)
    }

    /// As [`Engine::check`], for a leaf bubble (`do=run`): the framing
    /// choices also stand after their suggestion is finished, as long as
    /// their round is there, so the user can go on comparing.
    pub fn check_run(&self, id: &str, revision: u64) -> Result<Id, Refusal> {
        match self.check(id, revision) {
            Err(Refusal::NotOffered) if self.shortcuts.iter().any(|s| s.id == id) => Id::parse(id).ok_or(Refusal::UnknownId),
            Err(Refusal::NotOffered) if id == Id::CheckFraming.as_str() && self.rounds.iter().any(|round| round.id == Id::CheckFraming.round()) => Ok(Id::CheckFraming),
            other => other,
        }
    }

    /// The card's setup was opened: the card rests for [`COOLDOWN`].
    pub fn rest(&mut self, id: Id, now: Instant) {
        self.resting.insert(id, now + COOLDOWN);
        self.relist(self.settled_at(now));
    }

    /// The card's task is finished (the user chose): remembered.
    pub fn complete(&mut self, id: Id, now: Instant) {
        self.mark_done(id);
        self.relist(self.settled_at(now));
    }

    /// The user closed the card: remembered.
    pub fn dismiss(&mut self, id: Id, now: Instant) {
        if self.memory.dismissed.insert(id.as_str().to_string()) {
            self.unsaved = true;
        }
        self.relist(self.settled_at(now));
    }

    /// The Auto UI switch. Off empties the list; on works it out again from
    /// the facts as they are.
    pub fn set_enabled(&mut self, enabled: bool, now: Instant) {
        if self.memory.enabled != enabled {
            self.memory.enabled = enabled;
            self.unsaved = true;
            self.revision += 1;
        }
        self.relist(self.settled_at(now));
    }

    /// "Show suggestions again": forget what was closed and finished, and
    /// take the stage as it is now as the starting point. The bubbles
    /// start from the first round, unfolded.
    pub fn reset(&mut self, now: Instant) {
        self.ai_options.clear();
        self.path.clear();
        self.set_collapsed(false, false);
        self.set_collapsed(true, false);
        if !self.memory.dismissed.is_empty() || !self.memory.done.is_empty() {
            self.memory.dismissed.clear();
            self.memory.done.clear();
            self.unsaved = true;
        }
        if let Some(visited) = &mut self.memory.visited && !visited.is_empty() {
            visited.clear();
            self.unsaved = true;
        }
        self.resting.clear();
        self.baseline = self.facts.as_ref().map(Baseline::of);
        self.relist(self.settled_at(now));
    }

    /// What the surfaces read. `language` is the window's own; `hidden`
    /// whether it sits in the tray.
    pub fn snapshot(&self, language: Lang, window_hidden: bool) -> Snapshot {
        Snapshot {
            ai_generation: self.ai_generation,
            chat_available: false,
            feature_tip: false,
            schema_version: SCHEMA_VERSION,
            revision: self.revision,
            enabled: self.memory.enabled,
            language: language.code(),
            window_hidden,
            remembered: self.memory.dismissed.len() + self.memory.done.len(),
            suggestions: self.list.iter().map(|id| Suggestion::from(*id)).collect(),
            menu: Menu { capture_row: None, primary_actor: None, avoid: Vec::new(), path: self.path.clone(), collapsed: self.memory.collapsed, panel_collapsed: self.memory.panel_collapsed, welcome_seen: self.memory.welcome_seen, panel_welcome_seen: self.memory.panel_welcome_seen, shortcuts: self.shortcuts.clone(), rounds: self.rounds.clone() },
        }
    }
}

/// Highest priority first (the id's own order settles a tie), at most
/// [`MAX_SUGGESTIONS`].
pub fn rank(mut ids: Vec<Id>) -> Vec<Id> {
    ids.sort_by(|a, b| b.priority().cmp(&a.priority()).then(a.cmp(b)));
    ids.dedup();
    ids.truncate(MAX_SUGGESTIONS);
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window just opened: the starter character in the empty studio.
    fn fresh() -> Facts {
        Facts {
            loading: false,
            cameras: Vec::new(),
            pairing: false,
            character: Character::Shown { rigged: true },
            model: Some("vroid-sample-vita/AvatarSample_F.vrm".into()),
            models_available: 4,
            face: Source::Off,
            body: Source::Off,
            phone_pairing: true,
            webcam: true,
            webcam_source: false,
            scene: None,
            props: false,
            scenes_available: 3,
            view: [0, 0, 80, 1150, 0, 20, 0],
            characters: [("pm-bizdude/bizdude.vrm", "Biz Dude"), ("cool-banana/banana.vrm", "Cool Banana"), ("other/C.vrm", "C")].map(|(name, title)| Named { name: name.into(), title: title.into() }).into(),
            scenes: [("rooms/loft.glb", "loft"), ("rooms/cafe.glb", "cafe"), ("park.glb", "park")].map(|(name, title)| Named { name: name.into(), title: title.into() }).into(),
        }
    }

    fn bubbles(engine: &Engine, round: &str) -> Vec<String> {
        engine.rounds().iter().find(|r| r.id == round).map(|r| r.bubbles.iter().map(|b| b.id.clone()).collect()).unwrap_or_default()
    }

    /// An engine that has seen `facts` settle; the time just after.
    fn settled(memory: Memory, facts: &Facts) -> (Engine, Instant) {
        let start = Instant::now();
        let mut engine = Engine::new(memory);
        engine.update(facts, start);
        assert!(engine.list().is_empty(), "nothing before the stage settles");
        let now = start + SETTLE;
        engine.update(facts, now);
        (engine, now)
    }

    fn ids(engine: &Engine) -> Vec<&'static str> {
        engine.list().iter().map(|id| id.as_str()).collect()
    }

    const FRESH: [&str; 5] = ["pair_phone", "track_body", "change_character", "change_scene", "check_framing"];

    #[test]
    fn a_fresh_window_offers_the_five_setup_cards_in_order() {
        let (engine, _) = settled(Memory::default(), &fresh());
        assert_eq!(ids(&engine), FRESH);
        let snapshot = engine.snapshot(Lang::ZhTw, false);
        assert_eq!(snapshot.schema_version, SCHEMA_VERSION);
        assert!(snapshot.enabled);
        assert_eq!(snapshot.language, "zh-TW");
        assert_eq!(snapshot.suggestions.len(), 5);
        let body = &snapshot.suggestions[1];
        assert_eq!(body.title.zh_tw, "用 webcam 捕捉身體動作");
        assert_eq!(body.title.en, "Track body with webcam");
        for s in &snapshot.suggestions {
            for text in [s.title, s.hint, s.prompt] {
                assert!(!text.zh_tw.is_empty() && !text.en.is_empty(), "{} has both languages", s.id);
            }
            assert!(!s.icon.is_empty() && !s.action.kind.is_empty() && !s.action.target.is_empty());
        }
        // The two tracking cards continue in the window (QR code, camera list).
        assert!(!snapshot.suggestions.iter().any(|s| s.action.needs_window));
        assert!(!snapshot.suggestions[2].action.needs_window);
    }

    #[test]
    fn previous_preferences_recover_completed_settings_once() {
        let old = serde_json::from_str(r#"{"done":["change_scene","pair_phone"],"dismissed":["pair_phone"]}"#).unwrap();
        let (engine, _) = settled(old, &fresh());
        assert_eq!(engine.shortcuts.iter().map(|s| s.round).collect::<Vec<_>>(), ["scene"]);
        let current = serde_json::from_str(r#"{"visited":[],"done":["change_scene"]}"#).unwrap();
        assert!(settled(current, &fresh()).0.shortcuts.is_empty());
    }

    #[test]
    fn visited_settings_reopen_after_completion_and_lights_follow_the_source() {
        let mut facts = fresh();
        let (mut engine, now) = settled(Memory::default(), &facts);
        let rev = engine.revision();
        assert_eq!(engine.visit("phone", rev - 1), Err(Refusal::Stale));
        assert_eq!(engine.visit(TALK_AI, rev), Err(Refusal::NoRound));
        for round in ["phone", "body", "scene", "phone"] { engine.visit(round, engine.revision()).unwrap(); }
        assert!(engine.path().is_empty());
        assert_eq!(engine.shortcuts.len(), 3);
        assert!(!bubbles(&engine, ROOT).contains(&"pair_phone".into()));
        assert!(engine.shortcuts.iter().all(|s| !s.active));
        facts.pairing = true;
        facts.face = Source::Waiting;
        engine.update(&facts, now);
        assert!(!engine.shortcuts[0].active);
        facts.face = Source::Receiving;
        facts.body = Source::Receiving;
        facts.scene = Some("rooms/loft.glb".into());
        engine.update(&facts, now);
        assert!(engine.shortcuts[0].active && !engine.shortcuts[1].active);
        assert!(bubbles(&engine, "phone").contains(&"phone:stop".into()));
        assert!(!engine.shortcuts[2].active);
        assert!(!ids(&engine).contains(&"change_scene"));
        assert_eq!(engine.check_run("change_scene", engine.revision()), Ok(Id::ChangeScene));
        let rev = engine.revision();
        facts.webcam_source = true;
        engine.update(&facts, now);
        assert!(engine.revision() > rev && engine.shortcuts[1].active);
        assert!(bubbles(&engine, "body").contains(&"body:stop".into()));
        facts.face = Source::Off;
        facts.body = Source::Error;
        let (mut restored, now) = settled(engine.memory().clone(), &facts);
        assert_eq!(restored.shortcuts.len(), 3);
        assert!(restored.shortcuts.iter().all(|s| !s.active));
        restored.enter("scene", restored.revision()).unwrap();
        assert_eq!(restored.path(), ["scene"]);
        restored.reset(now);
        assert!(restored.shortcuts.is_empty());
        assert_eq!(restored.check_run("change_scene", restored.revision()), Err(Refusal::NotOffered));
    }

    #[test]
    fn the_published_shape_has_stable_keys() {
        let (engine, _) = settled(Memory::default(), &fresh());
        let json = serde_json::to_value(engine.snapshot(Lang::En, true)).unwrap();
        assert_eq!(json["schema_version"], SCHEMA_VERSION);
        assert_eq!(json["window_hidden"], true);
        let first = &json["suggestions"][0];
        assert_eq!(first["id"], "pair_phone");
        assert_eq!(first["title"]["zh-TW"], "連接手機做臉部追蹤");
        assert_eq!(first["title"]["en"], "Connect phone for face tracking");
        assert_eq!(first["action"]["kind"], "inline");
        assert!(first["prompt"]["en"].as_str().unwrap().contains("iPhone"));
        let framing = &json["suggestions"][4];
        assert_eq!(framing["action"]["choices"].as_array().unwrap().len(), 3);
        assert_eq!(json["suggestions"][2]["action"]["choices_from"], "models");
        // Small enough for an AI tool result: the suggestions as before;
        // with the rounds of bubbles (both languages, every round) the
        // whole answer stays under 12 KB. The AI tool cuts its own copy.
        assert!(json["suggestions"].to_string().len() < 4096, "{} bytes", json["suggestions"].to_string().len());
        assert!(json.to_string().len() < 12 * 1024, "{} bytes", json.to_string().len());
    }

    #[test]
    fn nothing_shows_while_loading_or_before_the_stage_settles() {
        let start = Instant::now();
        let mut engine = Engine::new(Memory::default());
        let loading = Facts { loading: true, ..fresh() };
        engine.update(&loading, start);
        engine.update(&loading, start + SETTLE * 3);
        assert!(engine.list().is_empty());
        // Loaded: the wait starts now.
        engine.update(&fresh(), start + SETTLE * 3);
        assert!(engine.list().is_empty());
        assert_eq!(engine.next_deadline(), Some(start + SETTLE * 4));
        assert!(engine.update(&fresh(), start + SETTLE * 4));
        assert_eq!(ids(&engine), FRESH);
    }

    #[test]
    fn an_empty_stage_offers_add_character_first() {
        let empty = Facts { character: Character::None, model: None, ..fresh() };
        let (engine, _) = settled(Memory::default(), &empty);
        assert_eq!(ids(&engine), ["add_character", "change_scene"]);
        // Hidden on purpose is not empty.
        let hidden = Facts { character: Character::Hidden, ..fresh() };
        let (engine, _) = settled(Memory::default(), &hidden);
        assert_eq!(ids(&engine), ["change_scene"]);
        // No model files: nothing to add.
        let none = Facts { models_available: 0, ..empty };
        let (engine, _) = settled(Memory::default(), &none);
        assert_eq!(ids(&engine), ["change_scene"]);
    }

    #[test]
    fn at_most_five_cards_highest_priority_first() {
        let ranked = rank(vec![Id::CheckFraming, Id::ChangeScene, Id::AddCharacter, Id::TrackBody, Id::ChangeCharacter, Id::PairPhone, Id::PairPhone]);
        assert_eq!(ranked.len(), MAX_SUGGESTIONS);
        assert_eq!(ranked, [Id::AddCharacter, Id::PairPhone, Id::TrackBody, Id::ChangeCharacter, Id::ChangeScene]);
        let (engine, _) = settled(Memory::default(), &fresh());
        assert!(engine.list().len() <= MAX_SUGGESTIONS);
    }

    #[test]
    fn capabilities_gate_the_tracking_cards() {
        let mac = Facts { webcam: false, ..fresh() };
        let (engine, _) = settled(Memory::default(), &mac);
        assert_eq!(ids(&engine), ["pair_phone", "change_character", "change_scene", "check_framing"]);
        let no_rig = Facts { character: Character::Shown { rigged: false }, ..fresh() };
        let (engine, _) = settled(Memory::default(), &no_rig);
        assert!(!ids(&engine).contains(&"track_body"));
        let one_model = Facts { models_available: 1, scenes_available: 0, ..fresh() };
        let (engine, _) = settled(Memory::default(), &one_model);
        assert_eq!(ids(&engine), ["pair_phone", "track_body", "check_framing"]);
    }

    #[test]
    fn cards_leave_when_their_condition_is_met_and_that_is_remembered() {
        let (mut engine, now) = settled(Memory::default(), &fresh());
        let revision = engine.revision();

        // The phone is pairing: the card steps aside, nothing is finished yet.
        let pairing = Facts { face: Source::Waiting, ..fresh() };
        assert!(engine.update(&pairing, now));
        assert!(!ids(&engine).contains(&"pair_phone"));
        assert!(engine.memory().done.is_empty());
        assert!(engine.revision() > revision);
        // It gave up: the card is back.
        engine.update(&fresh(), now);
        assert_eq!(ids(&engine), FRESH);

        // Face motion arrives: finished.
        let tracking = Facts { face: Source::Receiving, ..fresh() };
        engine.update(&tracking, now);
        assert!(!ids(&engine).contains(&"pair_phone"));
        assert!(engine.memory().done.contains("pair_phone"));
        assert!(engine.take_unsaved());
        // Also after the phone stops sending.
        engine.update(&fresh(), now);
        assert!(!ids(&engine).contains(&"pair_phone"));

        // Another character, a scene, the camera moved, the webcam running.
        let mut facts = fresh();
        facts.model = Some("other/B.vrm".into());
        engine.update(&facts, now);
        assert!(engine.memory().done.contains("change_character"));
        facts.scene = Some("room.glb".into());
        engine.update(&facts, now);
        assert!(engine.memory().done.contains("change_scene"));
        facts.view[1] += 400;
        engine.update(&facts, now);
        assert!(engine.memory().done.contains("check_framing"));
        facts.body = Source::Receiving;
        engine.update(&facts, now);
        assert!(engine.memory().done.contains("track_body"));
        assert!(engine.list().is_empty());
    }

    #[test]
    fn props_on_the_stage_hide_the_scene_card_without_finishing_it() {
        let (mut engine, now) = settled(Memory::default(), &fresh());
        engine.update(&Facts { props: true, ..fresh() }, now);
        assert!(!ids(&engine).contains(&"change_scene"));
        assert!(!engine.memory().done.contains("change_scene"));
        engine.update(&fresh(), now);
        assert!(ids(&engine).contains(&"change_scene"));
    }

    #[test]
    fn a_window_that_starts_with_a_scene_and_tracking_shows_only_what_is_left() {
        let facts = Facts { scene: Some("room.glb".into()), face: Source::Waiting, ..fresh() };
        let (engine, _) = settled(Memory::default(), &facts);
        assert_eq!(ids(&engine), ["track_body", "change_character", "check_framing"]);
        assert!(engine.memory().done.is_empty(), "what was there from the start is not the user's progress");
    }

    #[test]
    fn dismissals_and_finished_setups_survive_a_restart() {
        let (mut engine, now) = settled(Memory::default(), &fresh());
        let id = engine.check("change_scene", engine.revision()).unwrap();
        engine.dismiss(id, now);
        let id = engine.check("check_framing", engine.revision()).unwrap();
        engine.complete(id, now);
        assert_eq!(ids(&engine), ["pair_phone", "track_body", "change_character"]);
        assert!(engine.take_unsaved());
        assert!(!engine.take_unsaved(), "saved once");

        // Through the preferences file and back, beside other fields.
        let text = serde_json::to_string(&serde_json::json!({ "language": "zh-TW", "auto_ui": engine.memory() })).unwrap();
        let file: serde_json::Value = serde_json::from_str(&text).unwrap();
        let memory: Memory = serde_json::from_value(file["auto_ui"].clone()).unwrap();
        assert_eq!(&memory, engine.memory());
        assert!(memory.enabled && memory.dismissed.contains("change_scene") && memory.done.contains("check_framing"));

        let (next_run, _) = settled(memory, &fresh());
        assert_eq!(ids(&next_run), ["pair_phone", "track_body", "change_character"]);
        assert_eq!(next_run.snapshot(Lang::En, false).remembered, 2);
    }

    #[test]
    fn preferences_without_the_field_mean_on_with_nothing_remembered() {
        let memory: Memory = serde_json::from_str("{}").unwrap();
        assert_eq!(memory, Memory::default());
        assert!(memory.enabled);
        let memory: Memory = serde_json::from_str(r#"{"dismissed":["pair_phone","a_card_from_a_newer_version"]}"#).unwrap();
        assert!(memory.enabled);
        let (engine, _) = settled(memory, &fresh());
        assert_eq!(ids(&engine), ["track_body", "change_character", "change_scene", "check_framing"]);
        assert!(engine.memory().dismissed.contains("a_card_from_a_newer_version"), "unknown ids are kept");
    }

    #[test]
    fn switched_off_the_list_is_empty_and_actions_are_refused() {
        let (mut engine, now) = settled(Memory::default(), &fresh());
        let before = engine.revision();
        engine.set_enabled(false, now);
        assert!(engine.list().is_empty());
        assert!(engine.revision() > before);
        assert!(!engine.snapshot(Lang::En, false).enabled);
        assert_eq!(engine.check("pair_phone", engine.revision()), Err(Refusal::Disabled));
        assert!(engine.take_unsaved());
        // Facts keep arriving; still nothing.
        engine.update(&fresh(), now + Duration::from_secs(5));
        assert!(engine.list().is_empty());
        // Starting switched off shows nothing either.
        let (off, _) = settled(Memory { enabled: false, ..Memory::default() }, &fresh());
        assert!(off.list().is_empty());
        // Back on: from the facts as they are.
        engine.set_enabled(true, now + Duration::from_secs(6));
        assert_eq!(ids(&engine), FRESH);
    }

    #[test]
    fn reset_brings_the_cards_back() {
        let memory = Memory { enabled: true, dismissed: ["pair_phone".to_string()].into(), done: ["change_character".to_string(), "check_framing".to_string()].into(), ..Memory::default() };
        let (mut engine, now) = settled(memory, &fresh());
        assert_eq!(ids(&engine), ["track_body", "change_scene"]);
        assert_eq!(engine.snapshot(Lang::En, false).remembered, 3);
        engine.reset(now);
        assert_eq!(ids(&engine), FRESH);
        assert_eq!(engine.snapshot(Lang::En, false).remembered, 0);
        assert!(engine.take_unsaved());
        assert!(engine.memory().dismissed.is_empty() && engine.memory().done.is_empty());
    }

    #[test]
    fn a_click_that_opens_a_setup_rests_the_card_for_a_while() {
        let (mut engine, now) = settled(Memory::default(), &fresh());
        let id = engine.check("track_body", engine.revision()).unwrap();
        engine.rest(id, now);
        assert!(!ids(&engine).contains(&"track_body"));
        assert_eq!(engine.next_deadline(), Some(now + COOLDOWN));
        engine.update(&fresh(), now + COOLDOWN - Duration::from_secs(1));
        assert!(!ids(&engine).contains(&"track_body"));
        // Still not set up after the rest: it comes back. Nothing was saved.
        engine.update(&fresh(), now + COOLDOWN);
        assert_eq!(ids(&engine), FRESH);
        assert!(!engine.take_unsaved());
    }

    #[test]
    fn actions_need_a_known_id_the_current_revision_and_a_card_on_the_list() {
        let (mut engine, now) = settled(Memory::default(), &fresh());
        let revision = engine.revision();
        assert_eq!(engine.check("pair_phone", revision), Ok(Id::PairPhone));
        assert_eq!(engine.check("format_disk", revision), Err(Refusal::UnknownId));
        assert_eq!(engine.check("pair_phone", revision - 1), Err(Refusal::Stale));
        assert_eq!(engine.check("add_character", revision), Err(Refusal::NotOffered));
        assert_eq!(Refusal::UnknownId.status(), 400);
        assert_eq!(Refusal::Stale.status(), 409);
        // The list moved on: the old revision is refused even for a card still there.
        engine.dismiss(Id::ChangeScene, now);
        assert_eq!(engine.check("pair_phone", revision), Err(Refusal::Stale));
        assert_eq!(engine.check("pair_phone", engine.revision()), Ok(Id::PairPhone));
    }

    #[test]
    fn the_same_facts_give_the_same_cards_and_no_new_revision() {
        let (mut a, now) = settled(Memory::default(), &fresh());
        let (b, _) = settled(Memory::default(), &fresh());
        assert_eq!(a.snapshot(Lang::En, false), b.snapshot(Lang::En, false));
        let revision = a.revision();
        for step in 1..20 {
            assert!(!a.update(&fresh(), now + Duration::from_millis(250 * step)));
        }
        assert_eq!(a.revision(), revision);
    }

    #[test]
    fn the_language_follows_the_locale_then_the_fallback() {
        assert_eq!(pick_lang(Some("zh-TW"), None), Lang::ZhTw);
        assert_eq!(pick_lang(Some("zh_Hant_HK"), Some("en")), Lang::ZhTw);
        assert_eq!(pick_lang(Some("zh"), None), Lang::ZhTw);
        assert_eq!(pick_lang(Some("zh-CN"), Some("zh-TW")), Lang::En);
        assert_eq!(pick_lang(Some("zh-Hans"), None), Lang::En);
        assert_eq!(pick_lang(Some("en-US"), Some("zh-TW")), Lang::En);
        assert_eq!(pick_lang(Some("ja-JP"), None), Lang::En);
        // No locale from the host: the fallback (the browser's, the window's).
        assert_eq!(pick_lang(None, Some("zh-TW")), Lang::ZhTw);
        assert_eq!(pick_lang(Some(""), Some("zh-TW")), Lang::ZhTw);
        assert_eq!(pick_lang(None, None), Lang::En);

        let (engine, _) = settled(Memory::default(), &fresh());
        let snapshot = engine.snapshot(Lang::En, false);
        assert!(snapshot.lines(Lang::ZhTw)[0].starts_with("連接手機做臉部追蹤 (pair_phone)"));
        assert!(snapshot.lines(Lang::En)[0].starts_with("Connect phone for face tracking (pair_phone)"));
        assert_eq!(snapshot.suggestions[3].title.get(Lang::ZhTw), "更換場景");
    }

    // -- The bubbles: rounds, the way through them, leaves ----------------

    #[test]
    fn a_fresh_window_offers_five_direct_bubbles_and_detail_rounds_have_three_or_four() {
        let (engine, _) = settled(Memory::default(), &fresh());
        assert_eq!(bubbles(&engine, ROOT), ["pair_phone", "track_body", "change_character", "change_scene", TALK_AI]);
        let menu = engine.snapshot(Lang::ZhTw, false).menu;
        let root = &menu.round(ROOT).unwrap().bubbles;
        assert_eq!(root[0].label.zh_tw,"連接手機");
        assert_eq!(root[0].secondary.unwrap().zh_tw,"臉部追蹤");
        assert_eq!(root[1].label.zh_tw,"開啟 webcam");
        assert_eq!(root[1].secondary.unwrap().zh_tw,"身體追蹤");
        assert_eq!(root.iter().filter_map(|b| b.round).collect::<Vec<_>>(), ["phone","body","character","scene"]);
        assert_eq!(bubbles(&engine, "phone"), ["phone:qr", "phone:start", TALK_AI, BACK]);
        assert_eq!(bubbles(&engine, "body"), ["body:choose", "body:list", TALK_AI, BACK]);
        assert_eq!(bubbles(&engine, "character"), ["character:choose", "check_framing", TALK_AI, BACK]);
        assert_eq!(bubbles(&engine, "scene"), ["scene:choose", TALK_AI, BACK]);
        assert_eq!(bubbles(&engine, "framing"), ["framing:body", "framing:face", TALK_AI, BACK]);
        assert_eq!(bubbles(&engine, TALK_AI), ["chat", "say:0", "say:1", BACK]);
        assert_eq!(engine.rounds().len(), 7);
        for round in engine.rounds() {
            let max = if round.id == ROOT { MAX_ROOT_BUBBLES } else { MAX_BUBBLES };
            assert!((3..=max).contains(&round.bubbles.len()), "{}: {} bubbles", round.id, round.bubbles.len());
            // Every round but the first can be left, and its parent exists.
            match round.parent {
                None => assert_eq!(round.id, ROOT),
                Some(parent) => {
                    assert_eq!(round.bubbles.last().unwrap().kind, "back", "{}", round.id);
                    assert!(engine.rounds().iter().any(|r| r.id == parent), "{} has its parent", round.id);
                }
            }
            for b in &round.bubbles {
                assert!(!b.label.zh_tw.is_empty() && !b.label.en.is_empty() && !b.icon.is_empty(), "{}/{}", round.id, b.id);
                // A bubble is exactly one of the four kinds.
                match b.kind {
                    "enter" => assert!(b.round.is_some_and(|to| engine.rounds().iter().any(|r| r.id == to)) && b.run.is_none() && b.prompt.is_none(), "{}", b.id),
                    "qr" | "chat" | "back" | "chat_link" => assert!(b.round.is_none() && b.run.is_none() && b.prompt.is_none()),
                    "picker" | "action" => assert!(b.run.is_some() && b.round.is_none() && b.prompt.is_none(), "{}", b.id),
                    "prompt" => assert!(b.prompt.is_some() && b.round.is_none() && b.run.is_none(), "{}", b.id),
                    other => panic!("{}: kind {other}", b.id),
                }
                // Only a suggestion's own bubble can be closed for good.
                assert_eq!(b.dismiss, round.id != ROOT && Id::parse(&b.id).is_some(), "{}", b.id);
            }
        }
        // Unavailable devices are omitted while remaining setup actions stay directly accessible.
        let three = Facts { webcam: false, scenes_available: 0, ..fresh() };
        let (engine, _) = settled(Memory::default(), &three);
        assert_eq!(bubbles(&engine, ROOT), ["pair_phone", "change_character", "check_framing", TALK_AI]);
        assert!(!bubbles(&engine, ROOT).iter().any(|s| s == "track_body"));
    }

    #[test]
    fn talk_to_ai_is_always_in_the_first_round_with_composer_and_contextual_sentences() {
        let (mut engine, now) = settled(Memory::default(), &fresh());
        let say = |engine: &Engine| -> Vec<String> { engine.rounds().iter().find(|r| r.id == TALK_AI).unwrap().bubbles.iter().filter_map(|b| b.prompt.as_ref().map(|p| p.zh_tw.clone())).collect() };
        assert_eq!(say(&engine), [Id::PairPhone.prompt().zh_tw, Id::TrackBody.prompt().zh_tw]);
        // The sentences are the bubbles' own text, in both languages.
        let talk = engine.rounds().iter().find(|r| r.id == TALK_AI).unwrap();
        assert_eq!(talk.bubbles[1].label.get(Lang::En), "Help me set up iPhone face tracking for this character.");
        assert_eq!(talk.bubbles[1].label.get(Lang::ZhTw), "請帶我用 iPhone 設定這個角色的臉部追蹤。");
        // Whatever is closed or finished, the last bubble of the first
        // round is Talk to AI, down to when it is the only one.
        for id in FRESH {
            let id = engine.check(id, engine.revision()).unwrap();
            engine.dismiss(id, now);
            let root = bubbles(&engine, ROOT);
            assert_eq!(root.last().map(String::as_str), Some(TALK_AI), "{root:?}");
            assert!(root.len() <= MAX_ROOT_BUBBLES);
            assert_eq!(say(&engine).len(), 2);
        }
        assert_eq!(bubbles(&engine, ROOT), ["guide:0", "guide:1", TALK_AI]);
        assert_eq!(say(&engine)[1], "請幫我調整鏡頭和燈光，讓角色在畫面上更好看。");
        // Also on an empty stage and with every character hidden.
        for character in [Character::None, Character::Hidden] {
            let (engine, _) = settled(Memory::default(), &Facts { character, model: None, ..fresh() });
            assert_eq!(bubbles(&engine, ROOT).last().map(String::as_str), Some(TALK_AI));
        }
        // Not before the stage settled.
        let mut early = Engine::new(Memory::default());
        early.update(&fresh(), Instant::now());
        assert!(early.rounds().is_empty() && early.snapshot(Lang::En, false).menu.current().is_none());
    }

    #[test]
    fn rounds_are_entered_and_left_and_the_engine_says_where_the_window_is() {
        let (mut engine, _) = settled(Memory::default(), &fresh());
        let revision = engine.revision();
        assert!(engine.path().is_empty());
        assert_eq!(engine.snapshot(Lang::En, false).menu.current().unwrap().id, ROOT);
        // The first four setup actions enter their own detail rounds directly.
        assert_eq!(engine.enter("character", revision), Ok(()));
        assert_eq!(engine.path(), ["character"]);
        let menu = engine.snapshot(Lang::ZhTw, false).menu;
        assert_eq!(menu.path, ["character"]);
        assert_eq!(menu.current().unwrap().title.zh_tw, "更換角色");
        engine.enter(TALK_AI, revision).unwrap();
        assert_eq!(engine.path(), ["character", TALK_AI]);
        assert!(engine.back());
        assert_eq!(engine.path(), ["character"]);

        assert!(engine.back());
        assert!(engine.path().is_empty());
        assert_eq!(engine.enter(TALK_AI, revision), Ok(()));
        assert_eq!(engine.path(), [TALK_AI]);
        assert_eq!(engine.enter(ROOT, revision), Ok(()));
        assert!(engine.path().is_empty());
        assert!(!engine.back(), "nothing before the first round");
        // Moving around changes neither the list nor its revision.
        assert_eq!(engine.revision(), revision);
        assert_eq!(ids(&engine), FRESH);
        // Refused: a round that is not there, an old revision, switched off.
        assert_eq!(engine.enter("settings", revision), Err(Refusal::NoRound));
        assert_eq!(engine.enter("../../etc", revision), Err(Refusal::NoRound));
        assert_eq!(Refusal::NoRound.status(), 400);
        assert_eq!(engine.enter("character", revision - 1), Err(Refusal::Stale));
        assert!(engine.path().is_empty(), "a refused click moves nothing");
        engine.set_enabled(false, Instant::now());
        assert_eq!(engine.enter("character", engine.revision()), Err(Refusal::Disabled));
    }

    #[test]
    fn a_leaf_names_one_checked_action_and_its_round_closes_when_it_is_done() {
        let (mut engine, now) = settled(Memory::default(), &fresh());
        engine.enter("character", engine.revision()).unwrap();
        let round = engine.rounds().iter().find(|r| r.id == "character").unwrap().clone();
        let first = &round.bubbles[0];
        assert_eq!(first.kind, "picker");
        assert_eq!(first.options, fresh().characters);
        assert_eq!(first.run, Some(Run { id: "change_character", choice: None, needs_window: false }));
        // The leaf is run as the suggestion it belongs to, in this revision.
        let run = first.run.clone().unwrap();
        assert_eq!(engine.check_run(run.id, engine.revision()), Ok(Id::ChangeCharacter));
        assert_eq!(engine.check_run(run.id, engine.revision() - 1), Err(Refusal::Stale));
        assert_eq!(engine.check_run("character:0", engine.revision()), Err(Refusal::UnknownId), "a bubble id is not an action");
        // Done (the window loaded it): the round is gone and the window is
        // back where the path still holds.
        let before = engine.revision();
        engine.complete(Id::ChangeCharacter, now);
        assert!(bubbles(&engine, "character").is_empty());
        assert!(engine.path().is_empty());
        assert!(engine.revision() > before);
        assert_eq!(engine.check_run(run.id, before), Err(Refusal::Stale));
        assert_eq!(engine.check_run(run.id, engine.revision()), Err(Refusal::NotOffered));
        // The setups that end in the window: one leaf each, nothing to choose.
        let open = |round: &str| engine.rounds().iter().find(|r| r.id == round).unwrap().bubbles.iter().find_map(|b| b.run.clone()).unwrap();
        assert_eq!(open("phone"), Run { id: "pair_phone", choice: Some("start".into()), needs_window: false });
        assert_eq!(open("body"), Run { id: "track_body", choice: None, needs_window: false });
        // Resting after it was opened: its round closes too.
        engine.enter("phone", engine.revision()).unwrap();
        engine.rest(Id::PairPhone, now);
        assert!(engine.path().is_empty());
        assert!(bubbles(&engine, "phone").is_empty());
    }

    #[test]
    fn the_framing_choices_stay_while_the_user_compares() {
        let (mut engine, now) = settled(Memory::default(), &fresh());
        engine.enter("framing", engine.revision()).unwrap();
        assert_eq!(engine.path(), ["character", "framing"]);
        let id = engine.check_run("check_framing", engine.revision()).unwrap();
        engine.complete(id, now);
        // Finished: no longer offered among the suggestions...
        assert!(!ids(&engine).contains(&"check_framing"));
        assert!(!bubbles(&engine, "character").contains(&"check_framing".to_string()));
        // ...but its round is still there, and the other choice still runs.
        assert_eq!(bubbles(&engine, "framing"), ["framing:body", "framing:face", TALK_AI, BACK]);
        assert_eq!(engine.path().last(), Some(&"framing"));
        assert_eq!(engine.check_run("check_framing", engine.revision()), Ok(Id::CheckFraming));
        assert_eq!(engine.check("check_framing", engine.revision()), Err(Refusal::NotOffered), "it cannot be closed any more");
        // Without a character on stage there is nothing to frame.
        engine.update(&Facts { character: Character::None, model: None, ..fresh() }, now);
        assert!(bubbles(&engine, "framing").is_empty());
        assert_eq!(engine.check_run("check_framing", engine.revision()), Err(Refusal::NotOffered));
    }

    #[test]
    fn welcome_finishes_once_per_surface_and_survives_restarts() {
        let (mut engine, _) = settled(Memory::default(), &fresh());
        let read = |e: &Engine| {
            let m = e.snapshot(Lang::ZhTw, false).menu;
            (m.welcome_seen, m.panel_welcome_seen)
        };
        assert_eq!(read(&engine), (false, false));
        engine.acknowledge_welcome(true);
        assert_eq!(read(&engine), (false, true));
        assert!(engine.take_unsaved());
        engine.acknowledge_welcome(true);
        assert!(!engine.take_unsaved());
        let stored = serde_json::to_string(engine.memory()).unwrap();
        let (mut reopened, _) = settled(serde_json::from_str(&stored).unwrap(), &fresh());
        assert_eq!(read(&reopened), (false, true));
        reopened.acknowledge_welcome(false);
        assert_eq!(read(&reopened), (true, true));
    }

    #[test]
    fn folding_the_bubbles_away_is_remembered_across_a_restart() {
        let (mut engine, now) = settled(Memory::default(), &fresh());
        let revision = engine.revision();
        assert!(engine.snapshot(Lang::En, false).menu.collapsed);
        assert!(engine.snapshot(Lang::En, false).menu.panel_collapsed);
        engine.set_collapsed(true, false);
        engine.set_collapsed(false, true);
        assert!(engine.take_unsaved());
        engine.set_collapsed(false, true);
        assert!(!engine.take_unsaved(), "nothing new to save");
        let menu = engine.snapshot(Lang::En, false).menu;
        assert!(menu.collapsed && !menu.panel_collapsed, "the window's bubbles, not the chat panel's");
        assert_eq!(engine.revision(), revision, "folded bubbles are the same bubbles");
        assert_eq!(bubbles(&engine, ROOT).len(), 5);

        // Through the preferences file and back.
        let text = serde_json::to_string(&serde_json::json!({ "language": "en", "auto_ui": engine.memory() })).unwrap();
        assert!(text.contains(r#""collapsed":true"#), "{text}");
        let file: serde_json::Value = serde_json::from_str(&text).unwrap();
        let memory: Memory = serde_json::from_value(file["auto_ui"].clone()).unwrap();
        let (mut next_run, _) = settled(memory, &fresh());
        assert!(next_run.snapshot(Lang::En, false).menu.collapsed);
        assert_eq!(ids(&next_run), FRESH);
        // The chat panel's own.
        next_run.set_collapsed(true, true);
        next_run.set_collapsed(false, false);
        assert!(next_run.take_unsaved());
        let memory: Memory = serde_json::from_str(&serde_json::to_string(next_run.memory()).unwrap()).unwrap();
        assert!(!memory.collapsed && memory.panel_collapsed);
        // A preferences file with no fold choice uses the new shoulder-side ball.
        let old: Memory = serde_json::from_str(r#"{"enabled":true,"dismissed":[],"done":[]}"#).unwrap();
        assert!(old.collapsed && old.panel_collapsed);
        // "Show suggestions again" unfolds and starts from the first round.
        engine.enter("scene", engine.revision()).unwrap();
        engine.reset(now);
        assert!(engine.path().is_empty());
        assert!(!engine.snapshot(Lang::En, false).menu.collapsed);
    }

    #[test]
    fn bubbles_leave_when_their_condition_is_met_and_none_show_when_switched_off() {
        let (mut engine, now) = settled(Memory::default(), &fresh());
        engine.enter("phone", engine.revision()).unwrap();
        // Face motion arrives: the phone bubble and its round are gone.
        engine.update(&Facts { face: Source::Receiving, ..fresh() }, now);
        assert_eq!(bubbles(&engine, ROOT), ["track_body", "change_character", "change_scene", "check_framing", TALK_AI]);
        assert!(bubbles(&engine, "phone").is_empty());
        assert!(engine.path().is_empty());
        // After a scene loads its completed suggestion disappears.
        engine.update(&Facts { face: Source::Receiving, scene: Some("rooms/loft.glb".into()), ..fresh() }, now);
        assert_eq!(bubbles(&engine, ROOT), ["track_body", "change_character", "check_framing", TALK_AI]);
        assert!(bubbles(&engine, "scene").is_empty());
        // Switched off: no round at all (nothing is drawn), also after facts arrive.
        engine.set_enabled(false, now);
        assert!(engine.rounds().is_empty());
        engine.update(&fresh(), now + Duration::from_secs(1));
        let off = engine.snapshot(Lang::En, false);
        assert!(off.menu.rounds.is_empty() && off.menu.current().is_none());
        // Back on, then "show suggestions again": the fresh first round.
        engine.set_enabled(true, now + Duration::from_secs(2));
        assert_eq!(bubbles(&engine, ROOT).last().map(String::as_str), Some(TALK_AI));
        engine.reset(now + Duration::from_secs(2));
        engine.update(&fresh(), now + Duration::from_secs(3));
        assert_eq!(bubbles(&engine, ROOT), ["pair_phone", "track_body", "change_character", "change_scene", TALK_AI]);
    }

    #[test]
    fn the_published_menu_is_bounded_and_the_same_for_the_same_stage() {
        let (engine, _) = settled(Memory::default(), &fresh());
        let json = serde_json::to_value(engine.snapshot(Lang::ZhTw, false)).unwrap();
        assert_eq!(json["schema_version"], SCHEMA_VERSION);
        let menu = &json["menu"];
        assert_eq!(menu["path"], serde_json::json!([]));
        assert_eq!(menu["collapsed"], true);
        let root = &menu["rounds"][0];
        assert_eq!(root["id"], "root");
        assert!(root.get("parent").is_none());
        assert_eq!(
            root["bubbles"][0],
            serde_json::json!({
                "id": "pair_phone", "icon": "smartphone", "label": { "zh-TW": "連接手機", "en": "Connect phone" },
                "secondary": { "zh-TW": "臉部追蹤", "en": "Face tracking" },
                "hint": { "zh-TW": "用 iPhone 掃 QR code，角色就會跟著你的表情", "en": "Scan a QR code with your iPhone and the character follows your face." },
                "kind": "enter", "round": "phone",
            })
        );
        assert_eq!(root["bubbles"][4]["label"]["zh-TW"], "與 AI 對話");
        assert_eq!(root["bubbles"][4]["label"]["en"], "Talk to AI");
        assert_eq!(root["bubbles"][4]["kind"], "chat_link");
        assert!(root["bubbles"][4].get("round").is_none());
        let back = menu["rounds"][1]["bubbles"].as_array().unwrap().last().unwrap().clone();
        assert_eq!(back, serde_json::json!({ "id": "back", "icon": "arrow-left", "label": { "zh-TW": "返回", "en": "Back" }, "kind": "back" }));
        // The size of a picker does not add navigation bubbles.
        let many = Facts { characters: (0..50).map(|i| Named { name: format!("m/{i}.vrm"), title: format!("M{i}") }).collect(), ..fresh() };
        let (crowded, _) = settled(Memory::default(), &many);
        assert_eq!(bubbles(&crowded, "character").len(), MAX_BUBBLES);
        assert!(crowded.rounds().len() <= Id::ALL.len() + 3);
        let snapshot = crowded.snapshot(Lang::En, false);
        assert_eq!(snapshot.menu.round("character").unwrap().bubbles[0].options.len(), 50);
        // A scan with no matching characters still has the inline picker.
        let (bare, _) = settled(Memory::default(), &Facts { characters: Vec::new(), ..fresh() });
        assert_eq!(bubbles(&bare, "character"), ["character:choose", "check_framing", TALK_AI, BACK]);
        // The same stage, the same menu.
        let (again, _) = settled(Memory::default(), &fresh());
        assert_eq!(engine.snapshot(Lang::En, false), again.snapshot(Lang::En, false));
    }
}

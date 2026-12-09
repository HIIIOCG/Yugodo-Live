//! Which Yugodo this is: version, channel, commit and branch, stamped at
//! build time by build.rs, and the control ports each channel uses.
//!
//! Several Yugodo builds can run on one PC at once (a development window
//! from the repo, a test build, the public release). Each one says who it is
//! (`GET /api/window`, `/panel/hello`, the window title, the chat panel) and
//! each channel listens on its own ports, so an AI never mistakes a
//! development window for an installed release:
//!
//! | channel | label              | ports       |
//! |---------|--------------------|-------------|
//! | release | 正式版 (release)   | 4191–4206   |
//! | dev     | 開發版 (dev)       | 4250–4265   |
//! | test    | 測試版 (test)      | 4270–4285   |
//!
//! Dev and test sit below 4300 because the chat-panel simulator
//! (tools/mcp-app-host) uses 4310–4312 and yugodo-mcp's HTTP mode 4210.
//!
//! The channel is fixed when the program is built (`YUGODO_CHANNEL`, see
//! build.rs); unset means dev. `YUGODO_CHANNEL_OVERRIDE` (dev or test) can
//! change it at run time for tests, but only in a dev or test build: a
//! release binary always stays release, and nothing can make another build
//! claim to be release.

use serde_json::{Value, json};
use std::ops::RangeInclusive;
use std::sync::OnceLock;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Short commit the program was built from, or `unknown`.
pub const COMMIT: &str = env!("YUGODO_BUILD_COMMIT");
/// Branch it was built from (`detached`, `unknown` when git could not tell).
pub const BRANCH: &str = env!("YUGODO_BUILD_BRANCH");
/// Built with uncommitted changes to tracked files.
pub const DIRTY: bool = !env!("YUGODO_BUILD_DIRTY").is_empty();
/// `YUGODO_CHANNEL` at build time: release, dev or test.
const BUILT_CHANNEL: &str = env!("YUGODO_BUILD_CHANNEL");

pub const RELEASE_PORTS: RangeInclusive<u16> = 4191..=4206;
pub const DEV_PORTS: RangeInclusive<u16> = 4250..=4265;
pub const TEST_PORTS: RangeInclusive<u16> = 4270..=4285;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Release,
    Dev,
    Test,
}

impl Channel {
    pub const ALL: [Channel; 3] = [Channel::Release, Channel::Dev, Channel::Test];

    pub fn parse(text: &str) -> Option<Channel> {
        match text.trim().to_ascii_lowercase().as_str() {
            "release" => Some(Channel::Release),
            "dev" => Some(Channel::Dev),
            "test" => Some(Channel::Test),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Channel::Release => "release",
            Channel::Dev => "dev",
            Channel::Test => "test",
        }
    }

    /// What the user reads: 正式版, 開發版, 測試版.
    pub fn word(self) -> &'static str {
        match self {
            Channel::Release => "正式版",
            Channel::Dev => "開發版",
            Channel::Test => "測試版",
        }
    }

    /// The control ports a window of this channel tries, in order.
    pub fn ports(self) -> RangeInclusive<u16> {
        match self {
            Channel::Release => RELEASE_PORTS,
            Channel::Dev => DEV_PORTS,
            Channel::Test => TEST_PORTS,
        }
    }

    /// The channel whose port range holds `port`.
    pub fn of_port(port: u16) -> Option<Channel> {
        Channel::ALL.into_iter().find(|c| c.ports().contains(&port))
    }
}

/// Every port of every channel: this build's own first, so a scan that
/// stops early still sees the windows that matter most.
pub fn all_ports(first: Channel) -> Vec<u16> {
    let mut out: Vec<u16> = first.ports().collect();
    for c in Channel::ALL.into_iter().filter(|&c| c != first) {
        out.extend(c.ports());
    }
    out
}

/// A run-time channel override is honoured only by non-release builds, and
/// only towards dev or test.
fn resolve_channel(built: Channel, override_text: Option<&str>) -> Channel {
    if built == Channel::Release {
        return built;
    }
    match override_text.and_then(Channel::parse) {
        Some(c) if c != Channel::Release => c,
        _ => built,
    }
}

/// This program's channel.
pub fn channel() -> Channel {
    static CHANNEL: OnceLock<Channel> = OnceLock::new();
    *CHANNEL.get_or_init(|| {
        let built = Channel::parse(BUILT_CHANNEL).unwrap_or(Channel::Dev);
        resolve_channel(built, std::env::var("YUGODO_CHANNEL_OVERRIDE").ok().as_deref())
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub version: String,
    pub channel: Channel,
    pub commit: String,
    pub branch: String,
    pub dirty: bool,
}

impl Identity {
    pub fn this_build() -> Identity {
        Identity { version: VERSION.to_string(), channel: channel(), commit: COMMIT.to_string(), branch: BRANCH.to_string(), dirty: DIRTY }
    }

    /// The commit as shown: `231b5e6`, or `231b5e6+dirty`.
    pub fn commit_shown(&self) -> String {
        if self.dirty { format!("{}+dirty", self.commit) } else { self.commit.clone() }
    }

    /// Which build this is, in words:
    /// `Yugodo v0.1.3 正式版`, `Yugodo 開發版 v0.1.3 · main · 231b5e6`,
    /// `Yugodo 測試版 · v0.1.3 · 231b5e6`.
    pub fn label(&self) -> String {
        match self.channel {
            Channel::Release => format!("Yugodo v{} 正式版", self.version),
            Channel::Dev => format!("Yugodo 開發版 v{} · {} · {}", self.version, self.branch, self.commit_shown()),
            Channel::Test => format!("Yugodo 測試版 · v{} · {}", self.version, self.commit_shown()),
        }
    }

    /// The fields every window adds to `/api/window` and `/panel/hello`.
    pub fn json(&self) -> Value {
        json!({
            "version": self.version,
            "channel": self.channel.name(),
            "commit": self.commit,
            "branch": self.branch,
            "dirty": self.dirty,
            "label": self.label(),
        })
    }

    /// Read those fields back. None for a window from before they existed
    /// (v0.1.3 and earlier) or with fields that make no sense.
    pub fn from_json(v: &Value) -> Option<Identity> {
        let version = v.get("version")?.as_str()?.to_string();
        let channel = Channel::parse(v.get("channel")?.as_str()?)?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("unknown").to_string();
        Some(Identity { version, channel, commit: s("commit"), branch: s("branch"), dirty: v.get("dirty").and_then(Value::as_bool).unwrap_or(false) })
    }
}

/// How a window found on this PC relates to this program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Match {
    /// Same version and channel (and commit, outside release): use it.
    Same,
    /// Same version and channel, another commit (dev / test): use it, but say so.
    OtherCommit(Identity),
    /// Another channel: never used.
    OtherChannel(Identity),
    /// Same channel, another version: never used.
    OtherVersion(Identity),
    /// No identity at all: a window from before this existed (v0.1.3 or older).
    Legacy,
}

impl Match {
    /// Whether this program may drive the window.
    pub fn usable(&self) -> bool {
        matches!(self, Match::Same | Match::OtherCommit(_))
    }
}

pub fn compare(mine: &Identity, window: &Value) -> Match {
    let Some(theirs) = Identity::from_json(window) else { return Match::Legacy };
    if theirs.channel != mine.channel {
        Match::OtherChannel(theirs)
    } else if theirs.version != mine.version {
        Match::OtherVersion(theirs)
    } else if mine.channel != Channel::Release && theirs.commit != mine.commit {
        Match::OtherCommit(theirs)
    } else {
        Match::Same
    }
}

/// `0.1.10` > `0.1.9`; anything that is not numbers compares as text.
pub fn version_newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| v.trim_start_matches('v').split('.').map(|p| p.parse::<u64>().ok()).collect::<Option<Vec<u64>>>();
    match (parse(a), parse(b)) {
        (Some(x), Some(y)) => x > y,
        _ => a > b,
    }
}

/// One sentence, for the AI, about a window this program will not (or only
/// with a note) use. None for a window of the same build.
pub fn describe(mine: &Identity, port: u16, m: &Match) -> Option<String> {
    Some(match m {
        Match::Same => return None,
        Match::OtherCommit(t) => format!(
            "埠 {port} 的視窗是「{}」，和這個 yugodo-mcp（「{}」）同版本同管道但 commit 不同；照樣使用，但它的功能可能跟這個 yugodo-mcp 預期的不一樣。",
            t.label(),
            mine.label()
        ),
        Match::OtherChannel(t) => format!("這台電腦另外還有「{}」在埠 {port}（不同管道，這個 yugodo-mcp 不會用它）。", t.label()),
        Match::OtherVersion(t) if version_newer(&t.version, &mine.version) => {
            format!("埠 {port} 有比較新的「{}」，這個 yugodo-mcp 是「{}」，不會用它；請使用者重開 AI App 讓它換成新版的工具。", t.label(), mine.label())
        }
        Match::OtherVersion(t) => format!("找到舊版「{}」在埠 {port}，這個 yugodo-mcp 是「{}」，不會用它。要不要請使用者存檔、關掉舊視窗再用新版開？", t.label(), mine.label()),
        Match::Legacy => format!(
            "找到沒有版本資訊的舊版 Yugodo 在埠 {port}（v0.1.3 或更早），這個 yugodo-mcp 是「{}」，不會用它。要不要請使用者存檔、關掉它，再用新版開？",
            mine.label()
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(channel: Channel, version: &str, commit: &str) -> Identity {
        Identity { version: version.into(), channel, commit: commit.into(), branch: "main".into(), dirty: false }
    }

    #[test]
    fn labels_say_which_build_in_words() {
        assert_eq!(id(Channel::Release, "0.1.3", "abc1234").label(), "Yugodo v0.1.3 正式版");
        assert_eq!(id(Channel::Dev, "0.1.3", "abc1234").label(), "Yugodo 開發版 v0.1.3 · main · abc1234");
        assert_eq!(id(Channel::Test, "0.1.4", "abc1234").label(), "Yugodo 測試版 · v0.1.4 · abc1234");
        let mut dirty = id(Channel::Dev, "0.1.3", "abc1234");
        dirty.dirty = true;
        assert!(dirty.label().ends_with("abc1234+dirty"));
        // The running build has a label with its channel word in it.
        let me = Identity::this_build();
        assert!(me.label().contains(me.channel.word()), "{}", me.label());
    }

    #[test]
    fn each_channel_has_its_own_ports() {
        assert_eq!(Channel::Release.ports(), 4191..=4206);
        assert_eq!(Channel::Dev.ports(), 4250..=4265);
        assert_eq!(Channel::Test.ports(), 4270..=4285);
        for a in Channel::ALL {
            assert_eq!(a.ports().count(), 16);
            for b in Channel::ALL.into_iter().filter(|&b| b != a) {
                assert!(a.ports().all(|p| !b.ports().contains(&p)), "{a:?} and {b:?} overlap");
            }
            for p in a.ports() {
                assert_eq!(Channel::of_port(p), Some(a));
            }
        }
        assert_eq!(Channel::of_port(4207), None);
        let all = all_ports(Channel::Test);
        assert_eq!(all.len(), 48);
        assert_eq!(all[0], 4270);
        assert!(all.contains(&4191) && all.contains(&4265));
    }

    #[test]
    fn a_release_build_cannot_be_switched_to_another_channel() {
        assert_eq!(resolve_channel(Channel::Release, Some("dev")), Channel::Release);
        assert_eq!(resolve_channel(Channel::Release, Some("test")), Channel::Release);
        assert_eq!(resolve_channel(Channel::Dev, Some("release")), Channel::Dev);
        assert_eq!(resolve_channel(Channel::Dev, Some("test")), Channel::Test);
        assert_eq!(resolve_channel(Channel::Test, Some("dev")), Channel::Dev);
        assert_eq!(resolve_channel(Channel::Test, Some("nonsense")), Channel::Test);
        assert_eq!(resolve_channel(Channel::Dev, None), Channel::Dev);
    }

    #[test]
    fn windows_are_matched_by_version_and_channel() {
        let mine = id(Channel::Release, "0.1.4", "aaaaaaa");
        assert_eq!(compare(&mine, &mine.json()), Match::Same);
        // Release: the commit does not matter.
        assert_eq!(compare(&mine, &id(Channel::Release, "0.1.4", "bbbbbbb").json()), Match::Same);
        let dev = id(Channel::Dev, "0.1.4", "aaaaaaa");
        assert!(matches!(compare(&mine, &dev.json()), Match::OtherChannel(_)));
        assert!(!compare(&mine, &dev.json()).usable());
        let old = id(Channel::Release, "0.1.2", "ccccccc");
        let m = compare(&mine, &old.json());
        assert!(matches!(m, Match::OtherVersion(_)) && !m.usable());
        assert!(describe(&mine, 4191, &m).unwrap().contains("舊版「Yugodo v0.1.2 正式版」在埠 4191"));
        let newer = compare(&mine, &id(Channel::Release, "0.1.10", "d").json());
        assert!(describe(&mine, 4192, &newer).unwrap().contains("比較新"));
        // A v0.1.3 window has no identity at all.
        let legacy = json!({ "open": true, "port": 4191, "model": "x.vrm" });
        assert_eq!(compare(&mine, &legacy), Match::Legacy);
        assert!(describe(&mine, 4191, &Match::Legacy).unwrap().contains("v0.1.3 或更早"));
        // Dev / test: another commit is still used, with a note.
        let dev_mine = id(Channel::Dev, "0.1.4", "aaaaaaa");
        let other = compare(&dev_mine, &id(Channel::Dev, "0.1.4", "bbbbbbb").json());
        assert!(matches!(other, Match::OtherCommit(_)) && other.usable());
        assert!(describe(&dev_mine, 4250, &other).unwrap().contains("commit 不同"));
        assert!(matches!(compare(&dev_mine, &id(Channel::Test, "0.1.4", "aaaaaaa").json()), Match::OtherChannel(_)));
        assert!(describe(&dev_mine, 4270, &compare(&dev_mine, &id(Channel::Test, "0.1.4", "aaaaaaa").json())).unwrap().contains("另外還有「Yugodo 測試版"));
        assert_eq!(describe(&dev_mine, 4250, &Match::Same), None);
    }

    #[test]
    fn identity_round_trips_through_json() {
        let me = Identity::this_build();
        assert_eq!(Identity::from_json(&me.json()), Some(me.clone()));
        assert_eq!(me.json()["label"], json!(me.label()));
        assert_eq!(Identity::from_json(&json!({ "version": "0.1.4", "channel": "beta" })), None);
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(version_newer("0.1.10", "0.1.9"));
        assert!(version_newer("v0.2.0", "0.1.9"));
        assert!(!version_newer("0.1.3", "0.1.3"));
    }
}

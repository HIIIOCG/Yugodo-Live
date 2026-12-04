//! Reload: rebuild the viewer from its source and swap the open window for
//! the new build, so a developer never has to close and reopen it by hand.
//!
//! Only when the source this program was built from is still on disk (a
//! developer checkout); a packaged copy without source has no reload button.
//!
//! * A background thread checks every [`POLL`] whether the build is out of
//!   date: a source file (this crate and the sibling crates it uses through
//!   `path = "..."`) is newer than `target/release/yugodo`, or that file
//!   changed since this window opened (someone built a newer one).
//! * [`Reloader::start`] runs `cargo build --release` on another thread; its
//!   output goes to this console as usual.
//! * When the build succeeds the window writes its state to a hand-over file
//!   ([`Resume`]) and calls [`launch`]: the new build is copied into its own
//!   folder under `target/run` (Windows locks a running program file, the
//!   same reason `OPEN_VIEWER_WINDOWS.bat` does this) and started with
//!   `--resume <file>`. The new window opens where this one was, with the
//!   same workspace, unsaved changes and control port; then this one closes.

use crate::Res;
use crate::settings::Settings;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// How often the source is checked for changes.
const POLL: Duration = Duration::from_secs(2);

const EXE: &str = if cfg!(windows) { "yugodo.exe" } else { "yugodo" };

/// What the reload button shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Status {
    /// The source is here, so the viewer can rebuild itself.
    pub available: bool,
    /// A source file changed after the last build.
    pub source_changed: bool,
    /// `target/release` holds a newer build than the one running.
    pub newer_build: bool,
    pub building: bool,
    /// The build finished; the window hands over to it on its next frame.
    pub ready: bool,
    /// The last build failed: the first error line (the full output is in
    /// the console).
    pub error: Option<String>,
}

impl Status {
    /// Something newer than this window exists, or could be built.
    pub fn outdated(&self) -> bool {
        self.source_changed || self.newer_build
    }
}

pub struct Reloader {
    /// The crate folder (holds `Cargo.toml`), when the source is here.
    source: Option<PathBuf>,
    status: Arc<Mutex<Status>>,
}

impl Reloader {
    /// Look for the source this program was built from and start watching it.
    pub fn new() -> Reloader {
        let source = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")))
            .filter(|dir| dir.join("Cargo.toml").is_file() && dir.join("src").is_dir());
        let status = Arc::new(Mutex::new(Status {
            available: source.is_some(),
            ..Status::default()
        }));
        if let Some(dir) = source.clone() {
            let shared = status.clone();
            // At start the build in target/release is the one running (the
            // launcher just copied it), so a later change there is news.
            let baseline = modified(&build_exe(&dir));
            let _ = std::thread::Builder::new()
                .name("reload-watch".to_string())
                .spawn(move || watch(dir, baseline, shared));
        }
        Reloader { source, status }
    }

    pub fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Start `cargo build --release` (nothing happens while one is running).
    pub fn start(&self) -> Res<()> {
        let Some(dir) = self.source.clone() else {
            return Err("the source of this program is not on this computer".to_string());
        };
        {
            let mut status = self.status.lock().map_err(|_| "reload status poisoned")?;
            if status.building {
                return Ok(());
            }
            status.building = true;
            status.ready = false;
            status.error = None;
        }
        let shared = self.status.clone();
        std::thread::Builder::new()
            .name("reload-build".to_string())
            .spawn(move || {
                let result = build(&dir);
                if let Ok(mut status) = shared.lock() {
                    status.building = false;
                    match result {
                        Ok(()) => status.ready = true,
                        Err(error) => status.error = Some(error),
                    }
                }
            })
            .map_err(|e| format!("cannot start the build thread: {e}"))?;
        Ok(())
    }

    /// The build finished: true once, for the window to hand over.
    pub fn take_ready(&self) -> bool {
        match self.status.lock() {
            Ok(mut status) if status.ready => {
                status.ready = false;
                true
            }
            _ => false,
        }
    }

    /// Record a failed hand-over (the build itself worked).
    pub fn fail(&self, error: String) {
        if let Ok(mut status) = self.status.lock() {
            status.error = Some(error);
        }
    }

    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }
}

impl Default for Reloader {
    fn default() -> Self {
        Reloader::new()
    }
}

fn build_exe(dir: &Path) -> PathBuf {
    dir.join("target").join("release").join(EXE)
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn watch(dir: PathBuf, baseline: Option<SystemTime>, shared: Arc<Mutex<Status>>) {
    let crates = source_crates(&dir);
    loop {
        let built = modified(&build_exe(&dir));
        let newest = crates.iter().filter_map(|c| newest_source(c)).max();
        let source_changed = match (newest, built) {
            (Some(source), Some(built)) => source > built,
            // Never built: building is what the button is for.
            (_, None) => true,
            (None, _) => false,
        };
        let newer_build = built.is_some() && built != baseline;
        if let Ok(mut status) = shared.lock() {
            status.source_changed = source_changed;
            status.newer_build = newer_build;
        }
        std::thread::sleep(POLL);
    }
}

/// This crate and every crate it reaches through `path = "..."` dependencies.
fn source_crates(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(next) = todo.pop() {
        let Ok(next) = next.canonicalize() else { continue };
        if found.contains(&next) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(next.join("Cargo.toml")) {
            for relative in path_dependencies(&text) {
                todo.push(next.join(relative));
            }
        }
        found.push(next);
    }
    found
}

/// The `path = "..."` values of a Cargo.toml.
fn path_dependencies(manifest: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in manifest.lines() {
        let line = line.split('#').next().unwrap_or("");
        let mut rest = line;
        while let Some(at) = rest.find("path") {
            rest = &rest[at + 4..];
            let after = rest.trim_start();
            let Some(after) = after.strip_prefix('=') else { continue };
            let after = after.trim_start();
            let Some(after) = after.strip_prefix('"') else { continue };
            if let Some(end) = after.find('"') {
                paths.push(after[..end].to_string());
                rest = &after[end..];
            }
        }
    }
    paths
}

/// Newest change among the files a build of this crate reads: the manifest,
/// the lock file, and everything under `src/` and `assets/`.
fn newest_source(dir: &Path) -> Option<SystemTime> {
    let mut newest = None;
    for file in ["Cargo.toml", "Cargo.lock", "build.rs"] {
        newest = newest.max(modified(&dir.join(file)));
    }
    for folder in ["src", "assets"] {
        newest = newest.max(newest_in(&dir.join(folder)));
    }
    newest
}

fn newest_in(dir: &Path) -> Option<SystemTime> {
    let mut newest = None;
    let Ok(entries) = std::fs::read_dir(dir) else { return None };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            newest = newest.max(newest_in(&entry.path()));
        } else if let Ok(meta) = entry.metadata() {
            newest = newest.max(meta.modified().ok());
        }
    }
    newest
}

/// The cargo to run: the one that started this program (`cargo run`), the
/// one on PATH, or the rustup default (often missing from PATH right after
/// Rust is installed, as the launchers note).
fn cargo() -> PathBuf {
    if let Some(cargo) = std::env::var_os("CARGO") {
        return PathBuf::from(cargo);
    }
    let on_path = Command::new("cargo")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if on_path {
        return PathBuf::from("cargo");
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default();
    let name = if cfg!(windows) { "cargo.exe" } else { "cargo" };
    PathBuf::from(home).join(".cargo").join("bin").join(name)
}

fn build(dir: &Path) -> Res<()> {
    let target = build_exe(dir);
    // Started straight from target/release (`cargo run`): Windows keeps that
    // file locked while it runs, so cargo could not replace it. A running
    // program file can still be renamed; move it aside.
    let running = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok());
    let mut moved: Option<PathBuf> = None;
    if cfg!(windows) && running.is_some() && running == target.canonicalize().ok() {
        let aside = dir.join("target").join("run").join(format!("replaced-{}.exe", std::process::id()));
        let _ = std::fs::create_dir_all(aside.parent().unwrap_or(dir));
        std::fs::rename(&target, &aside).map_err(|e| format!("cannot move the running program aside: {e}"))?;
        moved = Some(aside);
    }

    eprintln!();
    eprintln!("reload: cargo build --release in {}", dir.display());
    let mut child = Command::new(cargo())
        .args(["build", "--release", "--color", "never"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    // Pass cargo's messages on to this console, keeping the first error.
    let mut first_error: Option<String> = None;
    if let Some(stderr) = child.stderr.take() {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            eprintln!("{line}");
            if first_error.is_none() && line.trim_start().starts_with("error") {
                first_error = Some(line.trim().to_string());
            }
        }
    }
    let status = child.wait().map_err(|e| format!("cargo did not finish: {e}"))?;
    if status.success() && target.is_file() {
        eprintln!("reload: build finished, opening the new version");
        return Ok(());
    }
    // Put the old program back where the launchers look for it.
    if let Some(aside) = moved
        && !target.exists()
    {
        let _ = std::fs::copy(&aside, &target);
    }
    Err(first_error.unwrap_or_else(|| format!("cargo build failed ({status})")))
}

/// Everything the new window needs to continue where this one is.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Resume {
    /// The live state, including the workspace folder.
    pub state: Settings,
    /// The state last saved, so the unsaved mark carries over.
    pub saved: Settings,
    /// Folder of the workspace in use. `Settings::workspace` is not part of
    /// its JSON (a workspace file does not name its own folder), so it goes
    /// here; without it, paths relative to the workspace (the workflow's
    /// motion files, the scene, imported models) would break.
    #[serde(default)]
    pub workspace: Option<String>,
    /// Outer position and inner size, in physical pixels.
    pub position: Option<[i32; 2]>,
    pub size: Option<[u32; 2]>,
    pub maximized: bool,
    /// Control port: the new window waits for this one to free it.
    pub port: u16,
    pub left_open: bool,
    pub right_open: bool,
    pub right_width: f32,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub fullscreen: bool,
    /// Transparent mode was on (entered again once the window is open).
    #[serde(default)]
    pub transparent: bool,
    /// Performance overlay: 0 off, 1 brief, 2 detailed.
    #[serde(default)]
    pub overlay: u8,
    #[serde(default)]
    pub open_card: Option<String>,
    #[serde(default)]
    pub folded: Vec<String>,
    /// Live tracking that was running: started again in the new window.
    #[serde(default)]
    pub tracking: Vec<Tracking>,
}

impl Resume {
    pub fn read(path: &Path) -> Res<Resume> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let _ = std::fs::remove_file(path);
        let mut resume: Resume = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        resume.state.workspace = resume.workspace.clone();
        resume.saved.workspace = resume.workspace.clone();
        Ok(resume)
    }
}

/// A running tracking source, in a form that can be written to the
/// hand-over file (the tracking types themselves are not serialisable).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Tracking {
    BodyCamera { character: usize, index: usize, name: String },
    BodyVideo { character: usize, path: PathBuf },
    BodyVmc { character: usize, port: u16, lan: bool },
    FaceVmc { character: usize, port: u16, lan: bool },
    /// `phone` is `None` when the window was finding the phone by itself.
    FacePhone {
        character: usize,
        #[serde(default)]
        phone: Option<std::net::Ipv4Addr>,
    },
    FaceRhyLive { character: usize, phone: std::net::Ipv4Addr, port: u16 },
    FaceOpenSeeFace { character: usize, port: u16 },
    FaceRecording { character: usize, path: PathBuf },
}

impl Tracking {
    /// The source a start request names, when it can be handed over.
    pub fn from_request(request: &crate::tracking::Request) -> Option<Tracking> {
        use crate::tracking::{BodySource as B, FaceSource as F, Listen, Request};
        let lan = |listen: &Listen| *listen == Listen::LocalNetwork;
        #[allow(unreachable_patterns)]
        let tracking = match request {
            Request::StartBody { character, source } => {
                let character = *character;
                match source {
                    B::Camera { index, name } => Tracking::BodyCamera { character, index: *index, name: name.clone() },
                    B::VideoFile(path) => Tracking::BodyVideo { character, path: path.clone() },
                    B::Vmc { port, listen } => Tracking::BodyVmc { character, port: *port, lan: lan(listen) },
                    _ => return None,
                }
            }
            Request::StartFace { character, source } => {
                let character = *character;
                match source {
                    F::Vmc { port, listen } => Tracking::FaceVmc { character, port: *port, lan: lan(listen) },
                    F::Phone(phone) => Tracking::FacePhone { character, phone: *phone },
                    F::RhyLive { phone, port } => Tracking::FaceRhyLive { character, phone: *phone, port: *port },
                    F::OpenSeeFace { port } => Tracking::FaceOpenSeeFace { character, port: *port },
                    F::Recording(path) => Tracking::FaceRecording { character, path: path.clone() },
                    _ => return None,
                }
            }
            _ => return None,
        };
        Some(tracking)
    }

    /// Body (true) or face, and the character row.
    pub fn slot(&self) -> (bool, usize) {
        match self {
            Tracking::BodyCamera { character, .. }
            | Tracking::BodyVideo { character, .. }
            | Tracking::BodyVmc { character, .. } => (true, *character),
            Tracking::FaceVmc { character, .. }
            | Tracking::FacePhone { character, .. }
            | Tracking::FaceRhyLive { character, .. }
            | Tracking::FaceOpenSeeFace { character, .. }
            | Tracking::FaceRecording { character, .. } => (false, *character),
        }
    }

    /// The start request for the new window.
    pub fn request(&self) -> crate::tracking::Request {
        use crate::tracking::{BodySource as B, FaceSource as F, Listen, Request};
        let listen = |lan: bool| if lan { Listen::LocalNetwork } else { Listen::Loopback };
        match self.clone() {
            Tracking::BodyCamera { character, index, name } => {
                Request::StartBody { character, source: B::Camera { index, name } }
            }
            Tracking::BodyVideo { character, path } => Request::StartBody { character, source: B::VideoFile(path) },
            Tracking::BodyVmc { character, port, lan } => {
                Request::StartBody { character, source: B::Vmc { port, listen: listen(lan) } }
            }
            Tracking::FaceVmc { character, port, lan } => {
                Request::StartFace { character, source: F::Vmc { port, listen: listen(lan) } }
            }
            Tracking::FacePhone { character, phone } => Request::StartFace { character, source: F::Phone(phone) },
            Tracking::FaceRhyLive { character, phone, port } => {
                Request::StartFace { character, source: F::RhyLive { phone, port } }
            }
            Tracking::FaceOpenSeeFace { character, port } => {
                Request::StartFace { character, source: F::OpenSeeFace { port } }
            }
            Tracking::FaceRecording { character, path } => {
                Request::StartFace { character, source: F::Recording(path) }
            }
        }
    }
}

/// Start the new build with this hand-over; returns once it is running.
/// `args` are the window options to repeat (models folder, vsync...).
pub fn launch(source: &Path, resume: &Resume, args: &[String]) -> Res<()> {
    let run = source.join("target").join("run");
    std::fs::create_dir_all(&run).map_err(|e| format!("cannot create {}: {e}", run.display()))?;
    // Folders of closed windows can go (as the launcher does); the ones in
    // use are locked and stay.
    if let Ok(entries) = std::fs::read_dir(&run) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(&path);
            } else if path.extension().is_some_and(|e| e == "exe" || e == "json") {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    let slot = (1..=64)
        .map(|n| run.join(n.to_string()))
        .find(|dir| std::fs::create_dir(dir).is_ok())
        .ok_or_else(|| format!("no free folder in {}", run.display()))?;
    let exe = slot.join(EXE);
    std::fs::copy(build_exe(source), &exe).map_err(|e| format!("cannot copy the new build: {e}"))?;

    let file = run.join(format!("resume-{}.json", std::process::id()));
    let text = serde_json::to_string(resume).map_err(|e| e.to_string())?;
    std::fs::write(&file, text).map_err(|e| format!("cannot write {}: {e}", file.display()))?;

    let mut command = Command::new(&exe);
    command.arg("window").args(args).arg("--resume").arg(&file);
    // The new window keeps this one's working folder and console.
    if let Ok(dir) = std::env::current_dir() {
        command.current_dir(dir);
    }
    command.spawn().map_err(|e| {
        let _ = std::fs::remove_file(&file);
        format!("cannot start the new build: {e}")
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_dependencies_are_found() {
        let manifest = r#"
[dependencies]
rig = { path = "../rig" }
# old = { path = "../old" }
connect-motion = { path = "../motion", features = ["udp"] }
serde = "1"
"#;
        assert_eq!(path_dependencies(manifest), vec!["../rig", "../motion"]);
    }

    #[test]
    fn the_hand_over_keeps_the_workspace_folder_and_tracking() {
        let mut state = Settings::default();
        state.workspace = Some("D:/work/face-closeup".to_string());
        state.camera.distance = 0.73;
        let resume = Resume {
            saved: Settings::default(),
            workspace: state.workspace.clone(),
            state,
            position: Some([10, 20]),
            size: Some([800, 600]),
            maximized: false,
            port: 4191,
            left_open: true,
            right_open: true,
            right_width: 300.0,
            pinned: true,
            fullscreen: false,
            transparent: false,
            overlay: 1,
            open_card: Some("camera".to_string()),
            folded: vec!["ai-row".to_string()],
            tracking: vec![Tracking::FaceVmc { character: 0, port: 39539, lan: true }],
        };
        let dir = std::env::temp_dir().join(format!("yugodo-resume-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("resume.json");
        std::fs::write(&file, serde_json::to_string(&resume).unwrap()).unwrap();
        let back = Resume::read(&file).unwrap();
        assert!(!file.exists(), "the hand-over file is removed once read");
        assert_eq!(back.state.workspace.as_deref(), Some("D:/work/face-closeup"));
        assert_eq!(back.saved.workspace.as_deref(), Some("D:/work/face-closeup"));
        assert_eq!(back.state, resume.state);
        assert!(back.pinned && back.overlay == 1 && back.open_card.as_deref() == Some("camera"));
        assert_eq!(back.tracking, resume.tracking);
        let request = back.tracking[0].request();
        assert_eq!(Tracking::from_request(&request), Some(back.tracking[0].clone()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn this_crate_and_its_siblings_are_watched() {
        let crates = source_crates(Path::new(env!("CARGO_MANIFEST_DIR")));
        assert!(crates.len() > 1, "{crates:?}");
        assert!(crates.iter().any(|c| c.ends_with("rig")), "{crates:?}");
    }
}

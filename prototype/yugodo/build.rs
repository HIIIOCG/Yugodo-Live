//! Two jobs:
//!
//! 1. Every platform: stamp which build this is (src/build_info.rs). The
//!    channel comes from `YUGODO_CHANNEL` (release / dev / test; unset means
//!    dev, so anything built from a checkout is the development version; the
//!    release packaging scripts set release). Commit and branch come from git
//!    (`unknown` without git); `+dirty` when tracked files have changes.
//! 2. Windows only: embed version info and the app icon so Windows shows "Yugodo" instead of the
//!    file name (yugodo.exe) in the firewall prompt, Task Manager and the
//!    file's Properties. Needs the Windows SDK's rc.exe; without it the build
//!    goes on with a warning (the program works the same, only the name shown
//!    by Windows falls back to the file name).

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn stamp() {
    println!("cargo:rerun-if-env-changed=YUGODO_CHANNEL");
    let channel = std::env::var("YUGODO_CHANNEL").unwrap_or_default().trim().to_ascii_lowercase();
    let channel = match channel.as_str() {
        "" => "dev",
        "release" | "dev" | "test" => channel.as_str(),
        other => panic!("YUGODO_CHANNEL must be release, dev or test (got {other:?})"),
    };
    let commit = git(&["rev-parse", "--short=7", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"])
        .map(|b| if b == "HEAD" { "detached".into() } else { b })
        .unwrap_or_else(|| "unknown".into());
    // Tracked files only: build output and private models are not "changes".
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"]).is_some();
    println!("cargo:rustc-env=YUGODO_BUILD_CHANNEL={channel}");
    println!("cargo:rustc-env=YUGODO_BUILD_COMMIT={commit}");
    println!("cargo:rustc-env=YUGODO_BUILD_BRANCH={branch}");
    println!("cargo:rustc-env=YUGODO_BUILD_DIRTY={}", if dirty { "1" } else { "" });
    // Stamp again after a commit, a checkout or a change to this crate.
    // (Once rerun-if-changed is given, cargo reruns only for these.)
    // A path that does not exist would make cargo rerun this every build.
    let branch_ref = git(&["symbolic-ref", "-q", "HEAD"]);
    let watched = [Some("HEAD"), branch_ref.as_deref(), Some("packed-refs"), Some("index")];
    for path in watched.into_iter().flatten().filter_map(|p| git(&["rev-parse", "--git-path", p])) {
        if std::path::Path::new(&path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    for dir in ["src", "assets", "Cargo.toml", "docs", "features"] {
        println!("cargo:rerun-if-changed={dir}");
    }
}

fn main() {
    let rig_path = std::path::Path::new("assets/capture-face/vmcfacial-face.json");
    println!("cargo:rerun-if-changed=assets/capture-face");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("vmcfacial-face.json");
    if rig_path.exists() { std::fs::copy(rig_path, out).expect("embed VMCFacial rig"); }
    else { std::fs::write(out, []).expect("create empty optional rig"); }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/app-icon/yugodo.ico");
    stamp();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // The window's thread (main) creates the GPU pipelines. With DX12 and
    // the FXC compiler, compiling the big mesh shaders overflowed the default
    // 1 MB main-thread stack (RTX 2070, 2026-12-03). 16 MB, reserved only.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:16777216");
    }
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set("FileDescription", "Yugodo")
            .set("ProductName", "Yugodo")
            .set("CompanyName", "HIIIO")
            .set("InternalName", "Yugodo")
            // File icon in Explorer, and the default for the taskbar.
            .set_icon("assets/app-icon/yugodo.ico");
        if let Err(e) = res.compile() {
            println!("cargo:warning=no version info embedded (Windows will show the file name): {e}");
        }
    }
}

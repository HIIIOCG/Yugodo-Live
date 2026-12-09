//! Local routing for paired web clients. Both packaged executables live in
//! the same directory. The route is an installation address, not a credential.
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub fn home() -> Option<&'static Path> {
    static HOME: OnceLock<Option<PathBuf>> = OnceLock::new();
    HOME.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        Some(exe.parent()?.to_owned())
    }).as_deref()
}

/// Folder the Microsoft Store build runs from, under %USERPROFILE%: the
/// Store installs into a read-only folder (WindowsApps), but Yugodo keeps
/// preferences, caches, characters and the MCP token next to its exe.
pub const STORE_COPY: &str = "Yugodo-Store";

/// Called first by `yugodo.exe` and `yugodo-mcp.exe`. When this exe was
/// started through a symbolic link (winget puts one in `WinGet\Links` on
/// PCs that allow them) or from the Store's read-only folder, run the real
/// program from its own writable folder with the same arguments and
/// standard streams, wait for it and return its exit code. Everything that
/// looks for files next to the exe then works unchanged. `None`: carry on.
pub fn relaunch_from_writable_home() -> Option<std::process::ExitCode> {
    if std::env::var_os("YUGODO_RELAUNCHED").is_some() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let target = if is_store_folder(&exe) {
        sync_store_copy(&exe)?
    } else if std::fs::symlink_metadata(&exe).ok()?.file_type().is_symlink() {
        plain_path(std::fs::canonicalize(&exe).ok()?)
    } else {
        return None;
    };
    if target == exe {
        return None;
    }
    let status = std::process::Command::new(&target)
        .args(std::env::args_os().skip(1))
        .env("YUGODO_RELAUNCHED", "1")
        .status();
    match status {
        Ok(status) => Some(std::process::ExitCode::from(status.code().unwrap_or(1).clamp(0, 255) as u8)),
        Err(error) => {
            eprintln!("cannot start {}: {error}; running from {} instead", target.display(), exe.display());
            None
        }
    }
}

/// Inside the folder Windows installs Store / MSIX packages into.
fn is_store_folder(exe: &Path) -> bool {
    cfg!(windows) && exe.to_string_lossy().to_ascii_lowercase().contains("\\windowsapps\\")
}

/// `\\?\C:\x` (what `canonicalize` gives on Windows) to `C:\x`.
fn plain_path(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path,
    }
}

/// Bring %USERPROFILE%\Yugodo-Store up to date with the Store package and
/// return the exe there. Done only when VERSION.txt differs: program files
/// (exes, DLLs, scripts, VERSION/README, skill\) are replaced, everything
/// else is copied only when missing, so the user's models, workspaces and
/// preferences stay as they are.
fn sync_store_copy(exe: &Path) -> Option<PathBuf> {
    let source = exe.parent()?;
    let dest = PathBuf::from(std::env::var_os("USERPROFILE")?).join(STORE_COPY);
    let target = dest.join(exe.file_name()?);
    let version = |dir: &Path| std::fs::read_to_string(dir.join("VERSION.txt")).ok();
    if target.is_file() && version(source).is_some() && version(source) == version(&dest) {
        return Some(target);
    }
    let mut failed = false;
    copy_tree(source, source, &dest, &mut failed);
    if failed {
        eprintln!("some files could not be updated in {} (in use?); trying again next start", dest.display());
    } else if let Some(text) = version(source) {
        let _ = std::fs::write(dest.join("VERSION.txt"), text);
    }
    target.is_file().then_some(target)
}

/// Files of the MSIX package itself, not of Yugodo.
const PACKAGE_ONLY: [&str; 7] =
    ["appxmanifest.xml", "appxblockmap.xml", "appxsignature.p7x", "resources.pri", "[content_types].xml", "appxmetadata", "assets"];

fn copy_tree(root: &Path, dir: &Path, dest: &Path, failed: &mut bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        *failed = true;
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(root) else { continue };
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if dir == root && PACKAGE_ONLY.contains(&name.as_str()) {
            continue;
        }
        let out = dest.join(rel);
        if path.is_dir() {
            copy_tree(root, &path, dest, failed);
            continue;
        }
        if name == "version.txt" && dir == root {
            continue; // written last, after everything else copied
        }
        let program = rel.starts_with("skill")
            || name == "readme.txt"
            || [".exe", ".dll", ".ps1"].iter().any(|ext| name.ends_with(ext));
        if out.is_file() && !program {
            continue;
        }
        if let Some(parent) = out.parent()
            && std::fs::create_dir_all(parent).is_err()
        {
            *failed = true;
            continue;
        }
        if std::fs::copy(&path, &out).is_err() {
            *failed = true;
        }
    }
}

pub fn prefix() -> Option<&'static str> {
    static PREFIX: OnceLock<Option<String>> = OnceLock::new();
    PREFIX.get_or_init(|| {
        let directory = home()?.canonicalize().ok()?;
        let digest = Sha256::digest(directory.as_os_str().as_encoded_bytes());
        Some(format!("/paired/{digest:x}"))
    }).as_deref()
}

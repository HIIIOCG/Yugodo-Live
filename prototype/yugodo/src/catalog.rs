//! The character list of the 選角色 card: the user's own characters
//! (`models/private/` and the workspace's `characters/` folder) and the
//! bundled CC0 ones, with title, authors, VRM version and whether the
//! license limits use. Also copying a `.vrm` from anywhere into the
//! workspace.

use crate::Res;
use crate::model;
use crate::server;
use std::path::{Path, PathBuf};

/// Model names of the workspace's own characters start with this; the
/// rest is the file name inside `<workspace>/characters/`.
pub const WORKSPACE_PREFIX: &str = "@workspace/";
/// Folder of the user's own characters inside the models folder.
pub const PRIVATE_FOLDER: &str = "private";

/// One entry of the list.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelEntry {
    pub name: String,
    pub title: String,
    /// Authors, comma separated; empty when the file names none.
    pub authors: String,
    /// `0.x` or `1.0`; empty when the file could not be read.
    pub version: String,
    /// The license limits who may use the model or how (not a plain
    /// Creative Commons license).
    pub restricted: bool,
    /// The user's own file (private folder or workspace), not a bundled one.
    pub custom: bool,
}

/// The workspace's character folder.
pub fn workspace_characters(workspace: &Path) -> PathBuf {
    workspace.join("characters")
}

fn is_vrm(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("vrm")) && path.is_file()
}

/// `@workspace/<file>.vrm` names of the workspace's characters.
pub fn scan_workspace(workspace: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(workspace_characters(workspace)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|e| is_vrm(&e.path()))
        .filter_map(|e| e.file_name().to_str().map(|f| format!("{WORKSPACE_PREFIX}{f}")))
        .filter(|name| server::validate_name(name).is_ok())
        .collect();
    names.sort();
    names
}

/// The file of a model name: in the models folder, or for `@workspace/`
/// names in the workspace's character folder (which must exist).
pub fn resolve(models_dir: &Path, workspace: Option<&Path>, name: &str) -> Res<PathBuf> {
    let Some(file) = name.strip_prefix(WORKSPACE_PREFIX) else {
        return server::resolve_model(models_dir, name).map_err(|e| e.message);
    };
    server::validate_name(name).map_err(|e| e.message)?;
    let folder = workspace
        .map(workspace_characters)
        .ok_or("this character belongs to a workspace, and none is open")?;
    let folder = folder
        .canonicalize()
        .map_err(|_| "the workspace has no characters folder".to_string())?;
    let path = folder
        .join(file)
        .canonicalize()
        .map_err(|_| format!("no such character: {name}"))?;
    if !path.starts_with(&folder) || !is_vrm(&path) {
        return Err(format!("no such character: {name}"));
    }
    Ok(path)
}

/// Whether a license limits use: anything but a plain Creative Commons
/// license (0.x `licenseName` CC0 / CC_BY...; 1.0 the VRM license with
/// everyone allowed, commercial use, redistribution and modification).
pub fn restricted(license: &crate::vrm::License) -> bool {
    let p = |key: &str| license.permissions.get(key).and_then(|v| v.as_str()).unwrap_or("");
    if let Some(name) = &license.name {
        // 0.x: also who may use it and commercial use.
        let user = p("allowedUserName");
        return !name.starts_with("CC")
            || (!user.is_empty() && user != "Everyone")
            || p("commercialUssageName") == "Disallow";
    }
    let Some(url) = &license.url else {
        return true;
    };
    if url.contains("creativecommons.org") {
        return false;
    }
    let flag = |key: &str| license.permissions.get(key).and_then(|v| v.as_bool()).unwrap_or(false);
    !(p("avatarPermission") == "everyone"
        && p("commercialUsage") == "corporation"
        && flag("allowRedistribution")
        && p("modification") != "prohibited")
}

fn entry(name: &str, path: Option<&Path>, custom: bool) -> ModelEntry {
    let stem = name
        .rsplit('/')
        .next()
        .unwrap_or(name)
        .trim_end_matches(".vrm")
        .to_string();
    match path.map(model::load_info) {
        Some(Ok(info)) => ModelEntry {
            name: name.to_string(),
            title: if info.title.trim().is_empty() { stem } else { info.title.clone() },
            authors: info.authors.join(", "),
            version: info.vrm_version.clone(),
            restricted: restricted(&info.license),
            custom,
        },
        _ => ModelEntry {
            name: name.to_string(),
            title: stem,
            authors: String::new(),
            version: String::new(),
            restricted: true,
            custom,
        },
    }
}

/// Every character the card can choose: the user's own first (private
/// folder, then the workspace), then the bundled ones.
pub fn entries(models_dir: &Path, workspace: Option<&Path>) -> Vec<ModelEntry> {
    let names = server::scan_models(models_dir);
    let private = |n: &str| n.starts_with(&format!("{PRIVATE_FOLDER}/"));
    let mut list: Vec<ModelEntry> = names
        .iter()
        .filter(|n| private(n))
        .map(|n| entry(n, server::resolve_model(models_dir, n).ok().as_deref(), true))
        .collect();
    if let Some(workspace) = workspace {
        list.extend(
            scan_workspace(workspace)
                .iter()
                .map(|n| entry(n, resolve(models_dir, Some(workspace), n).ok().as_deref(), true)),
        );
    }
    list.extend(
        names
            .iter()
            .filter(|n| !private(n))
            .map(|n| entry(n, server::resolve_model(models_dir, n).ok().as_deref(), false)),
    );
    list
}

/// Copy a `.vrm` from anywhere into the workspace's character folder (or,
/// with no workspace open, into `models/private/`), and return its model
/// name. The file is checked first like any untrusted input: an existing
/// `.vrm` file, at most [`model::MAX_FILE_BYTES`], whose glTF / VRM header
/// reads. A file of the same name and content is reused; a different one
/// gets ` (2)`, ` (3)`... added.
pub fn import(source: &Path, models_dir: &Path, workspace: Option<&Path>) -> Res<String> {
    if !source.is_absolute() {
        return Err("give the full path of the .vrm file".to_string());
    }
    let meta = std::fs::metadata(source).map_err(|e| format!("cannot open {}: {e}", source.display()))?;
    if !meta.is_file() || !source.extension().is_some_and(|e| e.eq_ignore_ascii_case("vrm")) {
        return Err("only .vrm files can be added".to_string());
    }
    if meta.len() > model::MAX_FILE_BYTES {
        return Err(format!("files over {} bytes are refused", model::MAX_FILE_BYTES));
    }
    model::load_info(source)?;
    let file = source
        .file_name()
        .and_then(|f| f.to_str())
        .ok_or("the file name is not valid text")?
        .to_string();
    server::validate_name(&file).map_err(|e| e.message)?;
    let (folder, prefix) = match workspace {
        Some(workspace) => (workspace_characters(workspace), WORKSPACE_PREFIX.to_string()),
        None => (models_dir.join(PRIVATE_FOLDER), format!("{PRIVATE_FOLDER}/")),
    };
    std::fs::create_dir_all(&folder).map_err(|e| format!("cannot create {}: {e}", folder.display()))?;
    let bytes = std::fs::read(source).map_err(|e| format!("cannot read {}: {e}", source.display()))?;
    let stem = file[..file.len() - 4].to_string();
    for n in 1..100 {
        let candidate = if n == 1 { file.clone() } else { format!("{stem} ({n}).vrm") };
        let target = folder.join(&candidate);
        match std::fs::read(&target) {
            Ok(existing) if existing == bytes => return Ok(format!("{prefix}{candidate}")),
            Ok(_) => continue,
            Err(_) => {
                std::fs::write(&target, &bytes).map_err(|e| format!("cannot write {}: {e}", target.display()))?;
                return Ok(format!("{prefix}{candidate}"));
            }
        }
    }
    Err("too many files with this name".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_copies_into_the_workspace_and_checks_the_file() {
        let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("models");
        let source = models.join("cool-banana").join("24_CoolBanana.vrm");
        if !source.is_file() {
            return;
        }
        let workspace = std::env::temp_dir().join(format!("yugodo-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&workspace);
        let name = import(&source, &models, Some(&workspace)).expect("imported");
        assert_eq!(name, "@workspace/24_CoolBanana.vrm");
        // The same file again is the same entry.
        assert_eq!(import(&source, &models, Some(&workspace)).unwrap(), name);
        let path = resolve(&models, Some(&workspace), &name).expect("resolves");
        assert!(path.is_file());
        let list = entries(&models, Some(&workspace));
        let mine = list.iter().find(|e| e.name == name).expect("listed");
        assert!(mine.custom && mine.version == "0.x" && !mine.restricted, "{mine:?}");
        assert!(list.iter().any(|e| !e.custom));
        // Not a VRM, relative paths, other extensions, escapes.
        let text = workspace.join("note.vrm");
        std::fs::write(&text, b"hello").unwrap();
        assert!(import(&text, &models, Some(&workspace)).is_err());
        assert!(import(Path::new("x.vrm"), &models, Some(&workspace)).is_err());
        assert!(import(&workspace.join("a.glb"), &models, Some(&workspace)).is_err());
        assert!(resolve(&models, Some(&workspace), "@workspace/../x.vrm").is_err());
        assert!(resolve(&models, None, &name).is_err());
        let _ = std::fs::remove_dir_all(&workspace);
    }
}

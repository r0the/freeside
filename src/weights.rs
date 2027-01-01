use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

fn expand_home(value: &str) -> PathBuf {
    if value == "~" {
        return std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("~"));
    }
    if let Some(rest) = value.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(value)
}

/// Maps a store path to the HuggingFace cache directory name.
///
/// The cache uses `models--<org>--<repo>`; the store uses
/// `<org>/<repo>:<quantization>`. The quantization suffix is not part
/// of the repository name, so it must be dropped before the lookup.
fn cache_repo_name(selection_id: &str) -> Option<String> {
    let (org, rest) = selection_id.split_once('/')?;
    if org.is_empty() || rest.is_empty() {
        return None;
    }
    // The cache directory name cannot contain ':'.
    let repo = rest.split(':').next().unwrap_or(rest);
    if repo.is_empty() {
        return None;
    }
    Some(format!("models--{org}--{repo}"))
}

/// Result of removing a model from the Splash store and cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRemoval {
    pub id: String,
    pub pin_owners_removed: usize,
    pub pins_removed: usize,
    pub snapshots_removed: usize,
    pub blobs_removed: usize,
    pub bytes_freed: u64,
    pub resolved_removed: bool,
}

/// Removes a model: its store selection first, then the cache entries that
/// no other selection pins.
pub fn remove_model(model_id: &str) -> Result<ModelRemoval> {
    let store_root = expand_home("~/Library/Application Support/Splash/models");
    let cache_dir = std::env::var_os("HF_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| expand_home("~/.cache/huggingface"))
        .join("hub");
    let pin_owners = expand_home("~/Library/Application Support/Splash/pin-owners");
    remove_model_in(&store_root, &cache_dir, &pin_owners, model_id)
}

/// Removes a model given explicit store, cache and pin-owner directories.
///
/// The selection link is removed first. Its `pin-owners` record and
/// `refs/splash/<owner>` references are deleted afterwards; a snapshot and
/// its blobs are removed only when no remaining reference pins them.
pub fn remove_model_in(
    store_root: &Path,
    cache_dir: &Path,
    pin_owners_dir: &Path,
    model_id: &str,
) -> Result<ModelRemoval> {
    validate_model_id(model_id)?;
    let selection_path = store_root.join(model_id);
    let meta = fs::symlink_metadata(&selection_path).with_context(|| {
        format!(
            "model '{model_id}' is not installed in {}",
            store_root.display()
        )
    })?;
    if !meta.file_type().is_symlink() {
        bail!(
            "refusing to remove {}: not a model selection link",
            selection_path.display()
        );
    }

    let resolved = fs::canonicalize(&selection_path).ok();
    if let Some(resolved) = &resolved {
        validate_resolved_target(store_root, resolved)?;
    }
    if let Some(resolved) = &resolved
        && assembly_is_held(resolved)
    {
        bail!("model '{model_id}' is being served; stop it, then remove it");
    }

    let selection_canonical = fs::canonicalize(selection_path.parent().unwrap_or(store_root))
        .unwrap_or_else(|_| selection_path.parent().unwrap_or(store_root).to_path_buf())
        .join(
            selection_path
                .file_name()
                .map(|name| name.to_os_string())
                .unwrap_or_default(),
        );

    // Collect the cache repositories/commits the selection's assembly refers
    // to, before its links disappear.
    let mut repo_commits: HashMap<String, HashSet<String>> = HashMap::new();
    if let Some(repo) = cache_repo_name(model_id) {
        repo_commits.entry(repo).or_default();
    }
    if let Some(resolved) = &resolved {
        read_assembly_sources(&resolved.join("model.json"), &mut repo_commits);
    }

    // Find the pin-owners records that belong to this selection path.
    let mut owners = HashSet::new();
    let mut owner_records = Vec::new();
    if let Ok(entries) = fs::read_dir(pin_owners_dir) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !is_hex_digest(&name, 64) || !path.is_file() {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(record) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let Some(link) = record.get("link").and_then(Value::as_str) else {
                continue;
            };
            let record_path = Path::new(link);
            if record_path == selection_path || record_path == selection_canonical {
                owners.insert(name);
                owner_records.push(path);
            }
        }
    }

    // The selection goes first. If this fails, no cache data has been
    // touched yet.
    fs::remove_file(&selection_path)
        .with_context(|| format!("cannot remove selection {}", selection_path.display()))?;

    // Retire the selection's pins and pin-owner records.
    let mut pins_removed = 0usize;
    for owner in &owners {
        pins_removed += remove_owner_pins(cache_dir, owner, &mut repo_commits);
    }
    let mut pin_owners_removed = 0usize;
    for record in owner_records {
        if fs::remove_file(&record).is_ok() {
            pin_owners_removed += 1;
        }
    }

    // Remove snapshots and blobs that are no longer referenced by any pin or
    // cache ref. Shared blobs are kept as long as another snapshot links them.
    let mut snapshots_removed = 0usize;
    let mut blobs_removed = 0usize;
    let mut bytes_freed = 0u64;
    let mut repos: Vec<_> = repo_commits.into_iter().collect();
    repos.sort_by(|a, b| a.0.cmp(&b.0));
    for (repo_name, commits) in repos {
        let repo_dir = cache_dir.join(&repo_name);
        if !repo_dir.is_dir() {
            continue;
        }
        let mut referenced_commits = HashSet::new();
        collect_ref_commits(&repo_dir.join("refs"), &mut referenced_commits);
        for commit in commits {
            if !is_hex_digest(&commit, 40) && !is_hex_digest(&commit, 64) {
                continue;
            }
            if referenced_commits.contains(&commit) {
                continue;
            }
            let snapshot = repo_dir.join("snapshots").join(&commit);
            if snapshot.is_dir() {
                fs::remove_dir_all(&snapshot).with_context(|| {
                    format!("cannot remove cache snapshot {}", snapshot.display())
                })?;
                snapshots_removed += 1;
            }
            remove_empty_dir(&repo_dir.join("snapshots"));
        }
        let (removed, freed) = remove_unreferenced_blobs(&repo_dir)?;
        blobs_removed += removed;
        bytes_freed += freed;
        cleanup_empty_repo(&repo_dir);
    }

    // Drop the resolved assembly once no selection link refers to it.
    let mut resolved_removed = false;
    if let Some(resolved) = &resolved
        && !resolved_is_linked(store_root, resolved)
    {
        if fs::remove_dir_all(resolved).is_ok() {
            resolved_removed = true;
        }
        remove_empty_dir(&store_root.join(".resolved"));
    }

    Ok(ModelRemoval {
        id: model_id.to_string(),
        pin_owners_removed,
        pins_removed,
        snapshots_removed,
        blobs_removed,
        bytes_freed,
        resolved_removed,
    })
}

/// Only assemblies directly below the store's canonical `.resolved`
/// directory may be removed recursively. In particular, a selection symlink
/// must never turn an external directory into a deletion target.
fn validate_resolved_target(store_root: &Path, resolved: &Path) -> Result<()> {
    let store_root = fs::canonicalize(store_root).context("cannot resolve model store")?;
    let resolved_root = fs::canonicalize(store_root.join(".resolved"))
        .context("cannot resolve Splash .resolved directory")?;
    if resolved_root == store_root || !resolved_root.starts_with(&store_root) {
        bail!("refusing to remove an assembly outside the model store's .resolved directory");
    }
    if resolved.parent() != Some(resolved_root.as_path()) || !resolved.is_dir() {
        bail!("refusing to remove an assembly outside the model store's .resolved directory");
    }
    Ok(())
}

fn validate_model_id(model_id: &str) -> Result<()> {
    if model_id.trim().is_empty() {
        bail!("model id must not be empty");
    }
    if model_id.contains('\0') {
        bail!("invalid model id");
    }
    let path = Path::new(model_id);
    let parts: Vec<_> = path
        .components()
        .map(|component| match component {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    if parts.len() < 2 || parts.iter().any(|part| part.is_none()) {
        bail!("invalid model id '{model_id}' (expected GROUP/NAME)");
    }
    if parts
        .iter()
        .flatten()
        .any(|part| part.is_empty() || part.starts_with('.'))
    {
        bail!("invalid model id '{model_id}' (path components must not be hidden)");
    }
    Ok(())
}

fn is_hex_digest(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn assembly_is_held(resolved: &Path) -> bool {
    use std::os::fd::AsRawFd;
    let Ok(file) = fs::File::open(resolved.join("model.json")) else {
        return false;
    };
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        return false;
    }
    let err = std::io::Error::last_os_error();
    matches!(
        err.raw_os_error(),
        Some(code) if code == libc::EWOULDBLOCK || code == libc::EAGAIN
    )
}

fn read_assembly_record(path: &Path) -> Option<Value> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&raw).ok()
}

fn collect_assembly_sources(record: &Value, repo_commits: &mut HashMap<String, HashSet<String>>) {
    if let Some(sources) = record.get("sources").and_then(Value::as_object) {
        for source in sources.values() {
            let Some(repo) = source.get("repo").and_then(Value::as_str) else {
                continue;
            };
            let Some(repo_name) = cache_repo_name(repo) else {
                continue;
            };
            let commits = repo_commits.entry(repo_name).or_default();
            if let Some(revision) = source.get("revision").and_then(Value::as_str) {
                commits.insert(revision.to_string());
            }
        }
    }
    if let Some(files) = record.get("files").and_then(Value::as_object) {
        for file in files.values() {
            let Some(path) = file.get("path").and_then(Value::as_str) else {
                continue;
            };
            if let Some((repo_name, commit)) = cache_repo_from_path(Path::new(path)) {
                repo_commits.entry(repo_name).or_default().insert(commit);
            }
        }
    }
}

fn read_assembly_sources(path: &Path, repo_commits: &mut HashMap<String, HashSet<String>>) {
    if let Some(record) = read_assembly_record(path) {
        collect_assembly_sources(&record, repo_commits);
    }
}

fn cache_file_from_path(path: &Path) -> Option<(String, String, PathBuf)> {
    let components: Vec<String> = path
        .components()
        .filter_map(|component| component.as_os_str().to_str().map(str::to_string))
        .collect();
    for index in 0..components.len() {
        let name = &components[index];
        if name.starts_with("models--")
            && components.get(index + 1).map(String::as_str) == Some("snapshots")
            && let Some(commit) = components.get(index + 2)
        {
            let mut relative = PathBuf::new();
            for component in &components[index + 3..] {
                relative.push(component);
            }
            return Some((name.clone(), commit.clone(), relative));
        }
    }
    None
}

fn cache_repo_from_path(path: &Path) -> Option<(String, String)> {
    cache_file_from_path(path).map(|(repo, commit, _)| (repo, commit))
}

fn remove_owner_pins(
    cache_dir: &Path,
    owner: &str,
    repo_commits: &mut HashMap<String, HashSet<String>>,
) -> usize {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.filter_map(Result::ok) {
        let repo_dir = entry.path();
        if !repo_dir.is_dir() {
            continue;
        }
        let Some(repo_name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !repo_name.starts_with("models--") {
            continue;
        }
        let owner_dir = repo_dir.join("refs/splash").join(owner);
        let Ok(meta) = fs::symlink_metadata(&owner_dir) else {
            continue;
        };
        let commits = repo_commits.entry(repo_name).or_default();
        collect_pin_refs(&owner_dir, commits, &mut removed);
        if meta.is_dir() {
            if fs::remove_dir_all(&owner_dir).is_ok() {
                remove_empty_dir(&repo_dir.join("refs/splash"));
                remove_empty_dir(&repo_dir.join("refs"));
            }
        } else {
            fs::remove_file(&owner_dir).ok();
        }
    }
    removed
}

fn collect_pin_refs(dir: &Path, commits: &mut HashSet<String>, count: &mut usize) {
    fn visit(path: &Path, commits: &mut HashSet<String>, count: &mut usize) {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                visit(&path, commits, count);
                continue;
            }
            *count += 1;
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && (is_hex_digest(name, 40) || is_hex_digest(name, 64))
            {
                commits.insert(name.to_string());
            }
            if let Ok(raw) = fs::read_to_string(&path) {
                let commit = raw.trim();
                if is_hex_digest(commit, 40) || is_hex_digest(commit, 64) {
                    commits.insert(commit.to_string());
                }
            }
        }
    }
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if meta.is_dir() {
        visit(dir, commits, count);
    } else {
        *count += 1;
        if let Some(name) = dir.file_name().and_then(|n| n.to_str())
            && (is_hex_digest(name, 40) || is_hex_digest(name, 64))
        {
            commits.insert(name.to_string());
        }
        if let Ok(raw) = fs::read_to_string(dir) {
            let commit = raw.trim();
            if is_hex_digest(commit, 40) || is_hex_digest(commit, 64) {
                commits.insert(commit.to_string());
            }
        }
    }
}

fn collect_ref_commits(path: &Path, commits: &mut HashSet<String>) {
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            collect_ref_commits(&path, commits);
            continue;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && (is_hex_digest(name, 40) || is_hex_digest(name, 64))
        {
            commits.insert(name.to_string());
        }
        if let Ok(raw) = fs::read_to_string(&path) {
            let commit = raw.trim();
            if is_hex_digest(commit, 40) || is_hex_digest(commit, 64) {
                commits.insert(commit.to_string());
            }
        }
    }
}

fn collect_snapshot_targets(path: &Path, targets: &mut HashSet<PathBuf>) {
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            if let Ok(target) = fs::canonicalize(&path) {
                targets.insert(target);
            }
        } else if meta.is_dir() {
            collect_snapshot_targets(&path, targets);
        } else if meta.is_file()
            && let Ok(target) = fs::canonicalize(&path)
        {
            targets.insert(target);
        }
    }
}

fn remove_unreferenced_blobs(repo_dir: &Path) -> Result<(usize, u64)> {
    let mut referenced = HashSet::new();
    collect_snapshot_targets(&repo_dir.join("snapshots"), &mut referenced);
    let blobs_dir = repo_dir.join("blobs");
    let Ok(entries) = fs::read_dir(&blobs_dir) else {
        return Ok((0, 0));
    };
    let mut removed = 0usize;
    let mut freed = 0u64;
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".incomplete") {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() && !meta.file_type().is_symlink() {
            continue;
        }
        let Ok(target) = fs::canonicalize(&path) else {
            continue;
        };
        if referenced.contains(&target) {
            continue;
        }
        let size = meta.len();
        if fs::remove_file(&path).is_ok() {
            removed += 1;
            freed += size;
        }
    }
    remove_empty_dir(&blobs_dir);
    Ok((removed, freed))
}

fn cleanup_empty_repo(repo_dir: &Path) {
    for name in ["snapshots", "blobs", "refs", "trees", ".no_exist"] {
        remove_empty_dir(&repo_dir.join(name));
    }
    remove_empty_dir(repo_dir);
}

fn remove_empty_dir(dir: &Path) {
    let Ok(mut entries) = fs::read_dir(dir) else {
        return;
    };
    if entries.next().is_none() {
        let _ = fs::remove_dir(dir);
    }
}

fn resolved_is_linked(store_root: &Path, resolved: &Path) -> bool {
    let Ok(target) = fs::canonicalize(resolved) else {
        return false;
    };
    let Ok(groups) = fs::read_dir(store_root) else {
        return false;
    };
    for group in groups.filter_map(Result::ok) {
        let name = group.file_name();
        if name == ".resolved" || name == ".metadata" {
            continue;
        }
        let Ok(entries) = fs::read_dir(group.path()) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink()
                && fs::canonicalize(&path).ok().as_deref() == Some(target.as_path())
            {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_selection_and_unlinked_assembly() {
        let temp = tempfile::tempdir().unwrap();
        let store_root = temp.path().join("models");
        let cache_dir = temp.path().join("cache");
        let pin_dir = temp.path().join("pins");
        let group = store_root.join("unsloth");
        let resolved = store_root.join(".resolved/abc123");
        fs::create_dir_all(&group).unwrap();
        fs::create_dir_all(&resolved).unwrap();
        fs::write(resolved.join("model.json"), b"{}").unwrap();
        let selection = group.join("Model-GGUF:Q4");
        std::os::unix::fs::symlink(&resolved, &selection).unwrap();

        let removal =
            remove_model_in(&store_root, &cache_dir, &pin_dir, "unsloth/Model-GGUF:Q4").unwrap();
        assert!(!selection.exists());
        assert!(!resolved.exists());
        assert!(removal.resolved_removed);
        assert_eq!(removal.snapshots_removed, 0);
    }

    #[test]
    fn refuses_external_resolved_assembly() {
        let temp = tempfile::tempdir().unwrap();
        let store_root = temp.path().join("models");
        let cache_dir = temp.path().join("cache");
        let pin_dir = temp.path().join("pins");
        let group = store_root.join("unsloth");
        let external = temp.path().join("external-assembly");
        fs::create_dir_all(&group).unwrap();
        fs::create_dir_all(store_root.join(".resolved")).unwrap();
        fs::create_dir_all(&external).unwrap();
        fs::write(external.join("model.json"), b"{}").unwrap();
        fs::write(external.join("keep-me"), b"do not delete").unwrap();
        let selection = group.join("Model-GGUF:Q4");
        std::os::unix::fs::symlink(&external, &selection).unwrap();

        let result = remove_model_in(&store_root, &cache_dir, &pin_dir, "unsloth/Model-GGUF:Q4");
        assert!(result.is_err());
        assert!(
            fs::symlink_metadata(&selection)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(external.join("keep-me").exists());
    }

    #[test]
    fn refuses_a_resolved_directory_symlink_outside_the_store() {
        let temp = tempfile::tempdir().unwrap();
        let store_root = temp.path().join("models");
        let cache_dir = temp.path().join("cache");
        let pin_dir = temp.path().join("pins");
        let group = store_root.join("unsloth");
        let external_root = temp.path().join("external-resolved");
        let external = external_root.join("assembly");
        fs::create_dir_all(&group).unwrap();
        fs::create_dir_all(&external).unwrap();
        fs::write(external.join("model.json"), b"{}").unwrap();
        fs::write(external.join("keep-me"), b"do not delete").unwrap();
        std::os::unix::fs::symlink(&external_root, store_root.join(".resolved")).unwrap();
        let selection = group.join("Model-GGUF:Q4");
        std::os::unix::fs::symlink(store_root.join(".resolved/assembly"), &selection).unwrap();

        let result = remove_model_in(&store_root, &cache_dir, &pin_dir, "unsloth/Model-GGUF:Q4");
        assert!(result.is_err());
        assert!(
            fs::symlink_metadata(&selection)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(external.join("keep-me").exists());
    }
}

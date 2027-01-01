use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use sqlx::SqlitePool;

use crate::catalog;

pub const MIN_SUPPORTED_SPLASH_VERSION: &str = "1.9.3";

pub async fn report(pool: &SqlitePool, splash_command: &str) -> Value {
    let models = catalog::list(pool).await.unwrap_or_default();
    let version = splash_version(splash_command).await;
    let supported = version.as_deref().is_some_and(version_supported);
    let warning = match version.as_deref() {
        Some(_) if supported => None,
        Some(version) => Some(format!(
            "Splash {version} is not supported; a version greater than {MIN_SUPPORTED_SPLASH_VERSION} is required"
        )),
        None => Some(format!(
            "Splash executable or version could not be determined; install Splash greater than {MIN_SUPPORTED_SPLASH_VERSION} on PATH or in Homebrew"
        )),
    };
    let source = if splash_command == "splash" {
        "system"
    } else {
        "configured"
    };
    let entries: Vec<Value> = models
        .into_iter()
        .map(|model| {
            let available = model_available(&model.hugging_face_id);
            json!({
                "id": model.id,
                "huggingFaceId": model.hugging_face_id,
                "name": model.name,
                "available": available,
                "sizeBytes": null,
            })
        })
        .collect();
    json!({
        "splash": {
            "version": version,
            "source": source,
            "supported": supported,
            "warning": warning,
        },
        "models": entries,
    })
}

/// Resolves a bare command through PATH and the standard Homebrew/user bin
/// directories. LaunchAgents often have a minimal PATH, so the explicit
/// fallbacks keep an installed Homebrew Splash reachable.
pub fn resolve_splash_command(command: &str) -> String {
    if command.is_empty() || command.contains('/') {
        return command.to_string();
    }
    let mut directories: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    directories.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        directories.push(PathBuf::from(home).join(".local/bin"));
    }
    for directory in directories {
        let candidate = directory.join(command);
        if is_executable(&candidate) {
            return candidate.to_string_lossy().into_owned();
        }
    }
    command.to_string()
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Whether a Splash version is newer than the minimum supported version.
pub fn version_supported(version: &str) -> bool {
    parse_version(version).is_some_and(|version| version > (1, 9, 3))
}

fn parse_version(version: &str) -> Option<(u32, u32, u32)> {
    let version = version.trim();
    let version = version
        .strip_prefix('v')
        .or_else(|| version.strip_prefix('V'))
        .unwrap_or(version);
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts = core.split('.');
    let major = parts.next()?.trim().parse().ok()?;
    let minor = parts.next()?.trim().parse().ok()?;
    let patch = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn version_from_output(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        line.split_whitespace().find_map(|token| {
            let token = token.trim_matches(|character: char| {
                !character.is_ascii_alphanumeric()
                    && !matches!(character, '.' | '-' | '+' | 'v' | 'V')
            });
            let start = token.find(|character: char| character.is_ascii_digit())?;
            let candidate = &token[start..];
            parse_version(candidate)
                .is_some()
                .then(|| candidate.to_string())
        })
    })
}

fn splash_version_sync(command: &str) -> Result<String> {
    let command = resolve_splash_command(command);
    let output = std::process::Command::new(&command)
        .arg("--version")
        .output()
        .with_context(|| format!("could not execute Splash command '{command}'"))?;
    if !output.status.success() {
        bail!("Splash version command failed for '{command}'");
    }
    let text = String::from_utf8_lossy(&output.stdout);
    version_from_output(&text).context("could not parse Splash version output")
}

async fn splash_version(command: &str) -> Option<String> {
    let command = command.to_string();
    tokio::task::spawn_blocking(move || splash_version_sync(&command))
        .await
        .ok()
        .and_then(Result::ok)
}

/// Checks whether the given `owner/repo[:variant]` model is fully present in
/// the local Hugging Face cache. GGUF variants only count as available when a
/// file for that exact variant exists in a snapshot; other variants of the
/// same repository do not satisfy the check.
pub fn model_available(id: &str) -> bool {
    let Some(cache_dir) = cache_dir() else {
        return false;
    };
    let Some((owner, rest)) = id.split_once('/') else {
        return false;
    };
    let (repo, variant) = match rest.split_once(':') {
        Some((repo, variant)) if !variant.is_empty() => (repo, Some(variant)),
        Some((repo, _)) => (repo, None),
        None => (rest, None),
    };
    model_available_in(&cache_dir, owner, repo, variant)
}

fn model_available_in(cache_root: &Path, owner: &str, repo: &str, variant: Option<&str>) -> bool {
    if owner.is_empty() || repo.is_empty() {
        return false;
    }
    let snapshots = cache_root
        .join(format!("models--{owner}--{repo}"))
        .join("snapshots");
    let Ok(entries) = fs::read_dir(&snapshots) else {
        return false;
    };
    entries.filter_map(Result::ok).any(|entry| {
        let snapshot = entry.path();
        snapshot.is_dir() && snapshot_has_model(&snapshot, variant)
    })
}

fn snapshot_has_model(snapshot: &Path, variant: Option<&str>) -> bool {
    match variant {
        Some(variant) => has_variant_weights(snapshot, variant),
        None => has_any_weights(snapshot),
    }
}

fn has_any_weights(snapshot: &Path) -> bool {
    if !snapshot.join("config.json").is_file() {
        return false;
    }
    if let Ok(entries) = fs::read_dir(snapshot) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if is_auxiliary(&name) {
                continue;
            }
            if path.is_dir() {
                if contains_weight_file(&path) {
                    return true;
                }
            } else if name.ends_with(".safetensors")
                || (name.ends_with(".gguf") && !name.starts_with("mmproj"))
            {
                return true;
            }
        }
    }
    false
}

fn has_variant_weights(snapshot: &Path, variant: &str) -> bool {
    let variant_dir = snapshot.join(variant);
    if variant_dir.is_dir() && dir_has_complete_weights(&variant_dir) {
        return true;
    }
    let Ok(entries) = fs::read_dir(snapshot) else {
        return false;
    };
    let names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    for name in &names {
        if !filename_matches_variant(name, variant) {
            continue;
        }
        if split_is_complete(&names, name) {
            return true;
        }
    }
    false
}

fn contains_weight_file(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    for name in &names {
        if !name.ends_with(".gguf") || is_auxiliary(name) {
            continue;
        }
        if split_is_complete(&names, name) {
            return true;
        }
    }
    false
}

fn dir_has_complete_weights(dir: &Path) -> bool {
    contains_weight_file(dir)
}

fn is_auxiliary(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("mmproj")
        || lower.contains("dflash")
        || lower.contains("dspark")
        || lower.contains("imatrix")
        || lower.starts_with("mtp-")
        || lower.contains("/mtp-")
}

fn filename_matches_variant(name: &str, variant: &str) -> bool {
    if !name.ends_with(".gguf") || is_auxiliary(name) {
        return false;
    }
    let stem = &name[..name.len() - ".gguf".len()];
    let split_suffix = split_suffix(stem, variant);
    match split_suffix {
        Some(_) => true,
        None => stem.ends_with(&format!("-{variant}")) || stem.ends_with(&format!(".{variant}")),
    }
}

/// Returns the `NNNNN-of-MMMMM` suffix when the filename is a split part of
/// the given variant.
fn split_suffix<'a>(stem: &'a str, variant: &str) -> Option<&'a str> {
    for marker in [format!("-{variant}-"), format!(".{variant}-")] {
        if let Some(index) = stem.rfind(&marker) {
            let suffix = &stem[index + marker.len()..];
            if is_split_marker(suffix) {
                return Some(suffix);
            }
        }
    }
    None
}

fn is_split_marker(suffix: &str) -> bool {
    let Some((part, rest)) = suffix.split_once("-of-") else {
        return false;
    };
    part.len() == 5
        && rest.len() == 5
        && part.chars().all(|c| c.is_ascii_digit())
        && rest.chars().all(|c| c.is_ascii_digit())
}

fn split_is_complete(names: &[String], name: &str) -> bool {
    let stem = &name[..name.len() - ".gguf".len()];
    let Some(index) = stem.rfind("-of-") else {
        return true;
    };
    let after = &stem[index + "-of-".len()..];
    if after.len() != 5 || !after.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    let Some(part_prefix) = stem[..index].rsplit_once('-').map(|(_, part)| part) else {
        return true;
    };
    if part_prefix.len() != 5 || !part_prefix.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    let total: u32 = match after.parse() {
        Ok(value) => value,
        Err(_) => return true,
    };
    let prefix = &stem[..index - part_prefix.len()];
    (1..=total).all(|part| {
        let candidate = format!("{prefix}{part:05}-of-{after}.gguf");
        names.iter().any(|name| name == &candidate)
    })
}

fn cache_dir() -> Option<PathBuf> {
    if let Some(hf_home) = std::env::var_os("HF_HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(hf_home).join("hub"));
    }
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(|home| PathBuf::from(home).join(".cache/huggingface/hub"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splash_version_must_be_greater_than_the_minimum() {
        assert!(!version_supported("1.8.9"));
        assert!(!version_supported("1.9.3"));
        assert!(version_supported("1.9.4"));
        assert!(version_supported("1.10.0"));
        assert!(version_supported("2.0.0"));
        assert!(!version_supported("unknown"));
        assert!(!version_supported(""));
    }

    #[test]
    fn splash_version_output_is_extracted() {
        assert_eq!(version_from_output("splash 1.10.0"), Some("1.10.0".into()));
        assert_eq!(
            version_from_output("Splash version=v1.9.4"),
            Some("1.9.4".into())
        );
        assert_eq!(version_from_output("no version"), None);
    }

    #[tokio::test]
    async fn report_checks_the_installed_splash_version() {
        use sqlx::sqlite::SqlitePoolOptions;
        use std::os::unix::fs::PermissionsExt;

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::db::init(&pool).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let command = dir.path().join("splash");
        fs::write(&command, "#!/bin/sh\necho 'splash 1.9.3'\n").unwrap();
        let mut permissions = fs::metadata(&command).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&command, permissions).unwrap();

        let old = report(&pool, command.to_str().unwrap()).await;
        assert_eq!(old["splash"]["version"], "1.9.3");
        assert_eq!(old["splash"]["supported"], false);
        assert!(
            old["splash"]["warning"]
                .as_str()
                .unwrap()
                .contains("greater than 1.9.3")
        );

        fs::write(&command, "#!/bin/sh\necho 'splash 1.9.4'\n").unwrap();
        let new = report(&pool, command.to_str().unwrap()).await;
        assert_eq!(new["splash"]["version"], "1.9.4");
        assert_eq!(new["splash"]["supported"], true);
        assert!(new["splash"]["warning"].is_null());
    }

    #[test]
    fn rejects_incomplete_model_ids() {
        assert!(!model_available(""));
        assert!(!model_available("without-owner"));
        assert!(!model_available("owner/"));
    }

    #[test]
    fn variant_requires_matching_file() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir
            .path()
            .join("models--unsloth--Example-GGUF")
            .join("snapshots")
            .join("abc123");
        fs::create_dir_all(&snapshot).unwrap();
        fs::write(snapshot.join("Example-UD-IQ3_XXS.gguf"), b"x").unwrap();
        assert!(model_available_in(
            dir.path(),
            "unsloth",
            "Example-GGUF",
            Some("UD-IQ3_XXS")
        ));
        assert!(!model_available_in(
            dir.path(),
            "unsloth",
            "Example-GGUF",
            Some("UD-Q4_K_XL")
        ));
        fs::write(snapshot.join("Example-UD-Q4_K_XL.gguf"), b"x").unwrap();
        assert!(model_available_in(
            dir.path(),
            "unsloth",
            "Example-GGUF",
            Some("UD-Q4_K_XL")
        ));
    }

    #[test]
    fn variant_matches_folder_style_and_split_parts() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir
            .path()
            .join("models--unsloth--Example-GGUF")
            .join("snapshots")
            .join("abc123");
        let folder = snapshot.join("UD-Q4_K_XL");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("Example-UD-Q4_K_XL-00001-of-00003.gguf"), b"x").unwrap();
        fs::write(folder.join("Example-UD-Q4_K_XL-00002-of-00003.gguf"), b"x").unwrap();
        assert!(!model_available_in(
            dir.path(),
            "unsloth",
            "Example-GGUF",
            Some("UD-Q4_K_XL")
        ));
        fs::write(folder.join("Example-UD-Q4_K_XL-00003-of-00003.gguf"), b"x").unwrap();
        assert!(model_available_in(
            dir.path(),
            "unsloth",
            "Example-GGUF",
            Some("UD-Q4_K_XL")
        ));

        fs::write(snapshot.join("Example-BF16-00001-of-00002.gguf"), b"x").unwrap();
        fs::write(snapshot.join("Example-BF16-00002-of-00002.gguf"), b"x").unwrap();
        assert!(model_available_in(
            dir.path(),
            "unsloth",
            "Example-GGUF",
            Some("BF16")
        ));
    }

    #[test]
    fn non_variant_repo_requires_config_and_weights() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir
            .path()
            .join("models--unsloth--Example-MLX")
            .join("snapshots")
            .join("abc123");
        fs::create_dir_all(&snapshot).unwrap();
        fs::write(snapshot.join("config.json"), b"{}").unwrap();
        assert!(!model_available_in(
            dir.path(),
            "unsloth",
            "Example-MLX",
            None
        ));
        fs::write(snapshot.join("model.safetensors"), b"x").unwrap();
        assert!(model_available_in(
            dir.path(),
            "unsloth",
            "Example-MLX",
            None
        ));
    }
}

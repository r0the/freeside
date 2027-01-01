use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{Value, json};
use sqlx::SqlitePool;

use crate::catalog;

static SPLASH_VERSION: OnceLock<Option<String>> = OnceLock::new();

pub async fn report(pool: &SqlitePool, splash_command: &str) -> Value {
    let models = catalog::list(pool).await.unwrap_or_default();
    let version = splash_version(splash_command).await;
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
            "source": "configured",
            "supported": true,
            "warning": null,
        },
        "models": entries,
    })
}

async fn splash_version(command: &str) -> Option<String> {
    let command = command.to_string();
    tokio::task::spawn_blocking(move || {
        SPLASH_VERSION
            .get_or_init(|| {
                let output = std::process::Command::new(&command)
                    .arg("--version")
                    .output()
                    .ok()?;
                if !output.status.success() {
                    return None;
                }
                let text = String::from_utf8_lossy(&output.stdout);
                let line = text.lines().next()?.trim();
                if line.is_empty() {
                    None
                } else {
                    Some(line.to_string())
                }
            })
            .clone()
    })
    .await
    .ok()
    .flatten()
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

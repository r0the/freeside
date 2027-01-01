use std::path::PathBuf;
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

pub fn model_available(id: &str) -> bool {
    let Some(cache_dir) = cache_dir() else {
        return false;
    };
    let Some((owner, rest)) = id.split_once('/') else {
        return false;
    };
    let repo = rest.split(':').next().unwrap_or(rest);
    if owner.is_empty() || repo.is_empty() {
        return false;
    }
    let repo_dir = cache_dir.join(format!("models--{owner}--{repo}"));
    let snapshots = repo_dir.join("snapshots");
    let Ok(entries) = std::fs::read_dir(snapshots) else {
        return false;
    };
    entries
        .filter_map(Result::ok)
        .any(|entry| entry.path().is_dir())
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
}

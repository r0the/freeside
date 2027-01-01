//! Download and local availability handling for Hugging Face LoRA adapters.
//!
//! The adapter intentionally has no credential argument.  Repository IDs,
//! revisions, and remote file names are validated before they are put into a
//! URL or a filesystem path, and all downloads are staged next to their final
//! destination before being activated.

use crate::catalog::Lora;
use futures_util::StreamExt;
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

const HF_BASE_URL: &str = "https://huggingface.co";
const DEFAULT_REVISION: &str = "main";
const MAX_TREE_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_AVAILABILITY_ENTRIES: usize = 10_000;

/// Maximum number of files downloaded from one repository.
pub const MAX_FILES: usize = 100;
/// Maximum size of one downloaded file.
pub const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024 * 1024;
/// Maximum total size downloaded for one adapter.
pub const MAX_TOTAL_BYTES: u64 = 10 * 1024 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct TreeEntry {
    #[serde(rename = "type")]
    kind: String,
    path: String,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Debug)]
struct RemoteFile {
    path: String,
    declared_size: Option<u64>,
}

/// Validate all fields which can influence a remote URL or a local path.
///
/// Local absolute paths are allowed (they are expanded with `expand_home`),
/// but URL-like values, parent-directory components, and credential query
/// markers are not.  Remote repository IDs must have exactly one `owner/repo`
/// form and revisions must be a single safe path segment.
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

pub fn validate_lora(lora: &Lora) -> Result<(), String> {
    validate_id(&lora.id)?;
    if let Some(revision) = &lora.revision {
        validate_revision(revision)?;
    }
    if let Some(path) = &lora.path {
        validate_local_path(Path::new(path))?;
    }
    Ok(())
}

/// Return the local directory (or an already existing adapter file) for `lora`.
///
/// A configured path is expanded with `expand_home`.  Without one, the target
/// is `~/.local/share/freeside/loras/<owner-repo>`.
pub fn path_for(lora: &Lora) -> Result<PathBuf, String> {
    if let Some(path) = &lora.path {
        let path = Path::new(path);
        validate_local_path(path)?;
        return Ok(expand_home(&path.to_string_lossy()));
    }
    validate_lora(lora)?;

    if std::env::var_os("HOME").is_none_or(|home| home.is_empty()) {
        return Err("cannot determine the default LoRA directory: HOME is not set".into());
    }
    let root = expand_home("~/.local/share/freeside/loras");
    Ok(root.join(sanitized_owner_repo(&lora.id)))
}

/// Return whether `path` contains a non-empty adapter file.
///
/// Common metadata-only files do not make a directory available.
///
/// A target can be either an adapter file itself or a directory containing an
/// adapter.  Symbolic links are deliberately not followed.  The directory walk
/// is bounded so a malformed local directory cannot cause an unbounded scan.
pub fn is_available(path: &Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if metadata.file_type().is_symlink() {
        return false;
    }
    if metadata.is_file() {
        return is_adapter_file(path, &metadata);
    }
    if !metadata.is_dir() {
        return false;
    }

    let mut pending = vec![path.to_path_buf()];
    let mut entries_seen = 0;
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        for entry in entries {
            entries_seen += 1;
            if entries_seen > MAX_AVAILABILITY_ENTRIES {
                return false;
            }
            let Ok(entry) = entry else {
                continue;
            };
            let entry_path = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&entry_path) else {
                continue;
            };
            if metadata.file_type().is_symlink() {
                continue;
            }
            if is_adapter_file(&entry_path, &metadata) {
                return true;
            }
            if metadata.is_dir() {
                pending.push(entry_path);
            }
        }
    }
    false
}

fn is_adapter_file(path: &Path, metadata: &std::fs::Metadata) -> bool {
    if !metadata.is_file() || metadata.len() == 0 {
        return false;
    }
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return true;
    };
    // Metadata-only repositories are not usable adapters.  Other file types
    // are accepted because LoRA repositories can use different weight formats.
    !matches!(
        name.to_ascii_lowercase().as_str(),
        "config.json"
            | "adapter_config.json"
            | "generation_config.json"
            | "tokenizer_config.json"
            | "readme.md"
            | ".gitattributes"
            | "requirements.txt"
            | "pyproject.toml"
    )
}

/// Check availability without performing any network request.
pub fn availability(lora: &Lora) -> Result<bool, String> {
    Ok(is_available(&path_for(lora)?))
}

/// Ensure that the LoRA adapter is available locally and return its target.
///
/// Existing non-empty targets are returned immediately.  An existing but
/// incomplete target is never replaced.  Otherwise the Hugging Face tree is
/// read with `recursive=true&expand=true`, and files are downloaded sequentially
/// through `/resolve/` URLs.  A redirect-following client is used for the CDN
/// redirects, while no authentication or token header is sent.
///
/// Downloads are written to temporary files in a sibling staging directory.
/// The staging directory is renamed to the target only after every file has
/// been downloaded, size-checked, and flushed successfully.
pub async fn ensure_downloaded(lora: &Lora) -> Result<PathBuf, String> {
    let target = path_for(lora)?;
    if target_exists(&target)? {
        if is_available(&target) {
            return Ok(target);
        }
        return Err(incomplete_target_error(&target));
    }

    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::limited(10))
        .connect_timeout(Duration::from_secs(30))
        .user_agent("freeside-lora/0.10")
        .build()
        .map_err(|err| format!("could not create LoRA HTTP client: {err}"))?;
    let revision = lora.revision.as_deref().unwrap_or(DEFAULT_REVISION);
    let files = fetch_tree(&client, &lora.id, revision).await?;
    if files.is_empty() {
        return Err(format!(
            "Hugging Face repository {} contains no downloadable files",
            lora.id
        ));
    }

    let parent = target
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|err| format!("could not create LoRA parent {}: {err}", parent.display()))?;
    let staging = tempfile::Builder::new()
        .prefix(".lora-download-")
        .tempdir_in(parent)
        .map_err(|err| {
            format!(
                "could not create LoRA staging directory in {}: {err}",
                parent.display()
            )
        })?;
    let staging_path = staging.path().to_path_buf();
    let mut total_downloaded = 0u64;

    // Deliberately sequential: a large adapter must not multiply memory and
    // disk usage through concurrent response streams.
    for file in &files {
        download_file(
            &client,
            &lora.id,
            revision,
            file,
            &staging_path,
            &mut total_downloaded,
        )
        .await?;
    }

    if !is_available(&staging_path) {
        return Err(format!(
            "downloaded LoRA {} contains no non-empty adapter file",
            lora.id
        ));
    }

    // Another process may have created the target while downloading.  Never
    // overwrite an incomplete target, including an empty file or directory.
    if target_exists(&target)? {
        if is_available(&target) {
            return Ok(target);
        }
        return Err(incomplete_target_error(&target));
    }

    tokio::fs::rename(&staging_path, &target)
        .await
        .map_err(|err| {
            format!(
                "could not activate downloaded LoRA at {}: {err}",
                target.display()
            )
        })?;
    // The old staging path no longer exists after the rename.  Consuming the
    // TempDir prevents its destructor from trying to remove that path again.
    let _ = staging.keep();
    Ok(target)
}

/// Ensures that a LoRA download has an overall deadline. Dropping the wrapped
/// future on cancellation also closes its response streams and removes the
/// staging directory through the existing RAII guards.
pub async fn ensure_downloaded_with_timeout(
    lora: &Lora,
    timeout_duration: Duration,
) -> Result<PathBuf, String> {
    match tokio::time::timeout(timeout_duration, ensure_downloaded(lora)).await {
        Ok(result) => result,
        Err(_) => Err(format!(
            "LoRA download timed out after {} seconds",
            timeout_duration.as_secs()
        )),
    }
}

fn validate_id(id: &str) -> Result<(), String> {
    if id.trim().is_empty() || id.trim() != id {
        return Err("LoRA id must be a non-empty owner/repo without surrounding whitespace".into());
    }
    let mut components = id.split('/');
    let owner = components.next().unwrap_or_default();
    let repo = components.next().unwrap_or_default();
    if components.next().is_some() || owner.is_empty() || repo.is_empty() {
        return Err("LoRA id must have exactly the form owner/repo".into());
    }
    for component in [owner, repo] {
        if component == "." || component == ".." {
            return Err("LoRA id contains a path traversal component".into());
        }
        if !component
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err("LoRA id contains an invalid or URL-like character".into());
        }
    }
    Ok(())
}

fn validate_revision(revision: &str) -> Result<(), String> {
    if revision.trim().is_empty() || revision.trim() != revision {
        return Err("LoRA revision must be non-empty without surrounding whitespace".into());
    }
    if looks_like_url(revision) || has_credential_marker(revision) {
        return Err("LoRA revision must not be a URL or contain credentials".into());
    }
    if revision
        .chars()
        .any(|c| c.is_control() || matches!(c, '/' | '\\' | '?' | '#' | '%' | ':' | '@'))
    {
        return Err("LoRA revision must be one safe path segment".into());
    }
    if revision == "." || revision == ".." || revision.contains("..") {
        return Err("LoRA revision contains path traversal".into());
    }
    if !revision
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err("LoRA revision contains an invalid character".into());
    }
    Ok(())
}

fn validate_local_path(path: &Path) -> Result<(), String> {
    let value = path.to_string_lossy();
    if value.trim().is_empty() {
        return Err("LoRA path must be non-empty".into());
    }
    if value.contains('\0') || value.contains(['?', '#']) || has_credential_marker(&value) {
        return Err("LoRA path contains an invalid or credential-like value".into());
    }
    if looks_like_url(&value) {
        return Err("LoRA path must be a local path, not a URL".into());
    }
    let normalized = value.replace('\\', "/");
    if normalized.split('/').any(|component| component == "..")
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("LoRA path must not contain parent-directory components".into());
    }
    Ok(())
}

/// Validate a file name returned by the Hugging Face tree API.
///
/// Remote paths are always relative, use `/` separators, and cannot contain
/// absolute/Windows paths, parent components, URL delimiters, or encoded path
/// injection.  Spaces and Unicode are allowed and are percent-encoded when the
/// resolve URL is constructed.
pub fn validate_relative_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("remote LoRA file path must not be empty".into());
    }
    if path.contains('\0')
        || path.chars().any(|c| c.is_control())
        || looks_like_url(path)
        || has_credential_marker(path)
    {
        return Err("remote LoRA file path contains an invalid value".into());
    }
    if path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\\')
        || path.contains(['?', '#', '%', ':'])
        || Path::new(path).is_absolute()
    {
        return Err("remote LoRA file path must be relative and URL-safe".into());
    }
    if Path::new(path)
        .components()
        .any(|component| matches!(component, Component::ParentDir | Component::RootDir))
    {
        return Err("remote LoRA file path contains path traversal".into());
    }
    if path
        .split('/')
        .any(|component| component.is_empty() || component == "." || component == "..")
    {
        return Err("remote LoRA file path contains an unsafe component".into());
    }
    Ok(())
}

fn looks_like_url(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("://")
        || ["http:", "https:", "file:", "ftp:", "mailto:", "data:"]
            .iter()
            .any(|scheme| lower.starts_with(scheme))
}

fn has_credential_marker(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    [
        "token=",
        "secret=",
        "password=",
        "authorization:",
        "api_key=",
        "apikey=",
        "bearer ",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

fn sanitized_owner_repo(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c == '/' {
                '-'
            } else if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn target_exists(target: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(target) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!(
            "could not inspect LoRA target {}: {err}",
            target.display()
        )),
    }
}

fn incomplete_target_error(target: &Path) -> String {
    format!(
        "LoRA target {} exists but is incomplete; refusing to replace it",
        target.display()
    )
}

async fn fetch_tree(client: &Client, id: &str, revision: &str) -> Result<Vec<RemoteFile>, String> {
    let url = format!("{HF_BASE_URL}/api/models/{id}/tree/{revision}?recursive=true&expand=true");
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|err| format!("could not read Hugging Face tree for {id}: {err}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Hugging Face tree request for {id} failed with HTTP {}",
            response.status()
        ));
    }
    let body = read_limited(response, MAX_TREE_RESPONSE_BYTES, "tree response").await?;
    let entries: Vec<TreeEntry> = serde_json::from_slice(&body)
        .map_err(|err| format!("could not parse Hugging Face tree response: {err}"))?;

    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut declared_total = 0u64;
    for entry in entries {
        validate_relative_path(&entry.path)?;
        if entry.kind != "file" {
            continue;
        }
        if !seen.insert(entry.path.clone()) {
            return Err(format!(
                "Hugging Face tree contains duplicate file path {}",
                entry.path
            ));
        }
        if files.len() >= MAX_FILES {
            return Err(format!(
                "Hugging Face tree exceeds the limit of {MAX_FILES} files"
            ));
        }
        if let Some(size) = entry.size {
            if size > MAX_FILE_BYTES {
                return Err(format!(
                    "Hugging Face file {} exceeds the per-file size limit",
                    entry.path
                ));
            }
            declared_total = declared_total
                .checked_add(size)
                .ok_or_else(|| "Hugging Face tree size overflow".to_string())?;
            if declared_total > MAX_TOTAL_BYTES {
                return Err(format!(
                    "Hugging Face tree exceeds the total size limit of {MAX_TOTAL_BYTES} bytes"
                ));
            }
        }
        files.push(RemoteFile {
            path: entry.path,
            declared_size: entry.size,
        });
    }
    Ok(files)
}

async fn read_limited(
    response: reqwest::Response,
    limit: usize,
    description: &str,
) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|err| format!("could not read {description}: {err}"))?;
        let new_len = body
            .len()
            .checked_add(chunk.len())
            .ok_or_else(|| format!("{description} is too large"))?;
        if new_len > limit {
            return Err(format!("{description} exceeds the size limit"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn download_file(
    client: &Client,
    id: &str,
    revision: &str,
    file: &RemoteFile,
    staging: &Path,
    total_downloaded: &mut u64,
) -> Result<(), String> {
    let destination = staging.join(&file.path);
    let parent = destination
        .parent()
        .ok_or_else(|| format!("remote LoRA file {} has no parent", file.path))?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|err| format!("could not create LoRA download directory: {err}"))?;

    let url = resolve_url(id, revision, &file.path)?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|err| format!("could not download LoRA file {}: {err}", file.path))?;
    if !response.status().is_success() {
        return Err(format!(
            "download of LoRA file {} failed with HTTP {}",
            file.path,
            response.status()
        ));
    }
    if let Some(length) = response.content_length() {
        let new_total = (*total_downloaded)
            .checked_add(length)
            .ok_or_else(|| "total LoRA download size overflow".to_string())?;
        check_download_limits(length, new_total, &file.path)?;
    }

    let temp = tempfile::Builder::new()
        .prefix(".lora-file-")
        .tempfile_in(parent)
        .map_err(|err| format!("could not create temporary LoRA file: {err}"))?;
    let output = tokio::fs::File::from_std(
        temp.reopen()
            .map_err(|err| format!("could not reopen temporary LoRA file: {err}"))?,
    );
    let mut output = output;
    let mut stream = response.bytes_stream();
    let mut file_downloaded = 0u64;
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|err| format!("could not read LoRA file {}: {err}", file.path))?;
        let chunk_len = chunk.len() as u64;
        file_downloaded = file_downloaded
            .checked_add(chunk_len)
            .ok_or_else(|| format!("LoRA file {} size overflow", file.path))?;
        let new_total = (*total_downloaded)
            .checked_add(chunk_len)
            .ok_or_else(|| "total LoRA download size overflow".to_string())?;
        check_download_limits(file_downloaded, new_total, &file.path)?;
        output
            .write_all(&chunk)
            .await
            .map_err(|err| format!("could not write LoRA file {}: {err}", file.path))?;
        *total_downloaded = new_total;
    }
    output
        .flush()
        .await
        .map_err(|err| format!("could not flush LoRA file {}: {err}", file.path))?;
    output
        .sync_all()
        .await
        .map_err(|err| format!("could not sync LoRA file {}: {err}", file.path))?;
    drop(output);

    if let Some(expected) = file.declared_size
        && file_downloaded != expected
    {
        return Err(format!(
            "LoRA file {} size mismatch: expected {expected}, received {file_downloaded}",
            file.path
        ));
    }
    temp.persist_noclobber(&destination).map_err(|err| {
        format!(
            "could not activate temporary LoRA file {}: {}",
            destination.display(),
            err.error
        )
    })?;
    Ok(())
}

fn check_download_limits(file_size: u64, total_size: u64, path: &str) -> Result<(), String> {
    if file_size > MAX_FILE_BYTES {
        return Err(format!("LoRA file {path} exceeds the per-file size limit"));
    }
    if total_size > MAX_TOTAL_BYTES {
        return Err(format!(
            "LoRA download exceeds the total size limit of {MAX_TOTAL_BYTES} bytes"
        ));
    }
    Ok(())
}

fn resolve_url(id: &str, revision: &str, path: &str) -> Result<String, String> {
    validate_relative_path(path)?;
    let mut encoded = String::new();
    for (index, component) in path.split('/').enumerate() {
        if index > 0 {
            encoded.push('/');
        }
        for byte in component.as_bytes() {
            if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'.' | b'_' | b'~') {
                encoded.push(*byte as char);
            } else {
                encoded.push('%');
                encoded.push_str(&format!("{byte:02X}"));
            }
        }
    }
    Ok(format!("{HF_BASE_URL}/{id}/resolve/{revision}/{encoded}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn lora(id: &str) -> Lora {
        Lora {
            id: id.into(),
            ..Default::default()
        }
    }

    #[test]
    fn validates_repository_ids_and_revisions() {
        assert!(validate_lora(&lora("owner/adapter")).is_ok());
        for id in [
            "adapter",
            "owner/",
            "/adapter",
            "owner/adapter/extra",
            "owner//adapter",
            "../adapter",
            "owner/../adapter",
            "https://example.com/owner/adapter",
            "owner/adapter?token=secret",
        ] {
            assert!(validate_lora(&lora(id)).is_err(), "id {id:?} must fail");
        }

        for revision in ["", " ", "main/other", "../main", "https://example.com"] {
            let value = Lora {
                revision: Some(revision.into()),
                ..lora("owner/adapter")
            };
            assert!(
                validate_lora(&value).is_err(),
                "revision {revision:?} must fail"
            );
        }
        assert!(
            validate_lora(&Lora {
                revision: Some("v1.2".into()),
                ..lora("owner/adapter")
            })
            .is_ok()
        );
    }

    #[test]
    fn validates_local_paths() {
        for path in [
            "../adapter",
            "safe/../../adapter",
            "..\\adapter",
            "https://example.com/adapter",
            "/tmp/adapter?token=secret",
        ] {
            let value = Lora {
                path: Some(path.to_string()),
                ..lora("owner/adapter")
            };
            assert!(
                validate_lora(&value).is_err(),
                "local path {path:?} must fail"
            );
        }
        let absolute = Lora {
            path: Some("/tmp/adapter".to_string()),
            ..lora("owner/adapter")
        };
        assert!(path_for(&absolute).is_ok());
    }

    #[test]
    fn validates_remote_relative_paths() {
        for path in [
            "adapter_model.safetensors",
            "nested/adapter.bin",
            "space name.safetensors",
            "unicode-ä.safetensors",
        ] {
            assert!(validate_relative_path(path).is_ok(), "path {path:?}");
        }
        for path in [
            "",
            "/tmp/adapter",
            "../adapter",
            "safe/../../adapter",
            "..\\adapter",
            "C:\\adapter",
            "https://example.com/adapter",
            "safe//adapter",
            "safe/./adapter",
            "adapter?token=secret",
            "adapter%2e%2e%2fescape",
        ] {
            assert!(
                validate_relative_path(path).is_err(),
                "path {path:?} must fail"
            );
        }
    }

    #[test]
    fn default_path_uses_sanitized_owner_repo() {
        let value = lora("owner/adapter");
        let expected = expand_home("~/.local/share/freeside/loras/owner-adapter");
        assert_eq!(path_for(&value).unwrap(), expected);
        assert_eq!(sanitized_owner_repo("owner/adapter"), "owner-adapter");
    }

    #[test]
    fn configured_path_is_expanded() {
        let value = Lora {
            path: Some("~/adapter".into()),
            ..lora("owner/adapter")
        };
        assert_eq!(path_for(&value).unwrap(), expand_home("~/adapter"));
    }

    #[test]
    fn availability_checks_files_and_directories() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("adapter.safetensors");
        assert!(!is_available(&file));
        fs::write(&file, b"").unwrap();
        assert!(!is_available(&file));
        fs::write(&file, b"weights").unwrap();
        assert!(is_available(&file));

        let directory = temp.path().join("adapter-dir");
        let configured = Lora {
            path: Some(directory.to_string_lossy().into_owned()),
            ..lora("owner/adapter")
        };
        fs::create_dir(&directory).unwrap();
        assert!(!is_available(&directory));
        assert!(!availability(&configured).unwrap());
        fs::write(directory.join("config.json"), b"{}").unwrap();
        assert!(!is_available(&directory));
        fs::write(directory.join("adapter.safetensors"), b"weights").unwrap();
        assert!(is_available(&directory));
        assert!(availability(&configured).unwrap());

        let nested = directory.join("nested");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("adapter.bin"), b"weights").unwrap();
        assert!(is_available(&directory));
    }

    #[tokio::test]
    async fn incomplete_target_is_not_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("adapter");
        fs::create_dir(&target).unwrap();
        let incomplete = target.join("adapter.safetensors");
        fs::write(&incomplete, b"").unwrap();
        let value = Lora {
            path: Some(target.to_string_lossy().into_owned()),
            ..lora("owner/adapter")
        };

        let error = ensure_downloaded(&value).await.unwrap_err();
        assert!(error.contains("incomplete"));
        assert!(incomplete.exists());
        assert_eq!(fs::read(&incomplete).unwrap(), b"");
    }
}

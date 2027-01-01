use serde_json::{Map, Value};

/// Structured download progress extracted from one Splash output line.
/// Splash currently exposes repository-level progress; per-file progress is
/// included when the output provides a file name.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct DownloadObservation {
    pub repo: Option<String>,
    pub file: Option<String>,
    pub done_bytes: Option<f64>,
    pub total_bytes: Option<f64>,
    pub percent: Option<f64>,
    pub bytes_per_second: Option<f64>,
}

/// Parses either a structured JSON download event or the human-readable
/// `Downloading <repo>: …` compatibility format. Other lines can still carry
/// a file name or percent value and are returned as partial observations.
pub fn parse_download_observation(line: &str) -> Option<DownloadObservation> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        let value: Value = serde_json::from_str(trimmed).ok()?;
        return parse_json_download(value.as_object()?);
    }

    let text = strip_splash_timestamp(trimmed).trim();
    if let Some(rest) = text.strip_prefix("Downloading ") {
        if let Some((repo, tail)) = rest.split_once(": ") {
            let repo = repo.trim();
            if repo.is_empty() {
                return None;
            }
            let (done_bytes, total_bytes, percent) = match parse_progress_tail(tail.trim()) {
                Some((done, total, percent)) => (Some(done.round()), Some(total.round()), percent),
                None => (None, None, parse_percent(tail)),
            };
            return Some(DownloadObservation {
                repo: Some(repo.to_string()),
                file: extract_file_name(text),
                done_bytes,
                total_bytes,
                percent,
                ..Default::default()
            });
        }
    }

    let file = extract_file_name(text);
    let percent = parse_percent(text);
    if file.is_none() && percent.is_none() {
        return None;
    }
    Some(DownloadObservation {
        file,
        percent,
        ..Default::default()
    })
}

/// Extracts a percent value such as `(25%)` or `25 %` from a line.
pub fn parse_percent(line: &str) -> Option<f64> {
    extract_percent(line).filter(|value| (0.0..=100.0).contains(value))
}

fn parse_json_download(object: &Map<String, Value>) -> Option<DownloadObservation> {
    let kind = object
        .get("event")
        .or_else(|| object.get("type"))
        .and_then(Value::as_str)?;
    let normalized = kind.to_ascii_lowercase().replace('-', "_");
    if !matches!(
        normalized.as_str(),
        "download_progress" | "download" | "progress"
    ) {
        return None;
    }

    let repo = json_string(object, &["repo", "repository", "model"]);
    let file = json_string(object, &["file", "filename", "fileName", "path"]).and_then(|value| {
        let name = file_name_only(&value);
        (!name.is_empty()).then_some(name)
    });
    let done_bytes = json_f64(
        object,
        &[
            "done_bytes",
            "doneBytes",
            "downloaded_bytes",
            "downloadedBytes",
            "completed_bytes",
            "completedBytes",
        ],
    )
    .filter(|value| *value >= 0.0);
    let total_bytes = json_f64(
        object,
        &[
            "total_bytes",
            "totalBytes",
            "size_bytes",
            "sizeBytes",
            "expected_bytes",
            "expectedBytes",
        ],
    )
    .filter(|value| *value >= 0.0);
    let percent = json_f64(object, &["percent", "percentage", "progress"])
        .filter(|value| (0.0..=100.0).contains(value));
    let bytes_per_second = json_f64(
        object,
        &[
            "bytes_per_second",
            "bytesPerSecond",
            "rate_bytes_per_second",
        ],
    )
    .filter(|value| *value >= 0.0);

    if repo.is_none()
        && file.is_none()
        && done_bytes.is_none()
        && total_bytes.is_none()
        && percent.is_none()
        && bytes_per_second.is_none()
    {
        return None;
    }
    Some(DownloadObservation {
        repo,
        file,
        done_bytes,
        total_bytes,
        percent,
        bytes_per_second,
    })
}

fn json_string(object: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(value) = object.get(*key).and_then(Value::as_str) {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn json_f64(object: &Map<String, Value>, keys: &[&str]) -> Option<f64> {
    for key in keys {
        let Some(value) = object.get(*key) else {
            continue;
        };
        let parsed = match value {
            Value::Number(number) => number.as_f64(),
            Value::String(text) => parse_number(text.trim()),
            _ => None,
        };
        if let Some(value) = parsed
            && value.is_finite()
        {
            return Some(value);
        }
    }
    None
}

/// Strips Splash's optional leading local `HH:MM:SS ` timestamp.
fn strip_splash_timestamp(line: &str) -> &str {
    let bytes = line.as_bytes();
    if bytes.len() >= 9
        && bytes[0..2].iter().all(|byte| byte.is_ascii_digit())
        && bytes[2] == b':'
        && bytes[3..5].iter().all(|byte| byte.is_ascii_digit())
        && bytes[5] == b':'
        && bytes[6..8].iter().all(|byte| byte.is_ascii_digit())
        && bytes[8] == b' '
    {
        &line[9..]
    } else {
        line
    }
}

fn parse_progress_tail(tail: &str) -> Option<(f64, f64, Option<f64>)> {
    let percent = parse_percent(tail);
    let lower = tail.to_ascii_lowercase();
    let (left, right) = if let Some(index) = lower.find(" of ") {
        (&tail[..index], &tail[index + 4..])
    } else if let Some((left, right)) = tail.split_once('/') {
        (left, right)
    } else {
        return None;
    };
    let (done, done_unit) = parse_quantity(left)?;
    let (total, total_unit) = parse_quantity(right)?;
    let unit = match (done_unit, total_unit) {
        (Some(unit), _) => unit,
        (None, Some(unit)) => unit,
        (None, None) => 1.0,
    };
    let done_bytes = done * done_unit.unwrap_or(unit);
    let total_bytes = total * total_unit.unwrap_or(unit);
    if !done_bytes.is_finite() || !total_bytes.is_finite() || done_bytes < 0.0 || total_bytes < 0.0
    {
        return None;
    }
    Some((done_bytes, total_bytes, percent))
}

fn parse_quantity(text: &str) -> Option<(f64, Option<f64>)> {
    let mut tokens = text.split_whitespace();
    let number = parse_number(tokens.next()?)?;
    let mut unit = None;
    for token in tokens {
        let cleaned =
            token.trim_matches(|character: char| matches!(character, '(' | ')' | ',' | ';'));
        if cleaned.is_empty() || cleaned.contains('%') {
            continue;
        }
        let multiplier = parse_unit(cleaned)?;
        if unit.is_none() {
            unit = Some(multiplier);
        }
    }
    Some((number, unit))
}

fn parse_number(token: &str) -> Option<f64> {
    let cleaned: String = token
        .chars()
        .filter(|character| {
            character.is_ascii_digit() || matches!(character, '.' | ',' | '+' | '-')
        })
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    let normalized = if cleaned.contains('.') {
        cleaned.replace(',', "")
    } else if let Some((whole, fractional)) = cleaned.split_once(',')
        && !fractional.contains(',')
    {
        if fractional.len() == 3 {
            format!("{whole}{fractional}")
        } else {
            format!("{whole}.{fractional}")
        }
    } else {
        cleaned.replace(',', "")
    };
    let value = normalized.parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}

fn extract_percent(text: &str) -> Option<f64> {
    let index = text.find('%')?;
    let prefix = &text[..index];
    let start = prefix
        .char_indices()
        .rev()
        .find(|(_, character)| {
            let character = *character;
            !(character.is_ascii_digit() || matches!(character, '.' | ',' | '+' | '-'))
        })
        .map(|(index, character)| index + character.len_utf8())
        .unwrap_or(0);
    let value = parse_number(prefix.get(start..)?.trim())?;
    (value >= 0.0).then_some(value)
}

fn parse_unit(token: &str) -> Option<f64> {
    match token.to_ascii_lowercase().as_str() {
        "b" | "byte" | "bytes" => Some(1.0),
        "k" | "kb" => Some(1e3),
        "m" | "mb" => Some(1e6),
        "g" | "gb" => Some(1e9),
        "t" | "tb" => Some(1e12),
        "kib" => Some(1024.0),
        "mib" => Some(1024f64.powi(2)),
        "gib" => Some(1024f64.powi(3)),
        "tib" => Some(1024f64.powi(4)),
        _ => None,
    }
}

/// Finds a weight file name in free-form output. The returned value is the
/// base name only, so absolute cache paths are not exposed in the API.
fn extract_file_name(text: &str) -> Option<String> {
    const EXTENSIONS: [&str; 5] = [".gguf", ".safetensors", ".bin", ".pth", ".onnx"];
    for token in text.split(|character: char| {
        character.is_whitespace()
            || matches!(
                character,
                '"' | '\'' | '`' | '[' | ']' | '(' | ')' | '{' | '}' | ',' | ';' | '|'
            )
    }) {
        let cleaned = token.trim_matches(|character| matches!(character, ':' | '<' | '>' | '='));
        if cleaned.is_empty() {
            continue;
        }
        let name = file_name_only(cleaned);
        let lower = name.to_ascii_lowercase();
        if EXTENSIONS
            .iter()
            .any(|extension| lower.len() > extension.len() && lower.ends_with(extension))
        {
            return Some(name);
        }
    }
    None
}

fn file_name_only(value: &str) -> String {
    value
        .rsplit(|character| character == '/' || character == '\\')
        .next()
        .unwrap_or(value)
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_human_download_progress() {
        let observation =
            parse_download_observation("Downloading owner/model: 0.50 of 2.00 GB (25%)").unwrap();
        assert_eq!(observation.repo.as_deref(), Some("owner/model"));
        assert_eq!(observation.done_bytes, Some(500_000_000.0));
        assert_eq!(observation.total_bytes, Some(2_000_000_000.0));
        assert_eq!(observation.percent, Some(25.0));

        let observation = parse_download_observation(
            "12:34:56 Downloading owner/model: /cache/model-UD-Q4_K_M.gguf 0.50 of 2.00 GB (25%)",
        )
        .unwrap();
        assert_eq!(observation.repo.as_deref(), Some("owner/model"));
        assert_eq!(observation.file.as_deref(), Some("model-UD-Q4_K_M.gguf"));
    }

    #[test]
    fn parses_json_download_event() {
        let observation = parse_download_observation(
            r#"{"event":"download_progress","repo":"incoai/Model-DFlash2","file":"/cache/Model-DFlash2.gguf","doneBytes":500000000,"totalBytes":2000000000,"percent":25,"bytesPerSecond":1024}"#,
        )
        .unwrap();
        assert_eq!(observation.repo.as_deref(), Some("incoai/Model-DFlash2"));
        assert_eq!(observation.file.as_deref(), Some("Model-DFlash2.gguf"));
        assert_eq!(observation.done_bytes, Some(500_000_000.0));
        assert_eq!(observation.total_bytes, Some(2_000_000_000.0));
        assert_eq!(observation.percent, Some(25.0));
        assert_eq!(observation.bytes_per_second, Some(1024.0));
    }

    #[test]
    fn extracts_file_and_percent_from_other_lines() {
        let observation = parse_download_observation("Fetching model.gguf: 42%").unwrap();
        assert_eq!(observation.file.as_deref(), Some("model.gguf"));
        assert_eq!(observation.percent, Some(42.0));
        assert!(parse_download_observation("Fetching 1 file(s), 2.00 GB").is_none());
    }

    #[test]
    fn percent_parser_handles_unicode_and_invalid_values() {
        assert_eq!(parse_percent("0.5 of 2 GB é%"), None);
        assert_eq!(parse_percent("0.5 of 2 GB 😀%"), None);
        assert_eq!(parse_percent("0.5 of 2 GB (25%)"), Some(25.0));
        assert_eq!(parse_percent("101%"), None);
    }
}

//! Centralized compatibility adapter for Splash output and structured signals.
//!
//! All Splash-specific parsing lives in this module. Structured sources (JSON
//! event lines and `/ready`/`/status` responses) take precedence over
//! human-readable log text, which remains supported as a documented fallback.
//! See `docs/splash-output.md` for the event schema and fixture update process.

use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) const DIAGNOSTIC_THROTTLE: Duration = Duration::from_secs(10);
pub(crate) const NO_MARKER_GRACE: Duration = Duration::from_secs(5);
pub(crate) const DIAGNOSTIC_SAMPLE_MAX_CHARS: usize = 160;
pub(crate) const DIAGNOSTIC_EVENT: &str = "splash.output.unrecognized";

/// State-relevant events extracted from Splash output or structured responses.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SplashEvent {
    DownloadProgress {
        repo: String,
        done_bytes: f64,
        total_bytes: f64,
        percent: Option<f64>,
    },
    Loading {
        model: Option<String>,
    },
    WarmingUp {
        step: u64,
        total: u64,
    },
    Ready,
    MissingModel,
}

/// Classification of one output line. Only `Event` may mutate router state.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SplashLine {
    Event(SplashEvent),
    /// A normal Splash log line that carries no state-relevant event.
    Ignored,
    /// A line that looks like an expected marker/structured event but could not
    /// be parsed. It is used only for diagnostics, never for state changes.
    Unrecognized,
}

/// Optional structured state extracted from a Splash JSON response.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct StructuredStatus {
    pub ready: Option<bool>,
    pub missing_model: bool,
    pub events: Vec<SplashEvent>,
}

impl StructuredStatus {
    pub(crate) fn has_signal(&self) -> bool {
        self.ready.is_some() || self.missing_model || !self.events.is_empty()
    }
}

/// Parsed Splash 1.9+ `serve-<port>.json` record. Only trusted when its PID
/// matches the spawned child process.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ServeRecord {
    pub pid: u32,
    pub phase: String,
    pub warmup: Option<ServeRecordWarmup>,
    pub failure: Option<ServeRecordFailure>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ServeRecordWarmup {
    pub steps_done: u64,
    pub steps: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ServeRecordFailure {
    pub kind: String,
    pub message: String,
    pub bound: Option<String>,
    pub required_bytes: Option<u64>,
    pub budget_bytes: Option<u64>,
    pub plan_context_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ServeRecordError {
    Missing,
    Invalid(String),
    StalePid { record_pid: u32, expected_pid: u32 },
}

impl ServeRecord {
    pub(crate) fn events(&self, model: Option<&str>) -> Vec<SplashEvent> {
        match self.phase.as_str() {
            "loading" => vec![SplashEvent::Loading {
                model: model.map(str::to_string),
            }],
            "warming" => {
                if let Some(warmup) = &self.warmup {
                    vec![SplashEvent::WarmingUp {
                        step: warmup.steps_done,
                        total: warmup.steps,
                    }]
                } else {
                    vec![SplashEvent::Loading {
                        model: model.map(str::to_string),
                    }]
                }
            }
            "ready" => vec![SplashEvent::Ready],
            "failed" if self.is_missing_model() => vec![SplashEvent::MissingModel],
            _ => Vec::new(),
        }
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.phase == "ready"
    }

    pub(crate) fn is_missing_model(&self) -> bool {
        self.failure.as_ref().is_some_and(|failure| {
            matches!(
                failure.kind.as_str(),
                "model" | "install" | "missing" | "not_installed"
            )
        })
    }

    pub(crate) fn failure_summary(&self) -> Option<String> {
        self.failure.as_ref().map(|failure| {
            let kind = if failure.kind.is_empty() {
                "failure"
            } else {
                failure.kind.as_str()
            };
            if failure.message.is_empty() {
                kind.to_string()
            } else {
                format!("{kind}: {}", failure.message)
            }
        })
    }
}

pub(crate) fn parse_serve_record_value(
    value: &Value,
    expected_pid: u32,
) -> Result<ServeRecord, ServeRecordError> {
    let object = value
        .as_object()
        .ok_or_else(|| ServeRecordError::Invalid("record is not a JSON object".into()))?;
    let pid = object
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok())
        .ok_or_else(|| ServeRecordError::Invalid("record has no valid pid".into()))?;
    if pid != expected_pid {
        return Err(ServeRecordError::StalePid {
            record_pid: pid,
            expected_pid,
        });
    }
    let phase = object
        .get("phase")
        .and_then(Value::as_str)
        .map(|phase| phase.trim().to_ascii_lowercase())
        .filter(|phase| !phase.is_empty())
        .ok_or_else(|| ServeRecordError::Invalid("record has no phase".into()))?;

    let warmup = object.get("warmup").and_then(|value| {
        let warmup = value.as_object()?;
        let steps_done = warmup
            .get("steps_done")
            .or_else(|| warmup.get("stepsDone"))
            .and_then(Value::as_u64)?;
        let steps = warmup
            .get("steps")
            .or_else(|| warmup.get("total"))
            .and_then(Value::as_u64)?;
        Some(ServeRecordWarmup { steps_done, steps })
    });

    let failure = match object.get("failure") {
        None | Some(Value::Null) => None,
        Some(Value::Object(failure)) => {
            let kind = failure
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_ascii_lowercase();
            let message = failure
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            Some(ServeRecordFailure {
                kind,
                message,
                bound: failure
                    .get("bound")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                required_bytes: failure.get("required_bytes").and_then(Value::as_u64),
                budget_bytes: failure.get("budget_bytes").and_then(Value::as_u64),
                plan_context_tokens: failure.get("plan_context_tokens").and_then(Value::as_u64),
            })
        }
        Some(_) => {
            return Err(ServeRecordError::Invalid(
                "record failure is not an object".into(),
            ));
        }
    };
    if phase == "failed" && failure.is_none() {
        return Err(ServeRecordError::Invalid(
            "failed record has no failure object".into(),
        ));
    }
    Ok(ServeRecord {
        pid,
        phase,
        warmup,
        failure,
    })
}

pub(crate) fn read_serve_record_file(
    path: &Path,
    expected_pid: u32,
) -> Result<ServeRecord, ServeRecordError> {
    let raw = std::fs::read_to_string(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            ServeRecordError::Missing
        } else {
            ServeRecordError::Invalid(error.to_string())
        }
    })?;
    let value: Value =
        serde_json::from_str(&raw).map_err(|error| ServeRecordError::Invalid(error.to_string()))?;
    parse_serve_record_value(&value, expected_pid)
}

pub(crate) fn read_serve_record_in_dirs(
    dirs: &[PathBuf],
    port: u16,
    expected_pid: u32,
) -> Option<ServeRecord> {
    for dir in dirs {
        let path = dir.join(format!("serve-{port}.json"));
        match read_serve_record_file(&path, expected_pid) {
            Ok(record) => return Some(record),
            Err(ServeRecordError::StalePid { .. }) => continue,
            Err(ServeRecordError::Missing | ServeRecordError::Invalid(_)) => continue,
        }
    }
    None
}

/// Runtime directories where Splash 1.9+ stores `serve-<port>.json`.
///
/// `FREESIDE_SPLASH_RUNTIME_DIR` overrides discovery (used by tests and
/// custom installs). Otherwise the packaged Application Support location and
/// source-checkout `build/runtime` derived from the configured command are
/// checked.
pub(crate) fn serve_record_runtime_dirs(command: &str) -> Vec<PathBuf> {
    if let Some(value) = std::env::var_os("FREESIDE_SPLASH_RUNTIME_DIR")
        && !value.is_empty()
    {
        return vec![PathBuf::from(value)];
    }
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join("Library/Application Support/Splash/runtime"));
    }
    let mut command_path = PathBuf::from(command);
    if !command_path.is_absolute()
        && let Some(path_var) = std::env::var_os("PATH")
    {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(command);
            if candidate.is_file() {
                command_path = candidate;
                break;
            }
        }
    }
    let resolved = std::fs::canonicalize(&command_path).unwrap_or(command_path);
    for candidate in [resolved, PathBuf::from(command)] {
        for ancestor in candidate.ancestors().take(6) {
            if ancestor.join("install/paths.py").is_file() {
                let runtime = ancestor.join("build/runtime");
                if !dirs.contains(&runtime) {
                    dirs.push(runtime);
                }
            }
            let libexec_runtime = ancestor.join("libexec/server");
            if libexec_runtime.is_dir() {
                // Packaged Homebrew installs share Application Support; keep
                // checking their sibling build/runtime only if present.
                let runtime = ancestor.join("libexec/build/runtime");
                if runtime.is_dir() && !dirs.contains(&runtime) {
                    dirs.push(runtime);
                }
            }
        }
    }
    dirs
}

pub(crate) struct SplashOutputDiagnostics {
    context: String,
    phase: String,
    started: Instant,
    phase_started: Instant,
    throttle: Duration,
    last_warning: Option<Instant>,
    unrecognized_lines: u64,
    recognized_events: u64,
    recognized_in_phase: bool,
    warned_no_markers: bool,
}

pub(crate) type OutputDiagnosticsHandle = Arc<Mutex<SplashOutputDiagnostics>>;

#[derive(Debug, Clone)]
pub(crate) struct OutputWarning {
    pub event: &'static str,
    pub message: String,
    pub fields: Map<String, Value>,
}

pub(crate) fn new_diagnostics_handle(
    context: impl Into<String>,
    now: Instant,
) -> OutputDiagnosticsHandle {
    Arc::new(Mutex::new(SplashOutputDiagnostics::new(context, now)))
}

pub(crate) fn begin_output_phase(diagnostics: &OutputDiagnosticsHandle, phase: &str, now: Instant) {
    let mut diag = diagnostics
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    diag.begin_phase(phase, now);
}

pub(crate) fn observe_output(
    diagnostics: &OutputDiagnosticsHandle,
    raw_line: &str,
    now: Instant,
) -> (SplashLine, Option<OutputWarning>) {
    let classification = classify_line(raw_line);
    let mut diag = diagnostics
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let warning = diag.observe(&classification, raw_line, now);
    (classification, warning)
}

pub(crate) fn record_structured_signal(diagnostics: &OutputDiagnosticsHandle) {
    let mut diag = diagnostics
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    diag.record_structured_signal();
}

pub(crate) fn check_no_markers(
    diagnostics: &OutputDiagnosticsHandle,
    now: Instant,
    grace: Duration,
) -> Option<OutputWarning> {
    let mut diag = diagnostics
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    diag.check_no_expected_markers(now, grace)
}

pub(crate) fn finish_output_phase(
    diagnostics: &OutputDiagnosticsHandle,
    now: Instant,
) -> Option<OutputWarning> {
    let mut diag = diagnostics
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    diag.finish_phase(now)
}

impl SplashOutputDiagnostics {
    pub(crate) fn new(context: impl Into<String>, now: Instant) -> Self {
        Self {
            context: context.into(),
            phase: "start".into(),
            started: now,
            phase_started: now,
            throttle: DIAGNOSTIC_THROTTLE,
            last_warning: None,
            unrecognized_lines: 0,
            recognized_events: 0,
            recognized_in_phase: false,
            warned_no_markers: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_throttle(mut self, throttle: Duration) -> Self {
        self.throttle = throttle;
        self
    }

    pub(crate) fn begin_phase(&mut self, phase: &str, now: Instant) {
        self.phase = phase.to_string();
        self.phase_started = now;
        self.recognized_in_phase = false;
        self.warned_no_markers = false;
    }

    pub(crate) fn record_structured_signal(&mut self) {
        self.recognized_events += 1;
        self.recognized_in_phase = true;
    }

    pub(crate) fn observe(
        &mut self,
        line: &SplashLine,
        raw_line: &str,
        now: Instant,
    ) -> Option<OutputWarning> {
        match line {
            SplashLine::Event(_) => {
                self.recognized_events += 1;
                self.recognized_in_phase = true;
                None
            }
            SplashLine::Ignored => None,
            SplashLine::Unrecognized => {
                self.unrecognized_lines += 1;
                let throttled = self
                    .last_warning
                    .is_some_and(|last| now.saturating_duration_since(last) < self.throttle);
                if throttled {
                    return None;
                }
                self.last_warning = Some(now);
                let sample = sanitize_sample(raw_line);
                let mut fields = self.base_fields(now);
                fields.insert("unrecognizedLines".into(), json!(self.unrecognized_lines));
                fields.insert("sample".into(), json!(sample));
                Some(OutputWarning {
                    event: DIAGNOSTIC_EVENT,
                    message: format!(
                        "Unrecognized Splash output in {} ({}): {}",
                        self.context, self.phase, sample
                    ),
                    fields,
                })
            }
        }
    }

    pub(crate) fn check_no_expected_markers(
        &mut self,
        now: Instant,
        grace: Duration,
    ) -> Option<OutputWarning> {
        if self.recognized_in_phase || self.warned_no_markers {
            return None;
        }
        if now.saturating_duration_since(self.phase_started) < grace {
            return None;
        }
        self.warned_no_markers = true;
        self.last_warning = Some(now);
        let mut fields = self.base_fields(now);
        fields.insert("context".into(), json!(self.context));
        fields.insert("phase".into(), json!(self.phase));
        fields.insert("recognizedEvents".into(), json!(self.recognized_events));
        fields.insert("unrecognizedLines".into(), json!(self.unrecognized_lines));
        Some(OutputWarning {
            event: DIAGNOSTIC_EVENT,
            message: format!(
                "No expected Splash output markers observed in {} ({})",
                self.context, self.phase
            ),
            fields,
        })
    }

    pub(crate) fn finish_phase(&mut self, now: Instant) -> Option<OutputWarning> {
        self.check_no_expected_markers(now, Duration::ZERO)
    }

    fn base_fields(&self, now: Instant) -> Map<String, Value> {
        let mut fields = Map::new();
        fields.insert("context".into(), json!(self.context));
        fields.insert("phase".into(), json!(self.phase));
        fields.insert(
            "elapsedMs".into(),
            json!(now.saturating_duration_since(self.started).as_millis() as u64),
        );
        fields.insert("recognizedEvents".into(), json!(self.recognized_events));
        fields
    }
}

fn sanitize_sample(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.trim().chars();
    let mut truncated = false;
    for _ in 0..DIAGNOSTIC_SAMPLE_MAX_CHARS {
        let Some(c) = chars.next() else {
            break;
        };
        out.push(if c.is_control() { ' ' } else { c });
    }
    if chars.next().is_some() {
        truncated = true;
    }
    if truncated {
        out.push('…');
    }
    out
}

/// Strips Splash's optional leading local `HH:MM:SS ` timestamp.
pub(crate) fn strip_splash_timestamp(line: &str) -> &str {
    let bytes = line.as_bytes();
    if bytes.len() >= 9
        && bytes[0..2].iter().all(|b| b.is_ascii_digit())
        && bytes[2] == b':'
        && bytes[3..5].iter().all(|b| b.is_ascii_digit())
        && bytes[5] == b':'
        && bytes[6..8].iter().all(|b| b.is_ascii_digit())
        && bytes[8] == b' '
    {
        &line[9..]
    } else {
        line
    }
}

/// Classifies one physical line of Splash output.
pub(crate) fn classify_line(raw_line: &str) -> SplashLine {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() {
        return SplashLine::Ignored;
    }
    // Structured JSON event lines take precedence over human-readable text.
    if trimmed.starts_with('{') {
        if let Some(event) = parse_json_event_line(trimmed) {
            return SplashLine::Event(event);
        }
        return match serde_json::from_str::<Value>(trimmed) {
            Ok(Value::Object(object)) => {
                if object.contains_key("event") || object.contains_key("type") {
                    SplashLine::Unrecognized
                } else {
                    SplashLine::Ignored
                }
            }
            _ => SplashLine::Unrecognized,
        };
    }

    let text = strip_splash_timestamp(trimmed).trim();
    if text.is_empty() {
        return SplashLine::Ignored;
    }
    if let Some(event) = parse_download_line(text) {
        return SplashLine::Event(event);
    }
    if starts_with_ascii_ci(text, "downloading") {
        return SplashLine::Unrecognized;
    }
    if let Some(event) = parse_loading_line(text) {
        return SplashLine::Event(event);
    }
    if starts_with_ascii_ci(text, "warming up") {
        return match parse_warming_up(text) {
            Some((step, total)) => SplashLine::Event(SplashEvent::WarmingUp { step, total }),
            None => SplashLine::Unrecognized,
        };
    }
    if is_ready_line(text) {
        return SplashLine::Event(SplashEvent::Ready);
    }
    if text_indicates_missing_model(text) {
        return SplashLine::Event(SplashEvent::MissingModel);
    }
    SplashLine::Ignored
}

/// Compatibility helper for callers that only need the missing-model signal.
pub(crate) fn line_indicates_missing_model(line: &str) -> bool {
    matches!(
        classify_line(line),
        SplashLine::Event(SplashEvent::MissingModel)
    )
}

/// Parses the current and historical human-readable download progress formats.
///
/// This function intentionally does not strip a leading timestamp; callers
/// using `classify_line` get timestamp stripping, while direct callers keep the
/// historical strict behavior.
pub(crate) fn parse_download_line(line: &str) -> Option<SplashEvent> {
    let rest = line.strip_prefix("Downloading ")?;
    let (repo, tail) = rest.split_once(": ")?;
    let repo = repo.trim();
    if repo.is_empty() {
        return None;
    }
    let (done_bytes, total_bytes, percent) = parse_progress_tail(tail.trim())?;
    Some(SplashEvent::DownloadProgress {
        repo: repo.to_string(),
        done_bytes: done_bytes.round(),
        total_bytes: total_bytes.round(),
        percent,
    })
}

fn parse_progress_tail(tail: &str) -> Option<(f64, f64, Option<f64>)> {
    let percent = extract_percent(tail);
    let lower = tail.to_ascii_lowercase();
    let (left, right) = if let Some(idx) = lower.find(" of ") {
        (&tail[..idx], &tail[idx + 4..])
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
    // If only the total carried a unit, both values use it. If both carried
    // units, each keeps its own multiplier.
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
        let cleaned = token.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | ';'));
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
        .filter(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '+' | '-'))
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
    let idx = text.find('%')?;
    let prefix = &text[..idx];
    let start = prefix
        .rfind(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',' || c == '+' || c == '-'))
        .map(|i| i + 1)
        .unwrap_or(0);
    let value = parse_number(prefix[start..].trim())?;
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

fn parse_loading_line(text: &str) -> Option<SplashEvent> {
    if !starts_with_ascii_ci(text, "loading") {
        return None;
    }
    let rest = &text["loading".len()..];
    if let Some(ch) = rest.chars().next()
        && ch.is_ascii_alphanumeric()
    {
        return None;
    }
    let rest = rest.trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, '·' | ':' | '-' | '—' | '–')
    });
    let rest = if rest.len() >= 5 && rest[..5].eq_ignore_ascii_case("model") {
        let after = &rest[5..];
        after
            .strip_prefix(' ')
            .or_else(|| after.strip_prefix(':'))
            .unwrap_or(after)
            .trim()
    } else {
        rest.trim()
    };
    Some(SplashEvent::Loading {
        model: (!rest.is_empty()).then_some(rest.to_string()),
    })
}

fn parse_warming_up(text: &str) -> Option<(u64, u64)> {
    let lower = text.to_ascii_lowercase();
    let prefix = "warming up";
    if !lower.starts_with(prefix) {
        return None;
    }
    let rest = &text[prefix.len()..];
    let rest = rest.trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, '·' | ':' | '-' | '—' | '–')
    });
    let rest = if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case("step") {
        rest[4..].trim_start_matches(|c: char| c.is_whitespace() || c == ':')
    } else {
        rest
    };
    if let Some((left, right)) = rest.split_once('/') {
        let step = first_u64(left)?;
        let total = first_u64(right)?;
        return Some((step, total));
    }
    let mut numbers = Vec::new();
    for token in rest.split_whitespace() {
        if let Ok(value) = token
            .trim_matches(|c: char| !c.is_ascii_digit())
            .parse::<u64>()
        {
            numbers.push(value);
            if numbers.len() == 2 {
                return Some((numbers[0], numbers[1]));
            }
        }
    }
    None
}

fn first_u64(text: &str) -> Option<u64> {
    let digits: String = text
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

fn is_ready_line(text: &str) -> bool {
    if !starts_with_ascii_ci(text, "ready") {
        return false;
    }
    match text["ready".len()..].chars().next() {
        None => true,
        Some(c) => !c.is_ascii_alphanumeric(),
    }
}

fn starts_with_ascii_ci(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

fn text_indicates_missing_model(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "hf_hub_offline",
        "not installed",
        "not available locally",
        "model is missing",
        "is missing locally",
        "not present locally",
        "no local model",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// Parses one JSON event line. Returns `None` for non-events or malformed
/// event payloads.
pub(crate) fn parse_json_event_line(line: &str) -> Option<SplashEvent> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let object = value.as_object()?;
    parse_json_event_object(object, None)
}

fn parse_json_event_object(
    object: &Map<String, Value>,
    default_repo: Option<&str>,
) -> Option<SplashEvent> {
    let kind = object
        .get("event")
        .or_else(|| object.get("type"))
        .and_then(Value::as_str)?;
    let normalized = kind.to_ascii_lowercase().replace('-', "_");
    match normalized.as_str() {
        "download_progress" | "download" | "progress" => {
            parse_json_download_event(object, default_repo)
        }
        "loading" => Some(SplashEvent::Loading {
            model: object
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string),
        }),
        "warming_up" | "warming" => {
            let step = json_u64(object, &["step", "current", "currentStep", "current_step"])?;
            let total = json_u64(object, &["total", "totalSteps", "total_steps", "steps"])?;
            Some(SplashEvent::WarmingUp { step, total })
        }
        "ready" => Some(SplashEvent::Ready),
        "missing_model" | "model_missing" | "missing" | "not_installed" => {
            Some(SplashEvent::MissingModel)
        }
        _ => None,
    }
}

fn parse_json_download_event(
    object: &Map<String, Value>,
    default_repo: Option<&str>,
) -> Option<SplashEvent> {
    let repo = object
        .get("repo")
        .or_else(|| object.get("repository"))
        .or_else(|| object.get("model"))
        .and_then(Value::as_str)
        .or(default_repo)
        .map(str::trim)
        .filter(|repo| !repo.is_empty())?;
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
    )?;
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
    )?;
    let percent = json_f64(object, &["percent", "percentage"]).or_else(|| {
        object.get("progress").and_then(|v| match v {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => {
                let trimmed = s.trim();
                parse_number(trimmed.strip_suffix('%').unwrap_or(trimmed))
            }
            _ => None,
        })
    });
    if !done_bytes.is_finite() || !total_bytes.is_finite() || done_bytes < 0.0 || total_bytes < 0.0
    {
        return None;
    }
    Some(SplashEvent::DownloadProgress {
        repo: repo.to_string(),
        done_bytes: done_bytes.round(),
        total_bytes: total_bytes.round(),
        percent,
    })
}

fn json_f64(object: &Map<String, Value>, keys: &[&str]) -> Option<f64> {
    for key in keys {
        let Some(value) = object.get(*key) else {
            continue;
        };
        let parsed = match value {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => parse_number(s),
            _ => None,
        };
        if let Some(v) = parsed
            && v.is_finite()
        {
            return Some(v);
        }
    }
    None
}

fn json_u64(object: &Map<String, Value>, keys: &[&str]) -> Option<u64> {
    for key in keys {
        let Some(value) = object.get(*key) else {
            continue;
        };
        let parsed = match value {
            Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|v| v.max(0.0) as u64)),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        };
        if let Some(v) = parsed {
            return Some(v);
        }
    }
    None
}

/// Parses the optional structured fields of a `/ready` response.
pub(crate) fn parse_ready_response(value: &Value) -> Option<bool> {
    let object = value.as_object()?;
    if let Some(ready) = object.get("ready").and_then(Value::as_bool) {
        return Some(ready);
    }
    let phase = object
        .get("phase")
        .or_else(|| object.get("status"))
        .and_then(Value::as_str)?;
    Some(normalize_phase(phase) == "ready")
}

/// Parses optional structured readiness/loading/progress fields from `/status`.
pub(crate) fn parse_status_response(value: &Value) -> Option<StructuredStatus> {
    let object = value.as_object()?;
    let model = object.get("model").and_then(Value::as_str);
    let mut status = StructuredStatus::default();
    let mut ready = object.get("ready").and_then(Value::as_bool);

    if object
        .get("model_missing")
        .or_else(|| object.get("missing_model"))
        .or_else(|| object.get("missing_locally"))
        .or_else(|| object.get("not_installed"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        status.missing_model = true;
    }

    if let Some(phase) = object
        .get("phase")
        .or_else(|| object.get("state"))
        .and_then(Value::as_str)
    {
        match normalize_phase(phase).as_str() {
            "ready" => ready = Some(true),
            "loading" | "starting" => {
                ready = Some(false);
                if !status
                    .events
                    .iter()
                    .any(|e| matches!(e, SplashEvent::Loading { .. }))
                {
                    status.events.push(SplashEvent::Loading {
                        model: model.map(str::to_string),
                    });
                }
            }
            "warming_up" | "warmingup" => {
                ready = Some(false);
                status.events.push(SplashEvent::WarmingUp {
                    step: json_u64(object, &["step", "currentStep", "current_step"]).unwrap_or(0),
                    total: json_u64(object, &["totalSteps", "total_steps", "total", "steps"])
                        .unwrap_or(0),
                });
            }
            "downloading" | "download" => {
                ready = Some(false);
            }
            "missing"
            | "missing_model"
            | "model_missing"
            | "not_available_locally"
            | "not_installed" => {
                ready = Some(false);
                status.missing_model = true;
            }
            "failed" | "error" | "stopped" => {
                ready = Some(false);
            }
            _ => {}
        }
    }

    if let Some(event) = parse_json_loading_field(object.get("loading"), model)
        && !status.events.contains(&event)
    {
        status.events.push(event);
    }

    for key in [
        "download",
        "download_progress",
        "downloadProgress",
        "progress",
        "downloads",
    ] {
        let Some(value) = object.get(key) else {
            continue;
        };
        match value {
            Value::Object(download) => {
                if let Some(event) = parse_json_download_event(download, model) {
                    status.events.push(event);
                }
            }
            Value::Array(downloads) => {
                for entry in downloads {
                    if let Value::Object(download) = entry
                        && let Some(event) = parse_json_download_event(download, model)
                    {
                        status.events.push(event);
                    }
                }
            }
            _ => {}
        }
    }

    if ready == Some(true) && !status.events.contains(&SplashEvent::Ready) {
        status.events.push(SplashEvent::Ready);
    }
    if status.missing_model && !status.events.contains(&SplashEvent::MissingModel) {
        status.events.push(SplashEvent::MissingModel);
    }
    status.ready = ready;
    Some(status)
}

fn parse_json_loading_field(
    value: Option<&Value>,
    default_model: Option<&str>,
) -> Option<SplashEvent> {
    match value? {
        Value::Bool(true) => Some(SplashEvent::Loading {
            model: default_model.map(str::to_string),
        }),
        Value::String(stage) => match normalize_phase(stage).as_str() {
            "loading" | "starting" => Some(SplashEvent::Loading {
                model: default_model.map(str::to_string),
            }),
            "warming_up" | "warmingup" => Some(SplashEvent::WarmingUp { step: 0, total: 0 }),
            _ => None,
        },
        Value::Object(object) => {
            let stage = object
                .get("stage")
                .or_else(|| object.get("phase"))
                .or_else(|| object.get("state"))
                .and_then(Value::as_str)
                .map(normalize_phase);
            let warming = matches!(stage.as_deref(), Some("warming_up" | "warmingup"))
                || object.contains_key("totalSteps")
                || object.contains_key("total_steps");
            if warming {
                Some(SplashEvent::WarmingUp {
                    step: json_u64(object, &["step", "currentStep", "current_step"]).unwrap_or(0),
                    total: json_u64(object, &["totalSteps", "total_steps", "total", "steps"])
                        .unwrap_or(0),
                })
            } else {
                Some(SplashEvent::Loading {
                    model: object
                        .get("model")
                        .and_then(Value::as_str)
                        .or(default_model)
                        .map(str::to_string),
                })
            }
        }
        _ => None,
    }
}

fn normalize_phase(value: &str) -> String {
    value.trim().to_ascii_lowercase().replace(['-', ' '], "_")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn strips_splash_status_timestamps() {
        assert_eq!(
            strip_splash_timestamp("12:34:56 Loading · owner/model"),
            "Loading · owner/model"
        );
        assert_eq!(
            strip_splash_timestamp("Loading · owner/model"),
            "Loading · owner/model"
        );
        assert_eq!(strip_splash_timestamp("äöü Loading"), "äöü Loading");
        assert_eq!(strip_splash_timestamp("1:34:56 Loading"), "1:34:56 Loading");
    }

    #[test]
    fn parses_download_progress_lines() {
        let parsed = parse_download_line("Downloading owner/model: 0.50 of 2.00 GB (25%)").unwrap();
        assert_eq!(
            parsed,
            SplashEvent::DownloadProgress {
                repo: "owner/model".into(),
                done_bytes: 500_000_000.0,
                total_bytes: 2_000_000_000.0,
                percent: Some(25.0),
            }
        );
        assert!(parse_download_line("12:34:56 Downloading owner/model: 0.50 of 2.00 GB").is_none());
    }

    #[test]
    fn classifies_timestamped_download_lines_via_adapter() {
        let SplashLine::Event(SplashEvent::DownloadProgress {
            repo,
            done_bytes,
            total_bytes,
            percent,
        }) = classify_line("12:34:56 Downloading owner/model: 0.50 of 2.00 GB (25%)")
        else {
            panic!("expected download event");
        };
        assert_eq!(repo, "owner/model");
        assert_eq!(done_bytes, 500_000_000.0);
        assert_eq!(total_bytes, 2_000_000_000.0);
        assert_eq!(percent, Some(25.0));
    }

    #[test]
    fn parses_units_percent_and_slash_variants() {
        let SplashLine::Event(SplashEvent::DownloadProgress {
            done_bytes,
            total_bytes,
            percent,
            ..
        }) = classify_line("Downloading owner/model: 512.00 MB of 2.00 GB (25.6%)")
        else {
            panic!("expected download event");
        };
        assert_eq!(done_bytes.round(), 512_000_000.0);
        assert_eq!(total_bytes.round(), 2_000_000_000.0);
        assert_eq!(percent, Some(25.6));

        let SplashLine::Event(SplashEvent::DownloadProgress {
            done_bytes,
            total_bytes,
            percent,
            ..
        }) = classify_line("12:00:01 Downloading owner/model: 0.50 GiB of 2.00 GiB")
        else {
            panic!("expected binary unit event");
        };
        assert_eq!(done_bytes.round(), 536_870_912.0);
        assert_eq!(total_bytes.round(), 2_147_483_648.0);
        assert_eq!(percent, None);

        let SplashLine::Event(SplashEvent::DownloadProgress {
            done_bytes,
            total_bytes,
            percent,
            ..
        }) = classify_line("Downloading owner/model: 0.5/2 GB")
        else {
            panic!("expected slash event");
        };
        assert_eq!(done_bytes.round(), 500_000_000.0);
        assert_eq!(total_bytes.round(), 2_000_000_000.0);
        assert_eq!(percent, None);
    }

    #[test]
    fn classifies_loading_warming_ready_and_missing() {
        assert_eq!(
            classify_line("12:34:56 Loading · owner/model"),
            SplashLine::Event(SplashEvent::Loading {
                model: Some("owner/model".into())
            })
        );
        assert_eq!(
            classify_line("Warming up · 3 of 10 steps"),
            SplashLine::Event(SplashEvent::WarmingUp { step: 3, total: 10 })
        );
        assert_eq!(classify_line("12:34:56 Warm up 2/5"), SplashLine::Ignored);
        assert_eq!(
            classify_line("09:00:00 Warming up: 2/5"),
            SplashLine::Event(SplashEvent::WarmingUp { step: 2, total: 5 })
        );
        assert_eq!(
            classify_line("12:34:56 Ready"),
            SplashLine::Event(SplashEvent::Ready)
        );
        assert_eq!(
            classify_line("Error: model is missing locally"),
            SplashLine::Event(SplashEvent::MissingModel)
        );
        assert_eq!(
            classify_line("HF_HUB_OFFLINE is set; model not installed"),
            SplashLine::Event(SplashEvent::MissingModel)
        );
        assert!(line_indicates_missing_model("no local model found"));
        assert!(!line_indicates_missing_model("Started · request 1"));
    }

    #[test]
    fn unknown_and_malformed_lines_are_classified_for_diagnostics() {
        assert_eq!(
            classify_line("Started · request 1 · input 10"),
            SplashLine::Ignored
        );
        assert_eq!(
            classify_line("Downloading ??? malformed"),
            SplashLine::Unrecognized
        );
        assert_eq!(
            classify_line("Warming up · many steps"),
            SplashLine::Unrecognized
        );
        assert_eq!(
            classify_line(r#"{"event":"download_progress","#),
            SplashLine::Unrecognized
        );
        assert_eq!(
            classify_line(r#"{"event":"new_future_event"}"#),
            SplashLine::Unrecognized
        );
    }

    #[test]
    fn parses_json_event_lines() {
        let event = parse_json_event_line(
            r#"{"event":"download_progress","repo":"owner/model","done_bytes":500000000,"total_bytes":2000000000,"percent":25}"#,
        )
        .unwrap();
        assert_eq!(
            event,
            SplashEvent::DownloadProgress {
                repo: "owner/model".into(),
                done_bytes: 500_000_000.0,
                total_bytes: 2_000_000_000.0,
                percent: Some(25.0),
            }
        );
        assert_eq!(
            classify_line(r#"{"type":"warming_up","step":2,"total":4}"#),
            SplashLine::Event(SplashEvent::WarmingUp { step: 2, total: 4 })
        );
        assert_eq!(
            classify_line(r#"{"event":"loading","model":"owner/model"}"#),
            SplashLine::Event(SplashEvent::Loading {
                model: Some("owner/model".into())
            })
        );
        assert_eq!(
            classify_line(r#"{"event":"ready"}"#),
            SplashLine::Event(SplashEvent::Ready)
        );
        assert_eq!(
            classify_line(r#"{"event":"missing_model","model":"owner/model"}"#),
            SplashLine::Event(SplashEvent::MissingModel)
        );
    }

    #[test]
    fn parses_structured_ready_and_status_responses() {
        assert_eq!(
            parse_ready_response(&json!({"ready": true, "model": "owner/model"})),
            Some(true)
        );
        assert_eq!(
            parse_ready_response(&json!({"phase": "loading"})),
            Some(false)
        );
        assert_eq!(parse_ready_response(&json!({})), None);

        let status = parse_status_response(&json!({
            "model": "owner/model",
            "phase": "warming_up",
            "loading": {"stage": "warming_up", "step": 3, "totalSteps": 10},
            "download": {
                "repo": "owner/model",
                "doneBytes": 500000000,
                "totalBytes": 2000000000,
                "percent": 25
            }
        }))
        .unwrap();
        assert_eq!(status.ready, Some(false));
        assert!(status.has_signal());
        assert!(
            status
                .events
                .contains(&SplashEvent::WarmingUp { step: 3, total: 10 })
        );
        assert!(status.events.contains(&SplashEvent::DownloadProgress {
            repo: "owner/model".into(),
            done_bytes: 500_000_000.0,
            total_bytes: 2_000_000_000.0,
            percent: Some(25.0),
        }));

        let ready = parse_status_response(&json!({"phase": "ready", "model": "m"})).unwrap();
        assert_eq!(ready.ready, Some(true));
        assert!(ready.events.contains(&SplashEvent::Ready));

        let missing = parse_status_response(&json!({"model_missing": true})).unwrap();
        assert!(missing.missing_model);
        assert_eq!(missing.events, vec![SplashEvent::MissingModel]);
    }

    #[test]
    fn fixture_files_parse_to_expected_events() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/splash_output");
        let mut fixtures: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("json"))
            .collect();
        fixtures.sort();
        assert!(
            fixtures.len() >= 3,
            "expected versioned Splash output fixtures in {}",
            dir.display()
        );
        for path in fixtures {
            let raw = std::fs::read_to_string(&path).unwrap();
            let fixture: Value = serde_json::from_str(&raw).unwrap();
            assert!(
                fixture
                    .get("fixtureVersion")
                    .and_then(Value::as_u64)
                    .is_some(),
                "fixture {} needs fixtureVersion",
                path.display()
            );
            assert!(
                fixture.get("name").and_then(Value::as_str).is_some(),
                "fixture {} needs name",
                path.display()
            );
            let lines = fixture["lines"].as_array().unwrap();
            assert!(!lines.is_empty());
            for case in lines {
                let input = case["input"].as_str().unwrap();
                let kind = case["kind"].as_str().unwrap();
                let classification = classify_line(input);
                match kind {
                    "event" => {
                        let SplashLine::Event(event) = classification else {
                            panic!(
                                "fixture {} line {:?} should produce event, got {:?}",
                                path.display(),
                                input,
                                classification
                            );
                        };
                        assert_event_matches_fixture(
                            &event,
                            &case["expect"],
                            path.as_path(),
                            input,
                        );
                    }
                    "ignored" => assert_eq!(
                        classification,
                        SplashLine::Ignored,
                        "fixture {} line {:?}",
                        path.display(),
                        input
                    ),
                    "unrecognized" => assert_eq!(
                        classification,
                        SplashLine::Unrecognized,
                        "fixture {} line {:?}",
                        path.display(),
                        input
                    ),
                    other => panic!("unknown fixture kind {other}"),
                }
            }
        }
    }

    fn assert_event_matches_fixture(
        event: &SplashEvent,
        expected: &Value,
        path: &std::path::Path,
        input: &str,
    ) {
        let name = expected["event"].as_str().unwrap();
        match (event, name) {
            (
                SplashEvent::DownloadProgress {
                    repo,
                    done_bytes,
                    total_bytes,
                    percent,
                },
                "download_progress",
            ) => {
                assert_eq!(
                    repo,
                    expected["repo"].as_str().unwrap(),
                    "fixture {}",
                    path.display()
                );
                assert_eq!(
                    *done_bytes,
                    expected["doneBytes"].as_f64().unwrap(),
                    "fixture {} line {input:?}",
                    path.display()
                );
                assert_eq!(
                    *total_bytes,
                    expected["totalBytes"].as_f64().unwrap(),
                    "fixture {} line {input:?}",
                    path.display()
                );
                assert_eq!(
                    *percent,
                    expected.get("percent").and_then(Value::as_f64),
                    "fixture {} line {input:?}",
                    path.display()
                );
            }
            (SplashEvent::Loading { model }, "loading") => {
                assert_eq!(
                    model.as_deref(),
                    expected.get("model").and_then(Value::as_str),
                    "fixture {} line {input:?}",
                    path.display()
                );
            }
            (SplashEvent::WarmingUp { step, total }, "warming_up") => {
                assert_eq!(*step, expected["step"].as_u64().unwrap());
                assert_eq!(*total, expected["total"].as_u64().unwrap());
            }
            (SplashEvent::Ready, "ready") => {}
            (SplashEvent::MissingModel, "missing_model") => {}
            other => panic!(
                "fixture {} line {input:?}: unexpected event {other:?} for {name}",
                path.display()
            ),
        }
    }

    #[test]
    fn serve_record_fixtures_match_expected_shapes() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/splash_output/serve_record/v1-shapes.json");
        let raw = std::fs::read_to_string(&path).unwrap();
        let fixture: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(fixture["fixtureVersion"], 1);
        assert!(fixture["name"].as_str().is_some());
        let expected_pid = 1234;
        for case in fixture["cases"].as_array().unwrap() {
            let input = &case["input"];
            if case.get("stalePid").and_then(Value::as_bool) == Some(true) {
                assert!(matches!(
                    parse_serve_record_value(input, expected_pid),
                    Err(ServeRecordError::StalePid {
                        record_pid: 9999,
                        expected_pid: 1234
                    })
                ));
                continue;
            }
            let record = parse_serve_record_value(input, expected_pid).unwrap();
            let expected = &case["expected"];
            assert_eq!(record.phase, expected["phase"].as_str().unwrap());
            assert_eq!(
                record.is_ready(),
                expected
                    .get("ready")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            );
            assert_eq!(
                record.is_missing_model(),
                expected
                    .get("missingModel")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            );
            let events = record.events(None);
            let expected_events = expected["events"].as_array().unwrap();
            assert_eq!(events.len(), expected_events.len(), "events for {input}");
            for (event, expected_event) in events.iter().zip(expected_events) {
                match (event, expected_event["event"].as_str().unwrap()) {
                    (SplashEvent::Loading { model }, "loading") => {
                        assert_eq!(
                            model.as_deref(),
                            expected_event.get("model").and_then(Value::as_str)
                        );
                    }
                    (SplashEvent::WarmingUp { step, total }, "warming_up") => {
                        assert_eq!(*step, expected_event["step"].as_u64().unwrap());
                        assert_eq!(*total, expected_event["total"].as_u64().unwrap());
                    }
                    (SplashEvent::Ready, "ready") => {}
                    (SplashEvent::MissingModel, "missing_model") => {}
                    other => panic!("unexpected serve record event {other:?}"),
                }
            }
        }
    }

    #[test]
    fn serve_record_ignores_invalid_and_stale_files() {
        let value = json!({"pid": 42, "phase": "ready"});
        assert_eq!(parse_serve_record_value(&value, 42).unwrap().phase, "ready");
        assert!(matches!(
            parse_serve_record_value(&value, 43),
            Err(ServeRecordError::StalePid {
                record_pid: 42,
                expected_pid: 43
            })
        ));
        assert!(matches!(
            parse_serve_record_value(&json!({"phase": "ready"}), 42),
            Err(ServeRecordError::Invalid(_))
        ));
        assert!(matches!(
            parse_serve_record_value(&json!({"pid": 42, "phase": "failed"}), 42),
            Err(ServeRecordError::Invalid(_))
        ));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("serve-1234.json"),
            json!({"pid": 7, "phase": "ready"}).to_string(),
        )
        .unwrap();
        assert!(read_serve_record_in_dirs(&[dir.path().to_path_buf()], 1234, 42).is_none());
    }

    #[test]
    fn diagnostics_warn_throttled_and_cap_samples() {
        let now = Instant::now();
        let long_line = format!("Downloading {}", "x".repeat(1000));
        let mut diag = SplashOutputDiagnostics::new("prep:Model-A", now)
            .with_throttle(Duration::from_secs(10));
        let line = classify_line(&long_line);
        assert_eq!(line, SplashLine::Unrecognized);

        let first = diag.observe(&line, &long_line, now).unwrap();
        assert_eq!(first.event, DIAGNOSTIC_EVENT);
        let sample = first.fields["sample"].as_str().unwrap();
        assert!(sample.chars().count() <= DIAGNOSTIC_SAMPLE_MAX_CHARS + 1);
        assert!(sample.ends_with('…'));

        assert!(
            diag.observe(&line, &long_line, now + Duration::from_secs(2))
                .is_none()
        );
        let second = diag
            .observe(&line, &long_line, now + Duration::from_secs(11))
            .unwrap();
        assert_eq!(second.fields["unrecognizedLines"], 3);
    }

    #[test]
    fn diagnostics_report_missing_markers_once_per_phase() {
        let now = Instant::now();
        let mut diag = SplashOutputDiagnostics::new("start:Model-A", now);
        assert!(
            diag.check_no_expected_markers(now, Duration::from_secs(5))
                .is_none()
        );
        let warning = diag
            .check_no_expected_markers(now + Duration::from_secs(6), Duration::from_secs(5))
            .unwrap();
        assert_eq!(warning.event, DIAGNOSTIC_EVENT);
        assert!(
            diag.check_no_expected_markers(now + Duration::from_secs(12), Duration::from_secs(5))
                .is_none()
        );

        diag.begin_phase("loading", now + Duration::from_secs(13));
        diag.record_structured_signal();
        assert!(
            diag.check_no_expected_markers(now + Duration::from_secs(30), Duration::from_secs(5))
                .is_none()
        );

        diag.begin_phase("download", now + Duration::from_secs(31));
        let line = SplashLine::Event(SplashEvent::DownloadProgress {
            repo: "owner/model".into(),
            done_bytes: 1.0,
            total_bytes: 2.0,
            percent: Some(50.0),
        });
        assert!(
            diag.observe(&line, "", now + Duration::from_secs(32))
                .is_none()
        );
        assert!(
            diag.check_no_expected_markers(now + Duration::from_secs(40), Duration::from_secs(5))
                .is_none()
        );
    }
}

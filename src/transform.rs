use crate::json_stream::{JsonTokenSink, JsonTokenizer};
use crate::manager::{Manager, MetricsPatch};
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;

const MAX_JSON_DEPTH: usize = 128;
pub(crate) const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;

// ---------------------------------------------------------------------------
// Textual model rewriting for SSE lines
// ---------------------------------------------------------------------------

pub fn rewrite_model_names(text: &str, from: &str, to: &str) -> String {
    let from_json = serde_json::to_string(from).unwrap_or_default();
    let from_inner = &from_json[1..from_json.len().saturating_sub(1)];
    let to_json = serde_json::to_string(to).unwrap_or_default();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' && text[i..].starts_with("\"model\"") {
            let mut j = i + "\"model\"".len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b':' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    let start_val = j + 1;
                    let mut k = start_val;
                    let mut escaped = false;
                    while k < bytes.len() {
                        let c = bytes[k];
                        if escaped {
                            escaped = false;
                        } else if c == b'\\' {
                            escaped = true;
                        } else if c == b'"' {
                            break;
                        }
                        k += 1;
                    }
                    if k < bytes.len() && &text[start_val..k] == from_inner {
                        out.push_str(&text[i..i + 7]);
                        out.push(':');
                        out.push_str(&to_json);
                        i = k + 1;
                        continue;
                    }
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ---------------------------------------------------------------------------
// Streaming top-level JSON "model" rewriter
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RwContainer {
    Object,
    Array,
}

#[derive(Debug, Clone, Copy)]
struct RwFrame {
    kind: RwContainer,
    expect_key: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RwStringRole {
    Key,
    Value,
}

#[derive(Debug)]
enum RwMode {
    Normal,
    /// Request replacement: replacement bytes already emitted, suppress the
    /// rest of the original string value.
    Suppress,
    Compare {
        from: String,
    },
    PassThrough,
}

/// Incremental rewriter for top-level `"model"` string values in a JSON
/// document. All other bytes are passed through unchanged.
///
/// Used in two modes:
/// - `replace_all`: replace every top-level `"model"` string value (request
///   rewriting to the upstream model ID).
/// - `replace_if_equals`: replace only values equal to `from` (response model
///   renaming back to the client name).
pub struct JsonModelRewriter {
    replace_all: bool,
    from: Option<String>,
    replacement: Vec<u8>,
    max_compare: usize,
    stack: Vec<RwFrame>,
    pending_model_key: bool,
    in_string: bool,
    escaped: bool,
    role: RwStringRole,
    key_buf: Vec<u8>,
    key_overflow: bool,
    mode: RwMode,
    compare_buf: Vec<u8>,
    passthrough: bool,
}

const MAX_KEY_CAPTURE: usize = 256;

impl JsonModelRewriter {
    pub fn replace_all(to: &str) -> Self {
        let replacement = serde_json::to_vec(to).unwrap_or_else(|_| b"\"\"".to_vec());
        Self {
            replace_all: true,
            from: None,
            replacement,
            max_compare: 64,
            stack: Vec::with_capacity(8),
            pending_model_key: false,
            in_string: false,
            escaped: false,
            role: RwStringRole::Value,
            key_buf: Vec::new(),
            key_overflow: false,
            mode: RwMode::Normal,
            compare_buf: Vec::new(),
            passthrough: false,
        }
    }

    pub fn replace_if_equals(from: &str, to: &str) -> Self {
        let replacement = serde_json::to_vec(to).unwrap_or_else(|_| b"\"\"".to_vec());
        let max_compare = from.len().saturating_mul(6).saturating_add(2).max(64);
        Self {
            replace_all: false,
            from: Some(from.to_string()),
            replacement,
            max_compare,
            stack: Vec::with_capacity(8),
            pending_model_key: false,
            in_string: false,
            escaped: false,
            role: RwStringRole::Value,
            key_buf: Vec::new(),
            key_overflow: false,
            mode: RwMode::Normal,
            compare_buf: Vec::new(),
            passthrough: false,
        }
    }

    pub fn feed(&mut self, chunk: &[u8], out: &mut Vec<u8>) {
        if self.passthrough {
            out.extend_from_slice(chunk);
            return;
        }
        for &b in chunk {
            if self.in_string {
                self.process_string_byte(b, out);
                continue;
            }
            self.process_byte(b, out);
            if self.passthrough {
                // The current byte has already been emitted; switch to raw
                // passthrough for the remainder of the stream.
            }
        }
    }

    pub fn finish(&mut self, out: &mut Vec<u8>) {
        if let RwMode::Compare { .. } = self.mode {
            out.extend_from_slice(&self.compare_buf);
            self.compare_buf.clear();
        }
        self.mode = RwMode::Normal;
        self.in_string = false;
    }

    fn process_byte(&mut self, b: u8, out: &mut Vec<u8>) {
        match b {
            b'"' => {
                let is_key = self
                    .stack
                    .last()
                    .is_some_and(|f| f.kind == RwContainer::Object && f.expect_key);
                self.in_string = true;
                self.escaped = false;
                if is_key {
                    self.role = RwStringRole::Key;
                    self.key_buf.clear();
                    self.key_overflow = false;
                    if self.key_buf.len() < MAX_KEY_CAPTURE {
                        self.key_buf.push(b);
                    } else {
                        self.key_overflow = true;
                    }
                    out.push(b);
                } else {
                    self.role = RwStringRole::Value;
                    let top_level_value = self.stack.len() == 1
                        && self
                            .stack
                            .last()
                            .is_some_and(|f| f.kind == RwContainer::Object);
                    let is_target = top_level_value && self.pending_model_key;
                    if top_level_value {
                        self.pending_model_key = false;
                    }
                    if is_target {
                        if self.replace_all {
                            out.extend_from_slice(&self.replacement);
                            self.mode = RwMode::Suppress;
                        } else {
                            self.compare_buf.clear();
                            self.compare_buf.push(b);
                            self.mode = RwMode::Compare {
                                from: self.from.clone().unwrap_or_default(),
                            };
                        }
                    } else {
                        self.mode = RwMode::Normal;
                        out.push(b);
                    }
                }
            }
            b'{' | b'[' => {
                if self.stack.len() == 1
                    && self
                        .stack
                        .last()
                        .is_some_and(|f| f.kind == RwContainer::Object)
                {
                    self.pending_model_key = false;
                }
                out.push(b);
                if self.stack.len() >= MAX_JSON_DEPTH {
                    self.passthrough = true;
                    return;
                }
                let kind = if b == b'{' {
                    RwContainer::Object
                } else {
                    RwContainer::Array
                };
                self.stack.push(RwFrame {
                    kind,
                    expect_key: kind == RwContainer::Object,
                });
            }
            b'}' | b']' => {
                out.push(b);
                let expected = if b == b'}' {
                    RwContainer::Object
                } else {
                    RwContainer::Array
                };
                if self.stack.last().is_some_and(|f| f.kind == expected) {
                    self.stack.pop();
                }
            }
            b',' => {
                if let Some(frame) = self.stack.last_mut()
                    && frame.kind == RwContainer::Object
                {
                    frame.expect_key = true;
                }
                out.push(b);
            }
            b':' => {
                if let Some(frame) = self.stack.last_mut()
                    && frame.kind == RwContainer::Object
                {
                    frame.expect_key = false;
                }
                out.push(b);
            }
            b' ' | b'\t' | b'\r' | b'\n' => out.push(b),
            _ => {
                if self.stack.len() == 1
                    && self
                        .stack
                        .last()
                        .is_some_and(|f| f.kind == RwContainer::Object)
                {
                    self.pending_model_key = false;
                }
                out.push(b);
            }
        }
    }

    fn process_string_byte(&mut self, b: u8, out: &mut Vec<u8>) {
        let closing = !self.escaped && b == b'"';
        let was_escaped = self.escaped;
        if self.escaped {
            self.escaped = false;
        } else if b == b'\\' {
            self.escaped = true;
        }

        match &mut self.mode {
            RwMode::Suppress => {
                self.push_string_char(b, closing, out, true, was_escaped);
            }
            RwMode::Compare { .. } => {
                if closing {
                    if self.compare_buf.len() < self.max_compare {
                        self.compare_buf.push(b);
                    } else {
                        // Too large to equal `from`; flush as-is.
                        out.extend_from_slice(&self.compare_buf);
                        self.compare_buf.clear();
                        out.push(b);
                        self.mode = RwMode::Normal;
                        self.in_string = false;
                        return;
                    }
                    let from = match &self.mode {
                        RwMode::Compare { from } => from.clone(),
                        _ => String::new(),
                    };
                    let matched = serde_json::from_slice::<String>(&self.compare_buf)
                        .map(|v| v == from)
                        .unwrap_or(false);
                    if matched {
                        out.extend_from_slice(&self.replacement);
                    } else {
                        out.extend_from_slice(&self.compare_buf);
                    }
                    self.compare_buf.clear();
                    self.mode = RwMode::Normal;
                    self.in_string = false;
                } else if self.compare_buf.len() < self.max_compare {
                    self.compare_buf.push(b);
                } else {
                    out.extend_from_slice(&self.compare_buf);
                    self.compare_buf.clear();
                    out.push(b);
                    self.mode = RwMode::PassThrough;
                }
            }
            RwMode::PassThrough => {
                out.push(b);
                if closing {
                    self.mode = RwMode::Normal;
                    self.in_string = false;
                }
            }
            RwMode::Normal => {
                if self.role == RwStringRole::Key {
                    if self.key_buf.len() < MAX_KEY_CAPTURE {
                        self.key_buf.push(b);
                    } else {
                        self.key_overflow = true;
                    }
                }
                out.push(b);
                if closing {
                    if self.role == RwStringRole::Key {
                        let depth = self.stack.len();
                        if depth == 1 {
                            let key = if self.key_overflow {
                                None
                            } else {
                                serde_json::from_slice::<String>(&self.key_buf).ok()
                            };
                            self.pending_model_key = key.as_deref() == Some("model");
                        }
                    }
                    self.in_string = false;
                }
            }
        }
    }

    fn push_string_char(
        &mut self,
        b: u8,
        closing: bool,
        out: &mut Vec<u8>,
        suppress: bool,
        _was_escaped: bool,
    ) {
        if !suppress {
            out.push(b);
        }
        if closing {
            self.mode = RwMode::Normal;
            self.in_string = false;
        }
    }
}

// ---------------------------------------------------------------------------
// Bounded SSE line rewriting
// ---------------------------------------------------------------------------

pub struct SseLineRewriter {
    from: String,
    to: String,
    pending: Vec<u8>,
    skip_line: bool,
    limit: usize,
}

impl SseLineRewriter {
    pub fn new(from: &str, to: &str) -> Self {
        Self::with_limit(from, to, MAX_SSE_LINE_BYTES)
    }

    pub fn with_limit(from: &str, to: &str, limit: usize) -> Self {
        Self {
            from: from.to_string(),
            to: to.to_string(),
            pending: Vec::new(),
            skip_line: false,
            limit: limit.max(1),
        }
    }

    pub fn feed(&mut self, chunk: &[u8], out: &mut Vec<u8>) {
        let mut rest = chunk;
        while let Some(pos) = rest.iter().position(|b| *b == b'\n') {
            let (line_part, after) = rest.split_at(pos + 1);
            if self.skip_line {
                out.extend_from_slice(line_part);
                self.skip_line = false;
            } else if self.pending.len() + line_part.len() > self.limit {
                out.extend_from_slice(&self.pending);
                self.pending.clear();
                out.extend_from_slice(line_part);
            } else {
                self.pending.extend_from_slice(line_part);
                let text = String::from_utf8_lossy(&self.pending);
                let rewritten = rewrite_model_names(&text, &self.from, &self.to);
                out.extend_from_slice(rewritten.as_bytes());
                self.pending.clear();
            }
            rest = after;
        }
        if !rest.is_empty() {
            if self.skip_line {
                out.extend_from_slice(rest);
            } else if self.pending.len() + rest.len() > self.limit {
                out.extend_from_slice(&self.pending);
                self.pending.clear();
                out.extend_from_slice(rest);
                self.skip_line = true;
            } else {
                self.pending.extend_from_slice(rest);
            }
        }
    }

    pub fn finish(&mut self, out: &mut Vec<u8>) {
        if !self.skip_line && !self.pending.is_empty() {
            let text = String::from_utf8_lossy(&self.pending);
            let rewritten = rewrite_model_names(&text, &self.from, &self.to);
            out.extend_from_slice(rewritten.as_bytes());
        }
        self.pending.clear();
        self.skip_line = false;
    }
}

// ---------------------------------------------------------------------------
// Incremental usage extraction
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum KeyCat {
    #[default]
    Other,
    Usage,
    Message,
    Response,
    PromptTokens,
    InputTokens,
    CompletionTokens,
    OutputTokens,
    CacheReadInputTokens,
    CachedTokens,
    PromptTokensDetails,
    InputTokensDetails,
}

const MAX_PATH_DEPTH: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContainerKind {
    Object,
    Array,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UsageGroup {
    Top,
    Message,
    Response,
}

#[derive(Debug, Clone, Copy, Default)]
struct FieldVal {
    present: bool,
    value: Option<f64>,
}

impl FieldVal {
    fn set(&mut self, value: Option<f64>) {
        self.present = true;
        self.value = value;
    }

    fn clear(&mut self) {
        self.present = false;
        self.value = None;
    }
}

#[derive(Debug, Clone, Default)]
struct UsageFields {
    prompt_tokens: FieldVal,
    input_tokens: FieldVal,
    completion_tokens: FieldVal,
    output_tokens: FieldVal,
    cache_read_input_tokens: FieldVal,
    cached_tokens: FieldVal,
    prompt_details_present: bool,
    input_details_present: bool,
    prompt_details_cached: FieldVal,
    input_details_cached: FieldVal,
}

impl UsageFields {
    fn clear(&mut self) {
        *self = Self::default();
    }

    fn to_patch(&self) -> Option<MetricsPatch> {
        let tokens_in = if self.prompt_tokens.present {
            self.prompt_tokens.value
        } else if self.input_tokens.present {
            self.input_tokens.value
        } else {
            None
        };
        let tokens_out = if self.completion_tokens.present {
            self.completion_tokens.value
        } else if self.output_tokens.present {
            self.output_tokens.value
        } else {
            None
        };
        let cached = if self.prompt_details_present && self.prompt_details_cached.present {
            self.prompt_details_cached.value
        } else if self.input_details_present && self.input_details_cached.present {
            self.input_details_cached.value
        } else if self.cache_read_input_tokens.present {
            self.cache_read_input_tokens.value
        } else if self.cached_tokens.present {
            self.cached_tokens.value
        } else {
            None
        };
        if tokens_in.is_none() && tokens_out.is_none() && cached.is_none() {
            return None;
        }
        Some(MetricsPatch {
            tokens_in,
            tokens_out,
            cached_tokens: cached,
            ..Default::default()
        })
    }
}

#[derive(Debug, Default)]
struct UsageSink {
    containers: Vec<ContainerKind>,
    keys: [KeyCat; MAX_PATH_DEPTH + 1],
    top_object: Option<bool>,
    message_object: Option<bool>,
    response_object: Option<bool>,
    top: UsageFields,
    message: UsageFields,
    response: UsageFields,
}

fn classify_key(key: &str) -> KeyCat {
    match key {
        "usage" => KeyCat::Usage,
        "message" => KeyCat::Message,
        "response" => KeyCat::Response,
        "prompt_tokens" => KeyCat::PromptTokens,
        "input_tokens" => KeyCat::InputTokens,
        "completion_tokens" => KeyCat::CompletionTokens,
        "output_tokens" => KeyCat::OutputTokens,
        "cache_read_input_tokens" => KeyCat::CacheReadInputTokens,
        "cached_tokens" => KeyCat::CachedTokens,
        "prompt_tokens_details" => KeyCat::PromptTokensDetails,
        "input_tokens_details" => KeyCat::InputTokensDetails,
        _ => KeyCat::Other,
    }
}

fn parse_number(raw: &str, overflow: bool) -> Option<f64> {
    if overflow {
        return None;
    }
    raw.parse::<f64>().ok().filter(|v| v.is_finite())
}

impl UsageSink {
    fn key_at(&self, depth: usize) -> KeyCat {
        if depth < self.keys.len() {
            self.keys[depth]
        } else {
            KeyCat::Other
        }
    }

    fn all_objects(&self, depth: usize) -> bool {
        self.containers.len() == depth
            && depth > 0
            && self.containers.iter().all(|c| *c == ContainerKind::Object)
    }

    /// Returns (group, base depth of usage object) if the current container is
    /// exactly a usage object (top-level, message.usage or response.usage).
    fn current_usage_group(&self) -> Option<(UsageGroup, usize)> {
        let n = self.containers.len();
        if n == 2 && self.all_objects(2) && self.key_at(1) == KeyCat::Usage {
            return Some((UsageGroup::Top, n));
        }
        if n == 3 && self.all_objects(3) && self.key_at(2) == KeyCat::Usage {
            if self.key_at(1) == KeyCat::Message {
                return Some((UsageGroup::Message, n));
            }
            if self.key_at(1) == KeyCat::Response {
                return Some((UsageGroup::Response, n));
            }
        }
        None
    }

    /// Recognizes a direct field value inside a usage object. The parent
    /// container stack currently ends with that usage object.
    fn direct_usage_field(&self) -> Option<(UsageGroup, KeyCat, usize)> {
        let (group, base) = self.current_usage_group()?;
        Some((group, self.key_at(base), base))
    }

    /// Recognizes a value inside `<usage>.prompt_tokens_details` or
    /// `<usage>.input_tokens_details`.
    fn details_usage_group(&self) -> Option<(UsageGroup, KeyCat, KeyCat, usize)> {
        let n = self.containers.len();
        if n == 3 && self.all_objects(3) && self.key_at(1) == KeyCat::Usage {
            let details = self.key_at(2);
            if matches!(
                details,
                KeyCat::PromptTokensDetails | KeyCat::InputTokensDetails
            ) {
                return Some((UsageGroup::Top, details, self.key_at(3), n));
            }
        }
        if n == 4 && self.all_objects(4) && self.key_at(2) == KeyCat::Usage {
            let group = match self.key_at(1) {
                KeyCat::Message => UsageGroup::Message,
                KeyCat::Response => UsageGroup::Response,
                _ => return None,
            };
            let details = self.key_at(3);
            if matches!(
                details,
                KeyCat::PromptTokensDetails | KeyCat::InputTokensDetails
            ) {
                return Some((group, details, self.key_at(4), n));
            }
        }
        None
    }

    fn fields_mut(&mut self, group: UsageGroup) -> &mut UsageFields {
        match group {
            UsageGroup::Top => &mut self.top,
            UsageGroup::Message => &mut self.message,
            UsageGroup::Response => &mut self.response,
        }
    }

    fn set_usage_root_object(&mut self, group: UsageGroup, is_object: bool) {
        let slot = match group {
            UsageGroup::Top => {
                self.top.clear();
                &mut self.top_object
            }
            UsageGroup::Message => {
                self.message.clear();
                &mut self.message_object
            }
            UsageGroup::Response => {
                self.response.clear();
                &mut self.response_object
            }
        };
        *slot = Some(is_object);
    }

    fn set_scalar_field(&mut self, field: KeyCat, value: Option<f64>) {
        let Some((group, key, _)) = self.direct_usage_field() else {
            return;
        };
        let fields = self.fields_mut(group);
        match key {
            KeyCat::PromptTokens => fields.prompt_tokens.set(value),
            KeyCat::InputTokens => fields.input_tokens.set(value),
            KeyCat::CompletionTokens => fields.completion_tokens.set(value),
            KeyCat::OutputTokens => fields.output_tokens.set(value),
            KeyCat::CacheReadInputTokens => fields.cache_read_input_tokens.set(value),
            KeyCat::CachedTokens => fields.cached_tokens.set(value),
            KeyCat::PromptTokensDetails => {
                fields.prompt_details_present = false;
                fields.prompt_details_cached.clear();
            }
            KeyCat::InputTokensDetails => {
                fields.input_details_present = false;
                fields.input_details_cached.clear();
            }
            KeyCat::Usage | KeyCat::Message | KeyCat::Response | KeyCat::Other => {}
        }
        let _ = field;
    }

    fn set_scalar_details_field(&mut self, value: Option<f64>) {
        let Some((group, details, key, _)) = self.details_usage_group() else {
            return;
        };
        if key != KeyCat::CachedTokens {
            return;
        }
        let fields = self.fields_mut(group);
        match details {
            KeyCat::PromptTokensDetails => fields.prompt_details_cached.set(value),
            KeyCat::InputTokensDetails => fields.input_details_cached.set(value),
            _ => {}
        }
    }

    fn on_container_value(&mut self, is_object: bool) {
        if let Some((group, key, _)) = self.direct_usage_field() {
            let fields = self.fields_mut(group);
            match key {
                KeyCat::PromptTokens => fields.prompt_tokens.set(None),
                KeyCat::InputTokens => fields.input_tokens.set(None),
                KeyCat::CompletionTokens => fields.completion_tokens.set(None),
                KeyCat::OutputTokens => fields.output_tokens.set(None),
                KeyCat::CacheReadInputTokens => fields.cache_read_input_tokens.set(None),
                KeyCat::CachedTokens => fields.cached_tokens.set(None),
                KeyCat::PromptTokensDetails => {
                    fields.prompt_details_present = is_object;
                    fields.prompt_details_cached.clear();
                }
                KeyCat::InputTokensDetails => {
                    fields.input_details_present = is_object;
                    fields.input_details_cached.clear();
                }
                _ => {}
            }
            return;
        }
        // A non-object value for one of the three usage roots cancels that
        // candidate.
        let n = self.containers.len();
        if is_object {
            return;
        }
        if n == 1 && self.all_objects(1) && self.key_at(1) == KeyCat::Usage {
            self.set_usage_root_object(UsageGroup::Top, false);
        } else if n == 2 && self.all_objects(2) && self.key_at(2) == KeyCat::Usage {
            match self.key_at(1) {
                KeyCat::Message => self.set_usage_root_object(UsageGroup::Message, false),
                KeyCat::Response => self.set_usage_root_object(UsageGroup::Response, false),
                _ => {}
            }
        }
    }

    fn finish_patch(&self) -> Option<MetricsPatch> {
        let group = if self.top_object == Some(true) {
            UsageGroup::Top
        } else if self.message_object == Some(true) {
            UsageGroup::Message
        } else if self.response_object == Some(true) {
            UsageGroup::Response
        } else {
            return None;
        };
        match group {
            UsageGroup::Top => self.top.to_patch(),
            UsageGroup::Message => self.message.to_patch(),
            UsageGroup::Response => self.response.to_patch(),
        }
    }
}

impl JsonTokenSink for UsageSink {
    fn on_object_start(&mut self, depth: usize) {
        let n = self.containers.len();
        if n == depth && self.containers.last() == Some(&ContainerKind::Object) {
            if depth == 1 && self.key_at(1) == KeyCat::Usage {
                self.set_usage_root_object(UsageGroup::Top, true);
            } else if depth == 2 && self.all_objects(2) && self.key_at(2) == KeyCat::Usage {
                match self.key_at(1) {
                    KeyCat::Message => self.set_usage_root_object(UsageGroup::Message, true),
                    KeyCat::Response => self.set_usage_root_object(UsageGroup::Response, true),
                    _ => {}
                }
            }
        }
        self.on_container_value(true);
        if self.containers.len() < MAX_JSON_DEPTH {
            self.containers.push(ContainerKind::Object);
        }
    }

    fn on_object_end(&mut self) {
        self.pop_container();
    }

    fn on_array_start(&mut self, _depth: usize) {
        self.on_container_value(false);
        if self.containers.len() < MAX_JSON_DEPTH {
            self.containers.push(ContainerKind::Array);
        }
    }

    fn on_array_end(&mut self) {
        self.pop_container();
    }

    fn on_key(&mut self, depth: usize, key: &str, overflow: bool) {
        if depth < self.keys.len() {
            self.keys[depth] = if overflow {
                KeyCat::Other
            } else {
                classify_key(key)
            };
        }
    }

    fn on_string(&mut self, _depth: usize, _value: &str, _overflow: bool, _raw_len: u64) {
        self.set_scalar_field(KeyCat::Other, None);
        self.set_scalar_details_field(None);
    }

    fn on_number(&mut self, _depth: usize, raw: &str, overflow: bool) {
        let v = parse_number(raw, overflow);
        self.set_scalar_field(KeyCat::Other, v);
        self.set_scalar_details_field(v);
    }

    fn on_bool(&mut self, _depth: usize, _value: bool) {
        self.set_scalar_field(KeyCat::Other, None);
        self.set_scalar_details_field(None);
    }

    fn on_null(&mut self, _depth: usize) {
        self.set_scalar_field(KeyCat::Other, None);
        self.set_scalar_details_field(None);
    }
}

impl UsageSink {
    fn pop_container(&mut self) {
        if let Some(kind) = self.containers.pop() {
            let depth = self.containers.len() + 1;
            if depth < self.keys.len() {
                self.keys[depth] = KeyCat::Other;
            }
            let _ = kind;
        }
    }
}

// ---------------------------------------------------------------------------
// Response observer
// ---------------------------------------------------------------------------

pub struct ResponseObserver {
    manager: Arc<Manager>,
    request_id: u64,
    started: Instant,
    is_sse: bool,
    sse_pending: Vec<u8>,
    sse_skip_line: bool,
    usage: Option<JsonTokenizer<UsageSink>>,
    first_token_at: Option<Instant>,
    last_token_at: Option<Instant>,
    patch: MetricsPatch,
    limit: usize,
}

impl ResponseObserver {
    pub fn new(manager: Arc<Manager>, request_id: u64, started: Instant, is_sse: bool) -> Self {
        Self::with_limit(manager, request_id, started, is_sse, MAX_SSE_LINE_BYTES)
    }

    pub fn with_limit(
        manager: Arc<Manager>,
        request_id: u64,
        started: Instant,
        is_sse: bool,
        limit: usize,
    ) -> Self {
        Self {
            manager,
            request_id,
            started,
            is_sse,
            sse_pending: Vec::new(),
            sse_skip_line: false,
            usage: if is_sse {
                None
            } else {
                Some(JsonTokenizer::new(UsageSink::default()))
            },
            first_token_at: None,
            last_token_at: None,
            patch: MetricsPatch::default(),
            limit: limit.max(1),
        }
    }

    pub fn on_chunk(&mut self, chunk: &[u8]) {
        if self.is_sse {
            self.feed_sse(chunk);
        } else if let Some(tok) = self.usage.as_mut() {
            tok.feed(chunk);
        }
    }

    fn feed_sse(&mut self, mut chunk: &[u8]) {
        while let Some(pos) = chunk.iter().position(|b| *b == b'\n') {
            let (line_part, after) = chunk.split_at(pos + 1);
            if self.sse_skip_line {
                self.sse_skip_line = false;
            } else if self.sse_pending.len() + line_part.len() <= self.limit {
                self.sse_pending.extend_from_slice(line_part);
                let line = String::from_utf8_lossy(&self.sse_pending).into_owned();
                let line = line.trim_end_matches(['\r', '\n']);
                self.process_sse_line(line);
            }
            self.sse_pending.clear();
            chunk = after;
        }
        if !chunk.is_empty() && !self.sse_skip_line {
            if self.sse_pending.len() + chunk.len() <= self.limit {
                self.sse_pending.extend_from_slice(chunk);
            } else {
                self.sse_pending.clear();
                self.sse_skip_line = true;
            }
        }
    }

    fn process_sse_line(&mut self, line: &str) {
        let Some(rest) = line.strip_prefix("data:") else {
            return;
        };
        let data = rest.trim();
        if data.is_empty() || data == "[DONE]" {
            return;
        }
        if let Ok(obj) = serde_json::from_str::<Value>(data) {
            self.handle_object(&obj);
        }
    }

    fn handle_object(&mut self, obj: &Value) {
        if let Some(patch) = extract_usage_patch(obj) {
            merge_patch(&mut self.patch, patch);
        }
        if is_content_delta(obj) {
            let now = Instant::now();
            if self.first_token_at.is_none() {
                self.first_token_at = Some(now);
                // Live-TTFT sofort melden, damit die Statusseite den
                // Prefill als abgeschlossen (decoding) zeigt, statt auf das
                // Stream-Ende zu warten. `finish()` berechnet denselben Wert
                // erneut; der Patch ist idempotent. Nur in einer Tokio-
                // Runtime spawnen (reine Parser-Tests laufen ohne).
                if tokio::runtime::Handle::try_current().is_ok() {
                    let manager = self.manager.clone();
                    let request_id = self.request_id;
                    let ttft_ms = now.duration_since(self.started).as_millis() as f64;
                    tokio::spawn(async move {
                        manager
                            .update_metrics(
                                request_id,
                                MetricsPatch {
                                    ttft_ms: Some(ttft_ms),
                                    ..Default::default()
                                },
                            )
                            .await;
                    });
                }
            }
            self.last_token_at = Some(now);
        }
    }

    pub fn finish(mut self) -> MetricsPatch {
        if self.is_sse {
            if !self.sse_skip_line && !self.sse_pending.is_empty() {
                let line = String::from_utf8_lossy(&self.sse_pending).into_owned();
                self.process_sse_line(&line);
            }
            if let Some(first) = self.first_token_at {
                self.patch.ttft_ms = Some(first.duration_since(self.started).as_millis() as f64);
                if let Some(last) = self.last_token_at {
                    self.patch.decode_ms = Some(last.duration_since(first).as_millis() as f64);
                }
            }
        } else if let Some(tok) = self.usage.as_mut()
            && tok.finish()
            && let Some(patch) = tok.sink().finish_patch()
        {
            merge_patch(&mut self.patch, patch);
        }
        let _ = &self.manager;
        let _ = self.request_id;
        std::mem::take(&mut self.patch)
    }
}

pub fn merge_patch(dst: &mut MetricsPatch, src: MetricsPatch) {
    if src.tokens_in.is_some() {
        dst.tokens_in = src.tokens_in;
    }
    if src.tokens_out.is_some() {
        dst.tokens_out = src.tokens_out;
    }
    if src.cached_tokens.is_some() {
        dst.cached_tokens = src.cached_tokens;
    }
    if src.ttft_ms.is_some() {
        dst.ttft_ms = src.ttft_ms;
    }
    if src.prefill_ms.is_some() {
        dst.prefill_ms = src.prefill_ms;
    }
    if src.decode_ms.is_some() {
        dst.decode_ms = src.decode_ms;
    }
    if src.decode_tok_per_sec.is_some() {
        dst.decode_tok_per_sec = src.decode_tok_per_sec;
    }
}

fn finite(v: Option<&Value>) -> Option<f64> {
    v.and_then(|x| x.as_f64()).filter(|f| f.is_finite())
}

pub fn extract_usage_patch(obj: &Value) -> Option<MetricsPatch> {
    if !obj.is_object() {
        return None;
    }
    let u = obj
        .get("usage")
        .filter(|v| v.is_object())
        .or_else(|| {
            obj.get("message")
                .and_then(|m| m.get("usage"))
                .filter(|v| v.is_object())
        })
        .or_else(|| {
            obj.get("response")
                .and_then(|m| m.get("usage"))
                .filter(|v| v.is_object())
        });
    let u = u?;
    let tokens_in = finite(u.get("prompt_tokens").or_else(|| u.get("input_tokens")));
    let tokens_out = finite(
        u.get("completion_tokens")
            .or_else(|| u.get("output_tokens")),
    );
    let cached = finite(
        u.pointer("/prompt_tokens_details/cached_tokens")
            .or_else(|| u.pointer("/input_tokens_details/cached_tokens"))
            .or_else(|| u.get("cache_read_input_tokens"))
            .or_else(|| u.get("cached_tokens")),
    );
    if tokens_in.is_none() && tokens_out.is_none() && cached.is_none() {
        return None;
    }
    Some(MetricsPatch {
        tokens_in,
        tokens_out,
        cached_tokens: cached,
        ..Default::default()
    })
}

fn is_content_delta(obj: &Value) -> bool {
    if let Some(choice) = obj
        .get("choices")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
    {
        if let Some(delta) = choice.get("delta") {
            if delta
                .get("content")
                .and_then(|v| v.as_str())
                .map(|s| !s.is_empty())
                .unwrap_or(false)
            {
                return true;
            }
            if delta
                .get("reasoning_content")
                .and_then(|v| v.as_str())
                .map(|s| !s.is_empty())
                .unwrap_or(false)
            {
                return true;
            }
            if delta
                .get("reasoning")
                .and_then(|v| v.as_str())
                .map(|s| !s.is_empty())
                .unwrap_or(false)
            {
                return true;
            }
            if delta
                .get("tool_calls")
                .and_then(|v| v.as_array())
                .map(|a| !a.is_empty())
                .unwrap_or(false)
            {
                return true;
            }
            if delta
                .get("function_call")
                .map(|v| v.is_object())
                .unwrap_or(false)
            {
                return true;
            }
        }
        if choice
            .get("text")
            .and_then(|v| v.as_str())
            .map(|s| !s.is_empty())
            .unwrap_or(false)
        {
            return true;
        }
    }
    if obj
        .get("type")
        .and_then(|v| v.as_str())
        .map(|t| t.ends_with(".delta"))
        .unwrap_or(false)
    {
        if obj
            .get("delta")
            .and_then(|d| d.as_str())
            .map(|s| !s.is_empty())
            .unwrap_or(false)
        {
            return true;
        }
        if obj.get("delta").map(|d| d.is_object()).unwrap_or(false) {
            return true;
        }
    }
    false
}

/// Convenience wrapper used by tests and the non-SSE observer path.
#[allow(dead_code)]
fn usage_patch_from_json_bytes(bytes: &[u8]) -> Option<MetricsPatch> {
    let obj: Value = serde_json::from_slice(bytes).ok()?;
    extract_usage_patch(&obj)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewrite_chunked(rewriter: &mut JsonModelRewriter, input: &str, chunk_size: usize) -> String {
        let mut out = Vec::new();
        for chunk in input.as_bytes().chunks(chunk_size.max(1)) {
            rewriter.feed(chunk, &mut out);
        }
        rewriter.finish(&mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn textual_rewrites_model_names_in_json_and_sse_lines() {
        let input = r#"{"id":"x","model":"owner/Model","choices":[]}"#;
        let out = rewrite_model_names(input, "owner/Model", "A Alias");
        assert!(out.contains(r#""model":"A Alias""#));
        assert!(out.contains(r#""id":"x""#));

        let input = r#"data: {"model": "owner/Model", "choices": []}"#;
        let out = rewrite_model_names(input, "owner/Model", "b");
        assert!(out.contains(r#""model":"b""#));

        let input = r#"{"model":"other"}"#;
        assert_eq!(rewrite_model_names(input, "owner/Model", "b"), input);
    }

    #[test]
    fn json_rewriter_replaces_top_level_model_only_at_every_boundary() {
        let input = r#" { "meta": {"model": "owner/Model-A"}, "pad": "a\"b", "model" : "owner/Model-A", "n": 1 } "#;
        let expected = format!(
            r#" {{ "meta": {{"model": "owner/Model-A"}}, "pad": "a\"b", "model" : {}, "n": 1 }} "#,
            serde_json::to_string("x").unwrap()
        );
        // Request mode replaces every top-level model value.
        for split in 0..=input.len() {
            if !input.is_char_boundary(split) {
                continue;
            }
            let mut rewriter = JsonModelRewriter::replace_all("x");
            let mut out = Vec::new();
            rewriter.feed(&input.as_bytes()[..split], &mut out);
            rewriter.feed(&input.as_bytes()[split..], &mut out);
            rewriter.finish(&mut out);
            let out = String::from_utf8(out).unwrap();
            assert_eq!(out, expected, "split {split}");
            let parsed: Value = serde_json::from_str(&out).unwrap();
            assert_eq!(parsed["model"], "x");
            assert_eq!(parsed["meta"]["model"], "owner/Model-A");
        }
        for chunk_size in 1..=input.len() {
            let mut rewriter = JsonModelRewriter::replace_all("x");
            assert_eq!(
                rewrite_chunked(&mut rewriter, input, chunk_size),
                expected,
                "chunk size {chunk_size}"
            );
        }
    }

    #[test]
    fn json_rewriter_handles_escaped_keys_and_response_matching() {
        let input = r#"{"mod\u0065l": "owner\/Model", "other": "keep"}"#;
        // Request mode decodes the key and replaces the escaped value.
        let out = rewrite_chunked(&mut JsonModelRewriter::replace_all("owner/Model"), input, 1);
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["model"], "owner/Model");

        // Response mode replaces only an exact decoded match.
        let mut rw = JsonModelRewriter::replace_if_equals("owner/Model", "A Alias");
        let out = rewrite_chunked(
            &mut rw,
            r#"{"model":"owner\/Model","x":{"model":"owner\/Model"}}"#,
            3,
        );
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["model"], "A Alias");
        assert_eq!(parsed["x"]["model"], "owner/Model");

        let mut rw = JsonModelRewriter::replace_if_equals("owner/Model", "A Alias");
        let unchanged = r#"{"model":"other","y":1}"#;
        assert_eq!(rewrite_chunked(&mut rw, unchanged, 2), unchanged);

        // Long non-matching values fall back to passthrough without buffering.
        let huge = "z".repeat(500);
        let input = format!(r#"{{"model":"{huge}","k":1}}"#);
        let mut rw = JsonModelRewriter::replace_if_equals("owner/Model", "A Alias");
        assert_eq!(rewrite_chunked(&mut rw, &input, 17), input);
    }

    #[test]
    fn json_rewriter_passthrough_on_deep_nesting() {
        let depth = MAX_JSON_DEPTH + 5;
        let input = format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
        let mut rw = JsonModelRewriter::replace_all("x");
        assert_eq!(rewrite_chunked(&mut rw, &input, 7), input);
    }

    #[test]
    fn sse_line_rewriter_handles_chunks_and_bounds_lines() {
        let input = b"data: {\"model\":\"owner/M\",\"x\":1}\n\ndata: {\"model\":\"owner/M\"}\n";
        for chunk_size in 1..=input.len() {
            let mut rw = SseLineRewriter::new("owner/M", "Alias");
            let mut out = Vec::new();
            for chunk in input.chunks(chunk_size) {
                rw.feed(chunk, &mut out);
            }
            rw.finish(&mut out);
            let text = String::from_utf8(out).unwrap();
            assert!(!text.contains("owner/M"), "chunk size {chunk_size}: {text}");
            assert_eq!(text.matches("\"model\":\"Alias\"").count(), 2);
        }

        // Lines over the cap are passed through unchanged and memory stays
        // bounded by the limit.
        let big = "x".repeat(100);
        let input = format!("data: {{\"model\":\"owner/M\",\"pad\":\"{big}\"}}\n");
        let mut rw = SseLineRewriter::with_limit("owner/M", "Alias", 32);
        let mut out = Vec::new();
        for chunk in input.as_bytes().chunks(7) {
            rw.feed(chunk, &mut out);
            assert!(rw.pending.len() <= 32);
        }
        rw.finish(&mut out);
        assert_eq!(String::from_utf8(out).unwrap(), input);
        assert!(rw.pending.is_empty());
    }

    fn observer_patch_from_chunked(
        bytes: &[u8],
        chunk_size: usize,
    ) -> (MetricsPatch, Option<Value>) {
        // Use a dummy manager via a raw UsageSink tokenizer so we don't need
        // an async runtime for pure usage unit tests.
        let mut tok = JsonTokenizer::new(UsageSink::default());
        for chunk in bytes.chunks(chunk_size.max(1)) {
            tok.feed(chunk);
        }
        let valid = tok.finish();
        let patch = if valid {
            tok.sink().finish_patch().unwrap_or_default()
        } else {
            MetricsPatch::default()
        };
        (patch, serde_json::from_slice::<Value>(bytes).ok())
    }

    fn assert_patch_eq(a: &MetricsPatch, b: &MetricsPatch) {
        assert_eq!(a.tokens_in, b.tokens_in);
        assert_eq!(a.tokens_out, b.tokens_out);
        assert_eq!(a.cached_tokens, b.cached_tokens);
    }

    #[test]
    fn incremental_usage_matches_reference_for_shapes() {
        let docs = [
            r#"{"usage":{"prompt_tokens":10,"completion_tokens":4,"prompt_tokens_details":{"cached_tokens":3}}}"#,
            r#"{"usage":{"input_tokens":11,"output_tokens":5,"input_tokens_details":{"cached_tokens":2}}}"#,
            r#"{"usage":{"prompt_tokens":1,"completion_tokens":2,"cache_read_input_tokens":7}}"#,
            r#"{"usage":{"prompt_tokens":1,"completion_tokens":2,"cached_tokens":9}}"#,
            r#"{"message":{"usage":{"prompt_tokens":20,"completion_tokens":6}}}"#,
            r#"{"response":{"usage":{"input_tokens":21,"output_tokens":7,"cached_tokens":4}}}"#,
            r#"{"usage":"not-object","message":{"usage":{"prompt_tokens":5,"completion_tokens":1}}}"#,
            r#"{"response":{"usage":{"prompt_tokens":5,"completion_tokens":1}},"usage":{"prompt_tokens":50,"completion_tokens":2}}"#,
            r#"{"usage":{"prompt_tokens":5.5,"completion_tokens":1e1},"message":{"usage":{"prompt_tokens":9}}}"#,
            r#"{"usage":{"prompt_tokens":"x","input_tokens":3},"completion_tokens":2}"#,
            r#"{"usage":{"prompt_tokens":1e400,"completion_tokens":2}}"#,
            r#"{"model":"x","choices":[{"delta":{"content":"hi"}}],"usage":{"prompt_tokens":100,"completion_tokens":5,"prompt_tokens_details":{"cached_tokens":0}}}"#,
            r#"{"data":"` + &"p".repeat(5000) + r#"","usage":{"prompt_tokens":1,"completion_tokens":2}}"#,
            r#"{"usage":{"prompt_tokens":1,"completion_tokens":2}"#,
            r#"not json"#,
            r#"{"usage":{"prompt_tokens":{"nested":1},"input_tokens":4,"completion_tokens":2}}"#,
            r#"{"message":{"usage":{"prompt_tokens":1}},"usage":{"completion_tokens":2}}"#,
        ];
        for doc in docs {
            let reference = serde_json::from_str::<Value>(doc)
                .ok()
                .and_then(|v| extract_usage_patch(&v))
                .unwrap_or_default();
            for chunk_size in [1, 3, 17, 4096] {
                let (incremental, _) = observer_patch_from_chunked(doc.as_bytes(), chunk_size);
                assert_patch_eq(&incremental, &reference);
                assert_eq!(
                    incremental.tokens_in, reference.tokens_in,
                    "doc={doc} chunk={chunk_size}"
                );
                assert_eq!(incremental.tokens_out, reference.tokens_out, "doc={doc}");
                assert_eq!(
                    incremental.cached_tokens, reference.cached_tokens,
                    "doc={doc}"
                );
            }
        }
    }

    #[test]
    fn usage_sink_handles_missing_and_invalid() {
        let (patch, _) = observer_patch_from_chunked(br#"{"usage":{}}"#, 2);
        assert!(patch.is_empty());
        let (patch, _) = observer_patch_from_chunked(br#"{"model":"x"}"#, 2);
        assert!(patch.is_empty());
        let (patch, _) = observer_patch_from_chunked(br#"{"usage":{"prompt_tokens":1}}"#, 1);
        assert_eq!(patch.tokens_in, Some(1.0));
        assert_eq!(patch.tokens_out, None);
    }
}

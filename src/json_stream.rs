//! Incremental, bounded JSON tokenizer used for request inspection and
//! response usage observation.
//!
//! The tokenizer validates JSON syntax incrementally and emits decoded tokens
//! to a sink. It never stores complete strings, numbers or the whole document:
//! captured keys/strings are capped (4 KiB), numbers are capped (64 bytes) and
//! nesting depth is capped (128, matching serde_json's default recursion
//! limit). Invalid JSON marks the tokenizer invalid and stops emitting tokens.

const MAX_DEPTH: usize = 128;
const MAX_STRING_CAPTURE: usize = 4096;
const MAX_NUMBER_CAPTURE: usize = 64;

/// Receives tokens while a document is parsed.
///
/// For scalar values and container starts, `depth` is the depth of the parent
/// container (0 for a root value). For `on_key`, `depth` is the depth of the
/// object containing the key (1 for the root object).
pub trait JsonTokenSink {
    fn on_object_start(&mut self, _depth: usize) {}
    fn on_object_end(&mut self) {}
    fn on_array_start(&mut self, _depth: usize) {}
    fn on_array_end(&mut self) {}
    fn on_key(&mut self, _depth: usize, _key: &str, _overflow: bool) {}
    fn on_string(&mut self, _depth: usize, _value: &str, _overflow: bool, _raw_len: u64) {}
    fn on_number(&mut self, _depth: usize, _raw: &str, _overflow: bool) {}
    fn on_bool(&mut self, _depth: usize, _value: bool) {}
    fn on_null(&mut self, _depth: usize) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Container {
    Object,
    Array,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Root,
    Value,
    ArrayValueOrEnd,
    ArrayValue,
    ObjectKeyOrEnd,
    ObjectKey,
    ObjectColon,
    ObjectCommaOrEnd,
    ArrayCommaOrEnd,
    String,
    Number,
    Literal,
    Done,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StringRole {
    Key,
    Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StringPhase {
    Normal,
    Escape,
    Unicode,
    ExpectLowSlash,
    ExpectLowU,
    LowUnicode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiteralKind {
    True,
    False,
    Null,
}

impl LiteralKind {
    fn bytes(self) -> &'static [u8] {
        match self {
            LiteralKind::True => b"true",
            LiteralKind::False => b"false",
            LiteralKind::Null => b"null",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NumberPhase {
    Minus,
    Zero,
    Int,
    Dot,
    Frac,
    Exp,
    ExpSign,
    ExpDigits,
}

pub struct JsonTokenizer<S: JsonTokenSink> {
    sink: S,
    state: State,
    stack: Vec<Container>,
    str_role: StringRole,
    str_phase: StringPhase,
    str_buf: Vec<u8>,
    str_overflow: bool,
    str_raw_len: u64,
    unicode_val: u16,
    unicode_rem: u8,
    high_surrogate: u16,
    lit_kind: LiteralKind,
    lit_index: usize,
    num_phase: NumberPhase,
    num_buf: Vec<u8>,
    num_overflow: bool,
    valid: bool,
}

impl<S: JsonTokenSink> JsonTokenizer<S> {
    pub fn new(sink: S) -> Self {
        Self {
            sink,
            state: State::Root,
            stack: Vec::with_capacity(8),
            str_role: StringRole::Value,
            str_phase: StringPhase::Normal,
            str_buf: Vec::new(),
            str_overflow: false,
            str_raw_len: 0,
            unicode_val: 0,
            unicode_rem: 0,
            high_surrogate: 0,
            lit_kind: LiteralKind::Null,
            lit_index: 0,
            num_phase: NumberPhase::Zero,
            num_buf: Vec::new(),
            num_overflow: false,
            valid: true,
        }
    }

    pub fn sink(&self) -> &S {
        &self.sink
    }

    pub fn into_sink(self) -> S {
        self.sink
    }

    pub fn feed(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() && self.valid {
            let b = bytes[0];
            let consumed = self.step(b);
            if consumed {
                bytes = &bytes[1..];
            }
        }
    }

    /// Finalizes the document. Returns true only for a complete valid JSON
    /// value with no trailing non-whitespace data.
    pub fn finish(&mut self) -> bool {
        if !self.valid {
            return false;
        }
        if self.state == State::Number && !self.finish_number() {
            return false;
        }
        self.valid && self.state == State::Done && self.stack.is_empty()
    }

    fn invalid(&mut self) {
        self.valid = false;
        self.state = State::Invalid;
    }

    fn fail(&mut self, consumed: bool) -> bool {
        self.invalid();
        consumed
    }

    fn finish_value(&mut self) {
        self.state = match self.stack.last() {
            Some(Container::Object) => State::ObjectCommaOrEnd,
            Some(Container::Array) => State::ArrayCommaOrEnd,
            None => State::Done,
        };
    }

    fn close_container(&mut self, expected: Container) -> bool {
        match self.stack.pop() {
            Some(kind) if kind == expected => {
                if expected == Container::Object {
                    self.sink.on_object_end();
                } else {
                    self.sink.on_array_end();
                }
                self.finish_value();
                true
            }
            _ => self.fail(true),
        }
    }

    fn begin_value(&mut self, b: u8) -> bool {
        match b {
            b'{' => {
                if self.stack.len() >= MAX_DEPTH {
                    return self.fail(true);
                }
                self.sink.on_object_start(self.stack.len());
                self.stack.push(Container::Object);
                self.state = State::ObjectKeyOrEnd;
                true
            }
            b'[' => {
                if self.stack.len() >= MAX_DEPTH {
                    return self.fail(true);
                }
                self.sink.on_array_start(self.stack.len());
                self.stack.push(Container::Array);
                self.state = State::ArrayValueOrEnd;
                true
            }
            b'"' => {
                self.start_string(StringRole::Value);
                true
            }
            b't' => self.start_literal(LiteralKind::True),
            b'f' => self.start_literal(LiteralKind::False),
            b'n' => self.start_literal(LiteralKind::Null),
            b'-' | b'0'..=b'9' => {
                self.start_number(b);
                true
            }
            _ => self.fail(true),
        }
    }

    fn start_string(&mut self, role: StringRole) {
        self.state = State::String;
        self.str_role = role;
        self.str_phase = StringPhase::Normal;
        self.str_buf.clear();
        self.str_overflow = false;
        self.str_raw_len = 1; // opening quote
        self.unicode_val = 0;
        self.unicode_rem = 0;
        self.high_surrogate = 0;
    }

    fn push_str_byte(&mut self, b: u8) {
        if self.str_buf.len() < MAX_STRING_CAPTURE {
            self.str_buf.push(b);
        } else {
            self.str_overflow = true;
        }
    }

    fn push_char(&mut self, c: char) {
        let mut buf = [0u8; 4];
        for b in c.encode_utf8(&mut buf).as_bytes() {
            self.push_str_byte(*b);
        }
    }

    fn finish_string(&mut self) -> bool {
        if self.str_phase != StringPhase::Normal {
            return self.fail(true);
        }
        let raw_len = self.str_raw_len;
        let value = if self.str_overflow {
            ""
        } else {
            match std::str::from_utf8(&self.str_buf) {
                Ok(s) => s,
                Err(_) => return self.fail(true),
            }
        };
        if self.str_role == StringRole::Key {
            let depth = self.stack.len();
            self.sink.on_key(depth, value, self.str_overflow);
            self.state = State::ObjectColon;
        } else {
            let depth = self.stack.len();
            self.sink
                .on_string(depth, value, self.str_overflow, raw_len);
            self.finish_value();
        }
        true
    }

    fn process_string_byte(&mut self, b: u8) -> bool {
        self.str_raw_len += 1;
        match self.str_phase {
            StringPhase::Normal => match b {
                b'"' => self.finish_string(),
                b'\\' => {
                    self.str_phase = StringPhase::Escape;
                    true
                }
                0x00..=0x1f => self.fail(true),
                _ => {
                    self.push_str_byte(b);
                    true
                }
            },
            StringPhase::Escape => {
                let out = match b {
                    b'"' => Some(b'"'),
                    b'\\' => Some(b'\\'),
                    b'/' => Some(b'/'),
                    b'b' => Some(0x08),
                    b'f' => Some(0x0c),
                    b'n' => Some(b'\n'),
                    b'r' => Some(b'\r'),
                    b't' => Some(b'\t'),
                    b'u' => {
                        self.str_phase = StringPhase::Unicode;
                        self.unicode_val = 0;
                        self.unicode_rem = 4;
                        return true;
                    }
                    _ => return self.fail(true),
                };
                self.push_str_byte(out.unwrap());
                self.str_phase = StringPhase::Normal;
                true
            }
            StringPhase::Unicode => {
                let Some(digit) = hex_digit(b) else {
                    return self.fail(true);
                };
                self.unicode_val = (self.unicode_val << 4) | digit as u16;
                self.unicode_rem -= 1;
                if self.unicode_rem > 0 {
                    return true;
                }
                let val = self.unicode_val;
                if (0xD800..=0xDBFF).contains(&val) {
                    self.high_surrogate = val;
                    self.str_phase = StringPhase::ExpectLowSlash;
                    return true;
                }
                if (0xDC00..=0xDFFF).contains(&val) {
                    return self.fail(true);
                }
                let Some(c) = char::from_u32(val as u32) else {
                    return self.fail(true);
                };
                self.push_char(c);
                self.str_phase = StringPhase::Normal;
                true
            }
            StringPhase::ExpectLowSlash => {
                if b != b'\\' {
                    return self.fail(true);
                }
                self.str_phase = StringPhase::ExpectLowU;
                true
            }
            StringPhase::ExpectLowU => {
                if b != b'u' {
                    return self.fail(true);
                }
                self.str_phase = StringPhase::LowUnicode;
                self.unicode_val = 0;
                self.unicode_rem = 4;
                true
            }
            StringPhase::LowUnicode => {
                let Some(digit) = hex_digit(b) else {
                    return self.fail(true);
                };
                self.unicode_val = (self.unicode_val << 4) | digit as u16;
                self.unicode_rem -= 1;
                if self.unicode_rem > 0 {
                    return true;
                }
                let low = self.unicode_val;
                if !(0xDC00..=0xDFFF).contains(&low) {
                    return self.fail(true);
                }
                let code = 0x10000
                    + (((self.high_surrogate as u32) - 0xD800) << 10)
                    + ((low as u32) - 0xDC00);
                let Some(c) = char::from_u32(code) else {
                    return self.fail(true);
                };
                self.push_char(c);
                self.str_phase = StringPhase::Normal;
                true
            }
        }
    }

    fn start_literal(&mut self, kind: LiteralKind) -> bool {
        self.state = State::Literal;
        self.lit_kind = kind;
        self.lit_index = 1;
        if kind.bytes().len() == 1 {
            // None of our literals have length 1.
            return self.fail(true);
        }
        true
    }

    fn process_literal_byte(&mut self, b: u8) -> bool {
        let target = self.lit_kind.bytes();
        if b != target[self.lit_index] {
            return self.fail(true);
        }
        self.lit_index += 1;
        if self.lit_index == target.len() {
            let depth = self.stack.len();
            match self.lit_kind {
                LiteralKind::True => self.sink.on_bool(depth, true),
                LiteralKind::False => self.sink.on_bool(depth, false),
                LiteralKind::Null => self.sink.on_null(depth),
            }
            self.finish_value();
        }
        true
    }

    fn start_number(&mut self, b: u8) {
        self.state = State::Number;
        self.num_buf.clear();
        self.num_overflow = false;
        self.num_buf.push(b);
        self.num_phase = match b {
            b'-' => NumberPhase::Minus,
            b'0' => NumberPhase::Zero,
            _ => NumberPhase::Int,
        };
    }

    fn finish_number(&mut self) -> bool {
        let valid_phase = matches!(
            self.num_phase,
            NumberPhase::Zero | NumberPhase::Int | NumberPhase::Frac | NumberPhase::ExpDigits
        );
        if !valid_phase {
            return self.fail(false);
        }
        let raw = std::str::from_utf8(&self.num_buf).unwrap_or("");
        if raw.parse::<f64>().is_ok_and(|v| !v.is_finite()) {
            return self.fail(false);
        }
        let depth = self.stack.len();
        self.sink.on_number(depth, raw, self.num_overflow);
        self.finish_value();
        true
    }

    fn process_number_byte(&mut self, b: u8) -> bool {
        let delimiter = matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b',' | b']' | b'}');
        if delimiter {
            // Finalize and let the caller reprocess the delimiter in the
            // resulting grammar state.
            return self.finish_number();
        }
        let next = match self.num_phase {
            NumberPhase::Minus => match b {
                b'0' => Some(NumberPhase::Zero),
                b'1'..=b'9' => Some(NumberPhase::Int),
                _ => None,
            },
            NumberPhase::Zero => match b {
                b'.' => Some(NumberPhase::Dot),
                b'e' | b'E' => Some(NumberPhase::Exp),
                _ => None,
            },
            NumberPhase::Int => match b {
                b'0'..=b'9' => Some(NumberPhase::Int),
                b'.' => Some(NumberPhase::Dot),
                b'e' | b'E' => Some(NumberPhase::Exp),
                _ => None,
            },
            NumberPhase::Dot => match b {
                b'0'..=b'9' => Some(NumberPhase::Frac),
                _ => None,
            },
            NumberPhase::Frac => match b {
                b'0'..=b'9' => Some(NumberPhase::Frac),
                b'e' | b'E' => Some(NumberPhase::Exp),
                _ => None,
            },
            NumberPhase::Exp => match b {
                b'+' | b'-' => Some(NumberPhase::ExpSign),
                b'0'..=b'9' => Some(NumberPhase::ExpDigits),
                _ => None,
            },
            NumberPhase::ExpSign => match b {
                b'0'..=b'9' => Some(NumberPhase::ExpDigits),
                _ => None,
            },
            NumberPhase::ExpDigits => match b {
                b'0'..=b'9' => Some(NumberPhase::ExpDigits),
                _ => None,
            },
        };
        let Some(next) = next else {
            return self.fail(true);
        };
        self.num_phase = next;
        if self.num_buf.len() < MAX_NUMBER_CAPTURE {
            self.num_buf.push(b);
        } else {
            self.num_overflow = true;
        }
        true
    }

    fn step(&mut self, b: u8) -> bool {
        let ws = matches!(b, b' ' | b'\t' | b'\r' | b'\n');
        match self.state {
            State::Invalid => false,
            State::Root => {
                if ws {
                    true
                } else {
                    self.begin_value(b)
                }
            }
            State::Value => {
                if ws {
                    true
                } else {
                    self.begin_value(b)
                }
            }
            State::ArrayValueOrEnd => {
                if ws {
                    true
                } else if b == b']' {
                    self.close_container(Container::Array)
                } else {
                    self.begin_value(b)
                }
            }
            State::ArrayValue => {
                if ws {
                    true
                } else {
                    self.begin_value(b)
                }
            }
            State::ObjectKeyOrEnd => {
                if ws {
                    true
                } else if b == b'}' {
                    self.close_container(Container::Object)
                } else if b == b'"' {
                    self.start_string(StringRole::Key);
                    true
                } else {
                    self.fail(true)
                }
            }
            State::ObjectKey => {
                if ws {
                    true
                } else if b == b'"' {
                    self.start_string(StringRole::Key);
                    true
                } else {
                    self.fail(true)
                }
            }
            State::ObjectColon => {
                if ws {
                    true
                } else if b == b':' {
                    self.state = State::Value;
                    true
                } else {
                    self.fail(true)
                }
            }
            State::ObjectCommaOrEnd => {
                if ws {
                    true
                } else if b == b'}' {
                    self.close_container(Container::Object)
                } else if b == b',' {
                    self.state = State::ObjectKey;
                    true
                } else {
                    self.fail(true)
                }
            }
            State::ArrayCommaOrEnd => {
                if ws {
                    true
                } else if b == b']' {
                    self.close_container(Container::Array)
                } else if b == b',' {
                    self.state = State::ArrayValue;
                    true
                } else {
                    self.fail(true)
                }
            }
            State::String => self.process_string_byte(b),
            State::Number => {
                // On a delimiter the number is finalized and the delimiter is
                // reprocessed in the following grammar state.
                let delimiter = matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b',' | b']' | b'}');
                if delimiter {
                    let ok = self.finish_number();
                    ok && false
                } else {
                    self.process_number_byte(b)
                }
            }
            State::Literal => self.process_literal_byte(b),
            State::Done => {
                if ws {
                    true
                } else {
                    self.fail(true)
                }
            }
        }
    }
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Collect {
        tokens: Vec<String>,
    }

    impl JsonTokenSink for Collect {
        fn on_object_start(&mut self, depth: usize) {
            self.tokens.push(format!("{{@{depth}"));
        }
        fn on_object_end(&mut self) {
            self.tokens.push("}".into());
        }
        fn on_array_start(&mut self, depth: usize) {
            self.tokens.push(format!("[@{depth}"));
        }
        fn on_array_end(&mut self) {
            self.tokens.push("]".into());
        }
        fn on_key(&mut self, depth: usize, key: &str, overflow: bool) {
            self.tokens.push(format!("k@{depth}:{key}:{overflow}"));
        }
        fn on_string(&mut self, depth: usize, value: &str, overflow: bool, raw_len: u64) {
            self.tokens
                .push(format!("s@{depth}:{value}:{overflow}:{raw_len}"));
        }
        fn on_number(&mut self, depth: usize, raw: &str, overflow: bool) {
            self.tokens.push(format!("n@{depth}:{raw}:{overflow}"));
        }
        fn on_bool(&mut self, depth: usize, value: bool) {
            self.tokens.push(format!("b@{depth}:{value}"));
        }
        fn on_null(&mut self, depth: usize) {
            self.tokens.push(format!("null@{depth}"));
        }
    }

    fn parse_chunked(input: &str, chunk_size: usize) -> (bool, Vec<String>) {
        let mut tok = JsonTokenizer::new(Collect::default());
        for chunk in input.as_bytes().chunks(chunk_size.max(1)) {
            tok.feed(chunk);
        }
        let valid = tok.finish();
        (valid, tok.into_sink().tokens)
    }

    fn parse(input: &str) -> (bool, Vec<String>) {
        parse_chunked(input, usize::MAX)
    }

    #[test]
    fn emits_tokens_for_nested_json() {
        let (valid, tokens) =
            parse(r#" { "a": [1, -2.5e3, true, false, null], "b": "x\n\u0041" } "#);
        assert!(valid);
        assert_eq!(
            tokens,
            vec![
                "{@0",
                "k@1:a:false",
                "[@1",
                "n@2:1:false",
                "n@2:-2.5e3:false",
                "b@2:true",
                "b@2:false",
                "null@2",
                "]",
                "k@1:b:false",
                "s@1:x\nA:false:11",
                "}",
            ]
        );
    }

    #[test]
    fn every_chunk_boundary_matches_single_chunk() {
        let input = r#"{"padding":"a\\\"b\u00e9","model":"owner/\u004dodel","nested":{"model":"x"},"stream":true,"n":12.5}"#;
        let (valid, expected) = parse(input);
        assert!(valid);
        for split in 0..=input.len() {
            if !input.is_char_boundary(split) {
                continue;
            }
            let mut tok = JsonTokenizer::new(Collect::default());
            tok.feed(&input.as_bytes()[..split]);
            tok.feed(&input.as_bytes()[split..]);
            assert!(tok.finish(), "split {split}");
            assert_eq!(tok.into_sink().tokens, expected, "split {split}");
        }
        for size in 1..=input.len() {
            let (valid, tokens) = parse_chunked(input, size);
            assert!(valid, "chunk size {size}");
            assert_eq!(tokens, expected, "chunk size {size}");
        }
    }

    #[test]
    fn rejects_invalid_json() {
        for bad in [
            "",
            "   ",
            "{",
            "{}x",
            "{\"a\":}",
            "{\"a\":1,}",
            "[1,]",
            "{\"a\":01}",
            "{\"a\":1.}",
            "{\"a\":1e}",
            "{\"a\":\"unterminated}",
            "{\"a\":\"bad\\x\"}",
            "{\"a\":\"bad\nnewline\"}",
            "{\"a\":\"\\ud800x\"}",
            "tru",
            "truex",
            "nul",
        ] {
            let (valid, _) = parse(bad);
            assert!(!valid, "should reject {bad:?}");
        }
    }

    #[test]
    fn decodes_escaped_keys_and_surrogate_pairs() {
        let (valid, tokens) = parse(r#"{"mod\u0065l":"\ud83d\ude00"}"#);
        assert!(valid);
        assert_eq!(
            tokens,
            vec!["{@0", "k@1:model:false", "s@1:😀:false:14", "}"]
        );
    }

    #[test]
    fn caps_captured_strings_and_numbers() {
        let big = "x".repeat(MAX_STRING_CAPTURE + 50);
        let input = format!(r#"{{"model":"{big}","n":{} }}"#, "9".repeat(200));
        let mut tok = JsonTokenizer::new(Collect::default());
        tok.feed(input.as_bytes());
        assert!(tok.finish());
        let tokens = tok.into_sink().tokens;
        assert!(tokens.iter().any(|t| t.starts_with("s@1::true:")));
        assert!(tokens.iter().any(|t| t.contains(":true")));
    }

    #[test]
    fn accepts_scalar_root_and_rejects_deep_nesting() {
        let (valid, tokens) = parse(" 42 ");
        assert!(valid);
        assert_eq!(tokens, vec!["n@0:42:false"]);

        let mut deep = String::new();
        for _ in 0..(MAX_DEPTH + 1) {
            deep.push('[');
        }
        for _ in 0..(MAX_DEPTH + 1) {
            deep.push(']');
        }
        let (valid, _) = parse(&deep);
        assert!(!valid);
    }
}

use serde_json::{Map, Value, json};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

#[derive(Clone)]
pub struct Logger {
    inner: Arc<LoggerInner>,
}

struct LoggerInner {
    file: Mutex<Option<PathBuf>>,
    file_ok: Mutex<bool>,
}

impl Logger {
    pub fn new(path: Option<PathBuf>) -> Self {
        if let Some(p) = &path
            && let Some(dir) = p.parent()
        {
            let _ = fs::create_dir_all(dir);
        }
        Self {
            inner: Arc::new(LoggerInner {
                file: Mutex::new(path),
                file_ok: Mutex::new(true),
            }),
        }
    }

    pub fn event(&self, level: &str, event: &str, msg: &str, fields: Map<String, Value>) {
        let ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut obj = Map::new();
        obj.insert("ts".into(), Value::String(ts));
        obj.insert("level".into(), Value::String(level.into()));
        obj.insert("event".into(), Value::String(event.into()));
        obj.insert("msg".into(), Value::String(msg.into()));
        for (k, v) in fields {
            obj.entry(k).or_insert(v);
        }
        let line = Value::Object(obj).to_string();
        eprintln!("{line}");
        self.write_line(&line);
    }

    pub fn info(&self, event: &str, msg: &str) {
        self.event("info", event, msg, Map::new());
    }

    pub fn warn(&self, event: &str, msg: &str, fields: Map<String, Value>) {
        self.event("warn", event, msg, fields);
    }

    pub fn error(&self, event: &str, msg: &str, fields: Map<String, Value>) {
        self.event("error", event, msg, fields);
    }

    pub fn with_fields(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
        let mut m = Map::new();
        for (k, v) in pairs {
            m.insert(k.to_string(), v);
        }
        m
    }

    fn write_line(&self, line: &str) {
        let path = { self.inner.file.lock().unwrap().clone() };
        let Some(path) = path else { return };
        let mut ok = self.inner.file_ok.lock().unwrap();
        if !*ok {
            return;
        }
        if let Some(dir) = path.parent()
            && let Err(_e) = fs::create_dir_all(dir)
        {
            *ok = false;
            return;
        }
        // Simple rotation when larger than 20 MiB.
        if let Ok(meta) = fs::metadata(&path)
            && meta.len() > 20 * 1024 * 1024
        {
            let rotated = path.with_extension("log.1");
            let _ = fs::rename(&path, rotated);
        }
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(mut f) => {
                let _ = writeln!(f, "{line}");
            }
            Err(_) => {
                *ok = false;
                let _ = json!({"level": "warn", "event": "log.file_failed"});
            }
        }
    }
}

pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c2 in chars.by_ref() {
                    if ('@'..='~').contains(&c2) && !c2.is_ascii_digit() && c2 != ';' {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

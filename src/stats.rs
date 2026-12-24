use chrono::{DateTime, Datelike, Local, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

const STATS_RETENTION_MS: i64 = 90 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StatRecord {
    pub request_id: u64,
    pub started_at: String,
    pub finished_at: String,
    pub model: String,
    pub upstream_model: Option<String>,
    pub method: String,
    pub path: String,
    pub client: Option<String>,
    pub status_code: Option<u16>,
    pub outcome: String,
    pub error_code: Option<String>,
    pub streaming: bool,
    pub duration_ms: f64,
    pub queue_wait_ms: Option<f64>,
    pub tokens_in: Option<f64>,
    pub tokens_out: Option<f64>,
    pub cached_tokens: Option<f64>,
    pub prefill_tokens: Option<f64>,
    pub ttft_ms: Option<f64>,
    pub prefill_tok_per_sec: Option<f64>,
    pub decode_tok_per_sec: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct Counter {
    pub total: u64,
    pub finished: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub aborted: u64,
    pub total_duration_ms: f64,
    pub min_duration_ms: Option<f64>,
    pub max_duration_ms: Option<f64>,
    pub last_duration_ms: Option<f64>,
    pub last_status_code: Option<u16>,
    pub last_finished_at: Option<String>,
}

impl Counter {
    pub fn finish(
        &mut self,
        outcome: &str,
        duration_ms: f64,
        status_code: Option<u16>,
        finished_at: &str,
    ) {
        self.finished += 1;
        self.total_duration_ms += duration_ms;
        match outcome {
            "ok" => self.succeeded += 1,
            "aborted" => self.aborted += 1,
            _ => self.failed += 1,
        }
        self.min_duration_ms = Some(match self.min_duration_ms {
            Some(v) => v.min(duration_ms),
            None => duration_ms,
        });
        self.max_duration_ms = Some(match self.max_duration_ms {
            Some(v) => v.max(duration_ms),
            None => duration_ms,
        });
        self.last_duration_ms = Some(duration_ms);
        self.last_status_code = status_code;
        self.last_finished_at = Some(finished_at.to_string());
    }

    pub fn to_json(&self) -> Value {
        json!({
            "total": self.total,
            "finished": self.finished,
            "succeeded": self.succeeded,
            "failed": self.failed,
            "aborted": self.aborted,
            "avgDurationMs": if self.finished > 0 { Some((self.total_duration_ms / self.finished as f64).round() as i64) } else { None },
            "minDurationMs": self.min_duration_ms,
            "maxDurationMs": self.max_duration_ms,
            "lastDurationMs": self.last_duration_ms,
            "lastStatusCode": self.last_status_code,
            "lastFinishedAt": self.last_finished_at,
        })
    }
}

#[derive(Debug)]
pub struct StatsStore {
    file: Option<PathBuf>,
    pub records: Vec<StatRecord>,
}

impl StatsStore {
    pub fn load(file: Option<PathBuf>) -> Self {
        let mut store = Self {
            file: file.clone(),
            records: Vec::new(),
        };
        let Some(path) = file else {
            return store;
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            return store;
        };
        let cutoff = Utc::now().timestamp_millis() - STATS_RETENTION_MS;
        let mut pruned = false;
        for line in raw.lines() {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<StatRecord>(line) {
                Ok(rec) => {
                    let t = DateTime::parse_from_rfc3339(&rec.finished_at)
                        .map(|d| d.timestamp_millis())
                        .unwrap_or(i64::MIN);
                    if t < cutoff || t == i64::MIN {
                        pruned = true;
                    } else {
                        store.records.push(rec);
                    }
                }
                Err(_) => pruned = true,
            }
        }
        if pruned {
            store.rewrite();
        }
        store
    }

    fn rewrite(&self) {
        let Some(path) = &self.file else { return };
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let mut body = String::new();
        for rec in &self.records {
            if let Ok(line) = serde_json::to_string(rec) {
                body.push_str(&line);
                body.push('\n');
            }
        }
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        if fs::write(&tmp, body).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }

    pub fn append(&mut self, record: &StatRecord) {
        self.records.push(record.clone());
        let Some(path) = &self.file else { return };
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path)
            && let Ok(line) = serde_json::to_string(record)
        {
            let _ = writeln!(f, "{line}");
        }
    }

    pub fn summarize(&self, range: &str) -> Value {
        summarize_records(&self.records, range, None)
    }
}

fn range_start_ms(range: &str) -> Option<i64> {
    let now = Local::now();
    match range {
        "day" => {
            let d = now.date_naive().and_hms_opt(0, 0, 0)?;
            Local
                .from_local_datetime(&d)
                .single()
                .map(|d| d.timestamp_millis())
        }
        "week" => {
            let weekday = now.weekday().num_days_from_monday() as i64;
            let d = now.date_naive().and_hms_opt(0, 0, 0)? - chrono::Duration::days(weekday);
            Local
                .from_local_datetime(&d)
                .single()
                .map(|d| d.timestamp_millis())
        }
        "month" => {
            let d = now.date_naive().with_day(1)?.and_hms_opt(0, 0, 0)?;
            Local
                .from_local_datetime(&d)
                .single()
                .map(|d| d.timestamp_millis())
        }
        _ => None,
    }
}

struct Agg {
    requests: u64,
    succeeded: u64,
    failed: u64,
    aborted: u64,
    total_duration_ms: f64,
    tokens_in: f64,
    tokens_in_count: u64,
    tokens_out: f64,
    tokens_out_count: u64,
    ttft_sum_ms: f64,
    ttft_count: u64,
    prefill_tokens: f64,
    prefill_seconds: f64,
    decode_tokens: f64,
    decode_seconds: f64,
}

impl Default for Agg {
    fn default() -> Self {
        Self {
            requests: 0,
            succeeded: 0,
            failed: 0,
            aborted: 0,
            total_duration_ms: 0.0,
            tokens_in: 0.0,
            tokens_in_count: 0,
            tokens_out: 0.0,
            tokens_out_count: 0,
            ttft_sum_ms: 0.0,
            ttft_count: 0,
            prefill_tokens: 0.0,
            prefill_seconds: 0.0,
            decode_tokens: 0.0,
            decode_seconds: 0.0,
        }
    }
}

impl Agg {
    fn add(&mut self, rec: &StatRecord) {
        self.requests += 1;
        match rec.outcome.as_str() {
            "ok" => self.succeeded += 1,
            "aborted" => self.aborted += 1,
            _ => self.failed += 1,
        }
        self.total_duration_ms += rec.duration_ms;
        if rec.outcome != "ok" {
            return;
        }
        if let Some(v) = rec.tokens_in {
            self.tokens_in += v;
            self.tokens_in_count += 1;
        }
        if let Some(v) = rec.tokens_out {
            self.tokens_out += v;
            self.tokens_out_count += 1;
        }
        if let Some(v) = rec.ttft_ms {
            self.ttft_sum_ms += v;
            self.ttft_count += 1;
        }
        if let Some(rate) = rec.prefill_tok_per_sec
            && rate > 0.0
            && let Some(pt) = rec.prefill_tokens.or(rec.tokens_in)
            && pt > 0.0
        {
            self.prefill_tokens += pt;
            self.prefill_seconds += pt / rate;
        }
        if let Some(rate) = rec.decode_tok_per_sec
            && rate > 0.0
            && let Some(out) = rec.tokens_out
            && out > 0.0
        {
            self.decode_tokens += out;
            self.decode_seconds += out / rate;
        }
    }

    fn to_json(&self) -> Value {
        let round2 = |n: f64| (n * 100.0).round() / 100.0;
        json!({
            "requests": self.requests,
            "succeeded": self.succeeded,
            "failed": self.failed,
            "aborted": self.aborted,
            "avgDurationMs": if self.requests > 0 { Some((self.total_duration_ms / self.requests as f64).round() as i64) } else { None },
            "tokensIn": if self.tokens_in_count > 0 { Some(self.tokens_in) } else { None },
            "tokensOut": if self.tokens_out_count > 0 { Some(self.tokens_out) } else { None },
            "ttftAvgMs": if self.ttft_count > 0 { Some(((self.ttft_sum_ms / self.ttft_count as f64) * 10.0).round() / 10.0) } else { None },
            "prefillTokPerSec": if self.prefill_seconds > 0.0 { Some(round2(self.prefill_tokens / self.prefill_seconds)) } else { None },
            "decodeTokPerSec": if self.decode_seconds > 0.0 { Some(round2(self.decode_tokens / self.decode_seconds)) } else { None },
        })
    }
}

pub fn summarize_records(
    records: &[StatRecord],
    range: &str,
    from_override: Option<&str>,
) -> Value {
    let from_ms = match range {
        "session" => None,
        r => range_start_ms(r),
    };
    let now = Utc::now();
    let mut total = Agg::default();
    let mut by_model: BTreeMap<String, Agg> = BTreeMap::new();
    for rec in records {
        if let Some(from) = from_ms {
            let t = DateTime::parse_from_rfc3339(&rec.finished_at)
                .map(|d| d.timestamp_millis())
                .unwrap_or(i64::MIN);
            if t < from {
                continue;
            }
        }
        total.add(rec);
        let name = if rec.model.is_empty() {
            rec.upstream_model
                .clone()
                .unwrap_or_else(|| "(unbekannt)".into())
        } else {
            rec.model.clone()
        };
        by_model.entry(name).or_default().add(rec);
    }
    let mut by_model_json = Map::new();
    for (name, agg) in by_model {
        by_model_json.insert(name, agg.to_json());
    }
    let from_value = if let Some(f) = from_override {
        Value::String(f.to_string())
    } else if let Some(ms) = from_ms {
        Utc.timestamp_millis_opt(ms)
            .single()
            .map(|d| Value::String(d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    json!({
        "range": range,
        "from": from_value,
        "to": now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "totals": total.to_json(),
        "byModel": Value::Object(by_model_json),
    })
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use chrono::{Datelike, Local, TimeZone, Utc};
use serde_json::{Value, json};
use sqlx::SqlitePool;

const RETENTION_MS: i64 = 90 * 24 * 60 * 60 * 1000;
const MAX_MODEL_STARTS: usize = 50;

#[derive(Debug, Clone)]
pub struct StatRecord {
    pub finished_ms: i64,
    pub model_key: Option<String>,
    pub model: String,
    pub duration_ms: f64,
    pub outcome: String,
    pub tokens_in: Option<f64>,
    pub tokens_out: Option<f64>,
    pub ttft_ms: Option<f64>,
    pub prefill_tok_per_sec: Option<f64>,
    pub decode_tok_per_sec: Option<f64>,
}

pub struct Stats {
    pool: SqlitePool,
    records: Mutex<Vec<StatRecord>>,
    process_started_ms: i64,
    last_generation: Mutex<Option<Value>>,
    model_starts: Mutex<VecDeque<Value>>,
}

impl Stats {
    pub async fn load(pool: SqlitePool) -> Self {
        let now_ms = now_ms();
        let cutoff = now_ms - RETENTION_MS;
        let rows: Vec<(
            i64,
            Option<String>,
            String,
            f64,
            String,
            Option<f64>,
            Option<f64>,
            Option<f64>,
            Option<f64>,
            Option<f64>,
        )> = sqlx::query_as(
            "SELECT finished_ms, model_key, model, duration_ms, outcome,
                    tokens_in, tokens_out, ttft_ms, prefill_tok_per_sec, decode_tok_per_sec
             FROM request_stats WHERE finished_ms >= ? ORDER BY finished_ms",
        )
        .bind(cutoff)
        .fetch_all(&pool)
        .await
        .unwrap_or_default();
        let records = rows
            .into_iter()
            .map(
                |(
                    finished_ms,
                    model_key,
                    model,
                    duration_ms,
                    outcome,
                    tokens_in,
                    tokens_out,
                    ttft_ms,
                    prefill_tok_per_sec,
                    decode_tok_per_sec,
                )| StatRecord {
                    finished_ms,
                    model_key,
                    model,
                    duration_ms,
                    outcome,
                    tokens_in,
                    tokens_out,
                    ttft_ms,
                    prefill_tok_per_sec,
                    decode_tok_per_sec,
                },
            )
            .collect::<Vec<_>>();
        let last_generation = records
            .iter()
            .rev()
            .find(|record| record.outcome == "ok")
            .map(last_generation_from_record);
        Self {
            pool,
            records: Mutex::new(records),
            process_started_ms: now_ms,
            last_generation: Mutex::new(last_generation),
            model_starts: Mutex::new(VecDeque::new()),
        }
    }

    pub fn record(&self, record: StatRecord) {
        if let Ok(mut records) = self.records.lock() {
            records.push(record.clone());
            let cutoff = now_ms() - RETENTION_MS;
            if records.len() > 50_000 || records.first().is_some_and(|r| r.finished_ms < cutoff) {
                records.retain(|r| r.finished_ms >= cutoff);
            }
        }
        if record.outcome == "ok" {
            if let Ok(mut last) = self.last_generation.lock() {
                *last = Some(last_generation_from_record(&record));
            }
        }
        let pool = self.pool.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = sqlx::query(
                    "INSERT INTO request_stats
                     (finished_ms, model_key, model, duration_ms, outcome,
                      tokens_in, tokens_out, ttft_ms, prefill_tok_per_sec, decode_tok_per_sec)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(record.finished_ms)
                .bind(&record.model_key)
                .bind(&record.model)
                .bind(record.duration_ms)
                .bind(&record.outcome)
                .bind(record.tokens_in)
                .bind(record.tokens_out)
                .bind(record.ttft_ms)
                .bind(record.prefill_tok_per_sec)
                .bind(record.decode_tok_per_sec)
                .execute(&pool)
                .await;
            });
        }
    }

    pub fn record_model_start(&self, entry: Value) {
        if let Ok(mut starts) = self.model_starts.lock() {
            starts.push_front(entry);
            while starts.len() > MAX_MODEL_STARTS {
                starts.pop_back();
            }
        }
    }

    pub fn snapshot(&self, range: &str) -> Value {
        let records = self
            .records
            .lock()
            .map(|records| records.clone())
            .unwrap_or_default();
        let session_records: Vec<&StatRecord> = records
            .iter()
            .filter(|record| record.finished_ms >= self.process_started_ms)
            .collect();
        let (overall_range, from_ms, overall_records): (&str, Option<i64>, Vec<&StatRecord>) =
            if range == "session" {
                ("session", None, session_records.iter().copied().collect())
            } else {
                let from_ms = range_start_ms(range);
                let filtered = records
                    .iter()
                    .filter(|record| from_ms.is_none_or(|from| record.finished_ms >= from))
                    .collect();
                (range, from_ms, filtered)
            };
        let session = summary_json(
            "session",
            None,
            &session_records.iter().copied().collect::<Vec<_>>(),
        );
        let overall = summary_json(overall_range, from_ms, &overall_records);
        let last_generation = self
            .last_generation
            .lock()
            .ok()
            .and_then(|value| value.clone())
            .unwrap_or(Value::Null);
        let model_starts: Vec<Value> = self
            .model_starts
            .lock()
            .map(|starts| starts.iter().cloned().collect())
            .unwrap_or_default();
        json!({
            "session": session,
            "overall": overall,
            "lastGeneration": last_generation,
            "modelStarts": model_starts,
        })
    }
}

fn last_generation_from_record(record: &StatRecord) -> Value {
    json!({
        "durationMs": record.duration_ms.round(),
        "ttftMs": record.ttft_ms,
        "tokensPerSecond": record.decode_tok_per_sec,
        "inputTokens": record.tokens_in.map(|value| value as i64),
        "outputTokens": record.tokens_out.map(|value| value as i64),
    })
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn range_start_ms(range: &str) -> Option<i64> {
    let now = Local::now();
    match range {
        "day" => {
            let day = now.date_naive().and_hms_opt(0, 0, 0)?;
            Local
                .from_local_datetime(&day)
                .single()
                .map(|date| date.timestamp_millis())
        }
        "week" => {
            let weekday = now.weekday().num_days_from_monday() as i64;
            let day = (now.date_naive() - chrono::Duration::days(weekday)).and_hms_opt(0, 0, 0)?;
            Local
                .from_local_datetime(&day)
                .single()
                .map(|date| date.timestamp_millis())
        }
        "month" => {
            let day = now.date_naive().with_day(1)?.and_hms_opt(0, 0, 0)?;
            Local
                .from_local_datetime(&day)
                .single()
                .map(|date| date.timestamp_millis())
        }
        _ => None,
    }
}

#[derive(Default)]
struct Aggregate {
    requests: u64,
    total_duration_ms: f64,
    tokens_in: f64,
    tokens_in_count: u64,
    tokens_out: f64,
    tokens_out_count: u64,
    ttft_sum_ms: f64,
    ttft_count: u64,
    prefill_sum: f64,
    prefill_count: u64,
    decode_sum: f64,
    decode_count: u64,
}

impl Aggregate {
    fn add(&mut self, record: &StatRecord) {
        self.requests += 1;
        self.total_duration_ms += record.duration_ms;
        if record.outcome != "ok" {
            return;
        }
        if let Some(value) = record.tokens_in {
            self.tokens_in += value;
            self.tokens_in_count += 1;
        }
        if let Some(value) = record.tokens_out {
            self.tokens_out += value;
            self.tokens_out_count += 1;
        }
        if let Some(value) = record.ttft_ms {
            self.ttft_sum_ms += value;
            self.ttft_count += 1;
        }
        if let Some(value) = record.prefill_tok_per_sec
            && value > 0.0
        {
            self.prefill_sum += value;
            self.prefill_count += 1;
        }
        if let Some(value) = record.decode_tok_per_sec
            && value > 0.0
        {
            self.decode_sum += value;
            self.decode_count += 1;
        }
    }

    fn to_json(&self) -> Value {
        let round2 = |value: f64| (value * 100.0).round() / 100.0;
        json!({
            "requests": self.requests,
            "avgDurationMs": if self.requests > 0 {
                Some((self.total_duration_ms / self.requests as f64).round() as i64)
            } else {
                None
            },
            "tokensIn": if self.tokens_in_count > 0 { Some(round2(self.tokens_in)) } else { None },
            "tokensOut": if self.tokens_out_count > 0 { Some(round2(self.tokens_out)) } else { None },
            "ttftAvgMs": if self.ttft_count > 0 {
                Some((self.ttft_sum_ms / self.ttft_count as f64 * 10.0).round() / 10.0)
            } else {
                None
            },
            "prefillTokPerSec": if self.prefill_count > 0 {
                Some(round2(self.prefill_sum / self.prefill_count as f64))
            } else {
                None
            },
            "decodeTokPerSec": if self.decode_count > 0 {
                Some(round2(self.decode_sum / self.decode_count as f64))
            } else {
                None
            },
        })
    }
}

fn summary_json(range: &str, from_ms: Option<i64>, records: &[&StatRecord]) -> Value {
    let mut total = Aggregate::default();
    let mut by_model: BTreeMap<String, Aggregate> = BTreeMap::new();
    for record in records {
        total.add(record);
        by_model
            .entry(record.model.clone())
            .or_default()
            .add(record);
    }
    let mut by_model_json = serde_json::Map::new();
    for (name, aggregate) in by_model {
        by_model_json.insert(name, aggregate.to_json());
    }
    let from_value = match from_ms {
        Some(ms) => Utc
            .timestamp_millis_opt(ms)
            .single()
            .map(|date| Value::String(date.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
            .unwrap_or(Value::Null),
        None => Value::Null,
    };
    json!({
        "range": range,
        "from": from_value,
        "to": now_iso(),
        "totals": total.to_json(),
        "byModel": Value::Object(by_model_json),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn test_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::db::init(&pool).await.unwrap();
        pool
    }

    fn record(model: &str, outcome: &str, tokens_in: Option<f64>) -> StatRecord {
        StatRecord {
            finished_ms: now_ms(),
            model_key: Some(format!("key-{model}")),
            model: model.into(),
            duration_ms: 250.0,
            outcome: outcome.into(),
            tokens_in,
            tokens_out: Some(10.0),
            ttft_ms: Some(50.0),
            prefill_tok_per_sec: Some(100.0),
            decode_tok_per_sec: Some(40.0),
        }
    }

    #[tokio::test]
    async fn snapshots_session_and_overall_totals() {
        let stats = Stats::load(test_pool().await).await;
        stats.record(record("One", "ok", Some(20.0)));
        stats.record(record("Two", "ok", Some(30.0)));
        stats.record(record("Two", "failed", None));
        let snapshot = stats.snapshot("all");
        assert_eq!(snapshot["session"]["totals"]["requests"], 3);
        assert_eq!(snapshot["session"]["totals"]["tokensIn"], 50.0);
        assert_eq!(snapshot["session"]["byModel"]["Two"]["requests"], 2);
        assert_eq!(snapshot["overall"]["totals"]["requests"], 3);
        assert_eq!(snapshot["lastGeneration"]["inputTokens"], 30);
    }
}

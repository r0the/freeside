//! Freeside statistics: incremental aggregation, bounded persistence and
//! continuous retention.
//!
//! Design per `PLAN.md` §10.1 (Statistics redesign):
//!
//! - A finished request hands its [`StatRecord`] over to the dedicated
//!   [`StatsEngine`] (short separate lock); the request path never waits on
//!   file-system I/O. Persistence runs through a bounded queue into a
//!   background writer task.
//! - Aggregates are updated incrementally when a record arrives: session
//!   totals (process lifetime) plus per-model, per-local-day rollups from
//!   which `day`/`week`/`month`/`all` are derived without scanning individual
//!   records. Snapshot cost is O(days × models) instead of O(all records).
//! - The 90-day retention is enforced continuously: in-memory day buckets are
//!   pruned and `stats.jsonl` is compacted atomically (temp file + rename) by
//!   the writer task — not only at startup.
//! - The public JSON shapes of `/status` and `/v1/proxy/stats` are unchanged,
//!   except that the `succeeded`/`failed`/`aborted` outcome counters were
//!   removed from the stats JSON; [`summarize_records`] remains only as a
//!   test/verification reference.
//! - `modelStarts`/history stays a bounded ring buffer in `RouterState` and
//!   is deliberately not part of this module.

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, MutexGuard};
use std::time::Duration;

const STATS_RETENTION_MS: i64 = 90 * 24 * 60 * 60 * 1000;

/// Obergrenze der Statistik-Persistenz-Queue; volle Queue verwerfen neue
/// Records (mit Warnung), statt den Request-Pfad zu blockieren.
const PERSIST_QUEUE_CAPACITY: usize = 4096;

/// Maximal viele Records pro Schreib-Batch des Hintergrund-Writers.
const PERSIST_BATCH_MAX: usize = 128;

/// Intervall der laufenden Wartung (Retention-Pruning + Datei-Kompaktierung).
const STATS_MAINTENANCE_INTERVAL: Duration = Duration::from_secs(3600);

/// Obergrenze für das Warten auf den Writer beim Shutdown-Flush.
const STATS_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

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
    pub total_duration_ms: f64,
    pub min_duration_ms: Option<f64>,
    pub max_duration_ms: Option<f64>,
    pub last_duration_ms: Option<f64>,
    pub last_status_code: Option<u16>,
    pub last_finished_at: Option<String>,
}

impl Counter {
    pub fn finish(&mut self, duration_ms: f64, status_code: Option<u16>, finished_at: &str) {
        self.finished += 1;
        self.total_duration_ms += duration_ms;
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
            "avgDurationMs": if self.finished > 0 { Some((self.total_duration_ms / self.finished as f64).round() as i64) } else { None },
            "minDurationMs": self.min_duration_ms,
            "maxDurationMs": self.max_duration_ms,
            "lastDurationMs": self.last_duration_ms,
            "lastStatusCode": self.last_status_code,
            "lastFinishedAt": self.last_finished_at,
        })
    }
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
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

/// Lokales Kalendertagsdatum eines UTC-Zeitstempels; `None` nur bei
/// ungültigen Zeitstempeln.
fn local_date_ms(ts_ms: i64) -> Option<NaiveDate> {
    Some(
        DateTime::from_timestamp_millis(ts_ms)?
            .with_timezone(&Local)
            .date_naive(),
    )
}

fn parse_finished_ms(rec: &StatRecord) -> Option<i64> {
    DateTime::parse_from_rfc3339(&rec.finished_at)
        .ok()
        .map(|d| d.timestamp_millis())
}

/// Modell-Name für Aggregat-Gruppierung (identisch zu `summarize_records`).
fn model_key(rec: &StatRecord) -> String {
    if rec.model.is_empty() {
        rec.upstream_model
            .clone()
            .unwrap_or_else(|| "(unbekannt)".into())
    } else {
        rec.model.clone()
    }
}

/// Lock ohne Panik-Pflicht: Statistik darf nie über eine vergiftete Lock
/// auf anderen Pfaden nach unten mitreißen (PLAN §10.1: Schreibfehler dürfen
/// Requests nicht beeinflussen).
fn lock_stats<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ----- Aggregat-Zustand -----

#[derive(Debug, Default)]
struct Aggregates {
    /// Summen über alle in diesem Prozess abgeschlossenen Requests
    /// (Bildschirm: `stats.session`).
    session_total: Agg,
    session_by_model: BTreeMap<String, Agg>,
    /// Rollups pro lokalem Kalendertag; daraus werden `day`/`week`/`month`/
    /// `all` abgeleitet (Bildschirm: `stats.overall`).
    daily: BTreeMap<NaiveDate, DayBucket>,
}

#[derive(Debug)]
struct DayBucket {
    /// Neuester `finished_at`-Zeitstempel im Bucket; wird für das
    /// Retention-Pruning benötigt (ein Tag darf erst fallen, wenn alle seine
    /// Records älter als das 90-Tage-Fenster sind).
    max_finished_ms: i64,
    by_model: BTreeMap<String, Agg>,
}

impl DayBucket {
    fn new(ts_ms: i64) -> Self {
        Self {
            max_finished_ms: ts_ms,
            by_model: BTreeMap::new(),
        }
    }

    fn add(&mut self, rec: &StatRecord, ts_ms: i64) {
        self.max_finished_ms = self.max_finished_ms.max(ts_ms);
        self.by_model.entry(model_key(rec)).or_default().add(rec);
    }
}

fn bucket_day(agg: &mut Aggregates, rec: &StatRecord, ts_ms: i64) {
    let Some(day) = local_date_ms(ts_ms) else {
        return;
    };
    agg.daily
        .entry(day)
        .or_insert_with(|| DayBucket::new(ts_ms))
        .add(rec, ts_ms);
}

// ----- Aggregat-Rechnung -----

#[derive(Debug)]
struct Agg {
    requests: u64,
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

    /// Aggregat aus mehreren Teil-Aggregaten aufbauen (Rollup über Tage/
    /// Modelle); alle Felder sind rein additiv.
    fn merge(&mut self, other: &Agg) {
        self.requests += other.requests;
        self.total_duration_ms += other.total_duration_ms;
        self.tokens_in += other.tokens_in;
        self.tokens_in_count += other.tokens_in_count;
        self.tokens_out += other.tokens_out;
        self.tokens_out_count += other.tokens_out_count;
        self.ttft_sum_ms += other.ttft_sum_ms;
        self.ttft_count += other.ttft_count;
        self.prefill_tokens += other.prefill_tokens;
        self.prefill_seconds += other.prefill_seconds;
        self.decode_tokens += other.decode_tokens;
        self.decode_seconds += other.decode_seconds;
    }

    /// Gewichtete Prefill-Rate (Tokens / Prefill-Sekunden), wie sie
    /// `to_json` als `prefillTokPerSec` ausgibt; `None` ohne Messdaten.
    fn prefill_rate(&self) -> Option<f64> {
        if self.prefill_seconds > 0.0 {
            Some(((self.prefill_tokens / self.prefill_seconds) * 100.0).round() / 100.0)
        } else {
            None
        }
    }

    fn to_json(&self) -> Value {
        let round2 = |n: f64| (n * 100.0).round() / 100.0;
        json!({
            "requests": self.requests,
            "avgDurationMs": if self.requests > 0 { Some((self.total_duration_ms / self.requests as f64).round() as i64) } else { None },
            "tokensIn": if self.tokens_in_count > 0 { Some(self.tokens_in) } else { None },
            "tokensOut": if self.tokens_out_count > 0 { Some(self.tokens_out) } else { None },
            "ttftAvgMs": if self.ttft_count > 0 { Some(((self.ttft_sum_ms / self.ttft_count as f64) * 10.0).round() / 10.0) } else { None },
            "prefillTokPerSec": self.prefill_rate(),
            "decodeTokPerSec": if self.decode_seconds > 0.0 { Some(round2(self.decode_tokens / self.decode_seconds)) } else { None },
        })
    }
}

// ----- StatsEngine -----

/// Dedizierte Statistik-Komponente, entkoppelt vom `RouterState`.
///
/// - `record()` wird synchron vom Request-Finish aufgerufen (kurze separate
///   Lock, keine I/O) und puffert den Record für den Hintergrund-Writer.
/// - `snapshot()` leitet die öffentlichen Zusammenfassungen aus den
///   Inkrement-Rollups ab (O(Tage × Modelle)).
/// - Der Writer-Task persistiert `stats.jsonl` (Batch-Appends), pflegt die
///   90-Tage-Retention und kompaktiert die Datei atomar.
pub struct StatsEngine {
    file: Option<PathBuf>,
    logger: crate::logger::Logger,
    agg: Mutex<Aggregates>,
    persist_tx: Mutex<Option<tokio::sync::mpsc::Sender<StatRecord>>>,
    writer: Mutex<Option<tokio::task::JoinHandle<()>>>,
    persist_dropped: AtomicU64,
}

impl StatsEngine {
    /// Engine ohne Datei und ohne Writer (Tests, `StatsStore::load(None)`-
    /// Äquivalent).
    pub fn in_memory(logger: crate::logger::Logger) -> Self {
        Self {
            file: None,
            logger,
            agg: Mutex::new(Aggregates::default()),
            persist_tx: Mutex::new(None),
            writer: Mutex::new(None),
            persist_dropped: AtomicU64::new(0),
        }
    }

    /// Lädt vorhandene Records aus `stats.jsonl`, baut daraus die Tages-Rollups
    /// auf und kompaktiert die Datei (alte/kaputte Zeilen entfernen).
    /// Session-Summen bleiben bewusst leer: `session` = laufender Prozess.
    pub fn load(file: Option<PathBuf>, logger: crate::logger::Logger) -> Self {
        let engine = Self {
            file,
            ..Self::in_memory(logger)
        };
        if let Some(path) = engine.file.as_deref() {
            engine.load_from_file(path);
        }
        engine
    }

    fn load_from_file(&self, path: &Path) {
        let Ok(raw) = fs::read_to_string(path) else {
            return;
        };
        let cutoff_ms = Utc::now().timestamp_millis() - STATS_RETENTION_MS;
        let mut kept: Vec<StatRecord> = Vec::new();
        let mut removed = 0usize;
        {
            let mut agg = lock_stats(&self.agg);
            for line in raw.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<StatRecord>(line) {
                    Ok(rec) => match parse_finished_ms(&rec) {
                        Some(ts) if ts >= cutoff_ms => {
                            bucket_day(&mut agg, &rec, ts);
                            kept.push(rec);
                        }
                        _ => removed += 1,
                    },
                    Err(_) => removed += 1,
                }
            }
        }
        if removed > 0 {
            let body = serialize_records(&kept);
            if let Err(err) = write_records_atomic(path, &body) {
                self.logger.warn(
                    "stats.rewrite_failed",
                    &format!("stats.jsonl konnte nicht kompaktiert werden: {err}"),
                    Map::new(),
                );
            }
        }
    }

    /// Übergabe eines abgeschlossenen Records: inkrementell aggregieren
    /// (kurze Lock, kein I/O) und für den Hintergrund-Writer einreihen.
    /// Blockiert nie; eine volle Queue verwirft Records (mit gezählter
    /// Warnung).
    pub fn record(&self, rec: &StatRecord) {
        let ts_ms = parse_finished_ms(rec);
        {
            let mut agg = lock_stats(&self.agg);
            agg.session_total.add(rec);
            let name = model_key(rec);
            agg.session_by_model.entry(name).or_default().add(rec);
            if let Some(ts) = ts_ms {
                bucket_day(&mut agg, rec, ts);
            }
        }
        self.queue_persist(rec);
    }

    fn queue_persist(&self, rec: &StatRecord) {
        let tx = lock_stats(&self.persist_tx).clone();
        let Some(tx) = tx else { return };
        match tx.try_send(rec.clone()) {
            Ok(()) => {}
            Err(tokio::sync::mpsc::error::TrySendError::Full(_))
            | Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                let dropped = self.persist_dropped.fetch_add(1, Ordering::Relaxed) + 1;
                if dropped == 1 || dropped.is_multiple_of(100) {
                    self.logger.warn(
                        "stats.persist_dropped",
                        &format!(
                            "Statistik-Puffer voll oder Writer beendet; {dropped} Record(s) bisher nicht persistiert"
                        ),
                        Map::new(),
                    );
                }
            }
        }
    }

    /// Prefill-Rate eines Modells in Tokens/Sekunde für die Fortschritts-
    /// Schätzung aktiver Streaming-Requests: zuerst die laufende Session
    /// (aktuelle Modell-Instanz), sonst die Tages-Rollups. `None`, wenn noch
    /// keine Prefill-Messung für das Modell vorliegt — dann zeigt die
    /// Statusseite einen unbestimmten Balken statt einer erfundenen Zahl.
    pub fn prefill_rate_for_model(&self, model: &str) -> Option<f64> {
        let agg = lock_stats(&self.agg);
        if let Some(rate) = agg.session_by_model.get(model).and_then(Agg::prefill_rate) {
            return Some(rate);
        }
        let mut merged = Agg::default();
        for bucket in agg.daily.values() {
            if let Some(model_agg) = bucket.by_model.get(model) {
                merged.merge(model_agg);
            }
        }
        merged.prefill_rate()
    }

    /// Öffentliche Zusammenfassung (`session`, `overall`) für eine Range.
    /// Kosten: O(Tage im Range × Modelle), unabhängig von der Gesamtnutzeranzahl.
    pub fn snapshot(&self, range: &str) -> (Value, Value) {
        let from_ms = match range {
            "session" => None,
            r => range_start_ms(r),
        };
        self.snapshot_at(range, from_ms, Utc::now())
    }

    /// Snapshot mit expliziten Grenzen (feste `from_ms`/`now`) für
    /// deterministische Paritäts-Tests gegen `summarize_records`.
    pub fn snapshot_at(
        &self,
        range: &str,
        from_ms: Option<i64>,
        now: DateTime<Utc>,
    ) -> (Value, Value) {
        let agg = lock_stats(&self.agg);
        let session = summary_json(
            "session",
            None,
            now,
            &agg.session_total,
            &agg.session_by_model,
        );
        let boundary_date = from_ms.and_then(local_date_ms);
        let (total, by_model) = range_aggs(&agg.daily, boundary_date);
        let overall = summary_json(range, from_ms, now, &total, &by_model);
        (session, overall)
    }

    /// Laufende Wartung: Tages-Buckets jenseits der 90-Tage-Retention
    /// verwerfen und `stats.jsonl` atomar kompaktieren (temporäre Datei +
    /// Rename). Wird periodisch vom Writer-Task gerufen; Fehler werden nur
    /// geloggt und beeinflussen Requests niemals.
    pub async fn maintain(&self) {
        let cutoff_ms = Utc::now().timestamp_millis() - STATS_RETENTION_MS;
        let pruned_days = {
            let mut agg = lock_stats(&self.agg);
            let before = agg.daily.len();
            agg.daily
                .retain(|_, bucket| bucket.max_finished_ms >= cutoff_ms);
            before - agg.daily.len()
        };
        let Some(path) = self.file.clone() else {
            return;
        };
        let compacted = tokio::task::spawn_blocking(move || compact_file(&path, cutoff_ms)).await;
        match compacted {
            Ok(Ok(Some(removed))) if removed > 0 || pruned_days > 0 => {
                self.logger.info(
                    "stats.retention",
                    &format!(
                        "Retention: {removed} Record(s) aus stats.jsonl und {pruned_days} Tages-Bucket(s) aus dem Speicher entfernt (90-Tage-Fenster)"
                    ),
                );
            }
            Ok(Ok(None)) if pruned_days > 0 => {
                self.logger.info(
                    "stats.retention",
                    &format!("Retention: {pruned_days} Tages-Bucket(s) aus dem Speicher entfernt (90-Tage-Fenster)"),
                );
            }
            Ok(Ok(_)) => {}
            Ok(Err(err)) => self.logger.warn(
                "stats.compact_failed",
                &format!("stats.jsonl-Kompaktierung fehlgeschlagen: {err}"),
                Map::new(),
            ),
            Err(err) => self.logger.warn(
                "stats.compact_task_failed",
                &format!("Statistik-Wartungsaufgabe fehlgeschlagen: {err}"),
                Map::new(),
            ),
        }
    }

    /// Shutdown-Flush: Queue schließen, Writer Rest-Records schreiben und
    /// beenden lassen (bounded). Nach einem Timeout läuft der Writer ohne
    /// Sender selbstständig aus; das Emergency-Cleanup kann nicht mehr
    /// warten und verwirft ggf. restliche Puffer-Records.
    pub async fn flush(&self) {
        let tx = lock_stats(&self.persist_tx).take();
        drop(tx);
        let handle = lock_stats(&self.writer).take();
        let Some(handle) = handle else { return };
        match tokio::time::timeout(STATS_FLUSH_TIMEOUT, handle).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => self.logger.warn(
                "stats.writer_failed",
                &format!("Statistik-Writer fehlgeschlagen: {err}"),
                Map::new(),
            ),
            Err(_) => self.logger.warn(
                "stats.flush_timeout",
                "Statistik-Writer lief nach dem Shutdown-Timeout nicht an",
                Map::new(),
            ),
        }
    }

    #[cfg(test)]
    fn day_bucket_count(&self) -> usize {
        lock_stats(&self.agg).daily.len()
    }

    #[cfg(test)]
    fn persist_dropped(&self) -> u64 {
        self.persist_dropped.load(Ordering::Relaxed)
    }
}

/// Startet den Hintergrund-Writer (Persistenz + periodische Wartung).
/// Idempotent; ohne konfigurierte Stats-Datei eine No-op.
pub fn start_persistence(engine: &Arc<StatsEngine>) {
    let Some(path) = engine.file.clone() else {
        return;
    };
    if lock_stats(&engine.writer).is_some() {
        return;
    }
    let (tx, rx) = tokio::sync::mpsc::channel(PERSIST_QUEUE_CAPACITY);
    *lock_stats(&engine.persist_tx) = Some(tx);
    let handle = tokio::spawn(writer_loop(
        path,
        rx,
        engine.clone(),
        STATS_MAINTENANCE_INTERVAL,
    ));
    *lock_stats(&engine.writer) = Some(handle);
}

async fn writer_loop(
    path: PathBuf,
    mut rx: tokio::sync::mpsc::Receiver<StatRecord>,
    engine: Arc<StatsEngine>,
    interval: Duration,
) {
    enum Event {
        Record(Box<StatRecord>),
        Closed,
        Maintenance,
    }
    let mut buf: Vec<StatRecord> = Vec::with_capacity(PERSIST_BATCH_MAX);
    let mut deadline = tokio::time::Instant::now() + interval;
    loop {
        let event = tokio::select! {
            rec = rx.recv() => match rec {
                Some(rec) => Event::Record(Box::new(rec)),
                None => Event::Closed,
            },
            // Deadline statt `sleep(interval)`: unter Dauerlast darf die
            // Wartung nicht verhungern, im Leerlauf muss sie trotzdem laufen.
            _ = tokio::time::sleep_until(deadline) => Event::Maintenance,
        };
        let mut closed = false;
        match event {
            Event::Record(rec) => {
                buf.push(*rec);
                while buf.len() < PERSIST_BATCH_MAX {
                    match rx.try_recv() {
                        Ok(next) => buf.push(next),
                        Err(_) => break,
                    }
                }
                flush_batch(&engine, &path, &mut buf).await;
            }
            Event::Closed => closed = true,
            Event::Maintenance => {}
        }
        if tokio::time::Instant::now() >= deadline {
            engine.maintain().await;
            deadline = tokio::time::Instant::now() + interval;
        }
        if closed {
            // Channel geschlossen (Flush angefordert): Rest leeren, schreiben,
            // beenden.
            while let Ok(rec) = rx.try_recv() {
                buf.push(rec);
            }
            flush_batch(&engine, &path, &mut buf).await;
            break;
        }
    }
}

async fn flush_batch(engine: &StatsEngine, path: &Path, buf: &mut Vec<StatRecord>) {
    if buf.is_empty() {
        return;
    }
    let body = serialize_records(buf);
    buf.clear();
    if body.is_empty() {
        return;
    }
    let path = path.to_path_buf();
    let result = tokio::task::spawn_blocking(move || append_lines(&path, &body)).await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(err)) => engine.logger.warn(
            "stats.persist_failed",
            &format!("Anhang an stats.jsonl fehlgeschlagen: {err}"),
            Map::new(),
        ),
        Err(err) => engine.logger.warn(
            "stats.persist_task_failed",
            &format!("Statistik-Persistenz-Task fehlgeschlagen: {err}"),
            Map::new(),
        ),
    }
}

fn append_lines(path: &Path, lines: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(lines.as_bytes())?;
    file.flush()?;
    Ok(())
}

/// Entfernt Records außerhalb der Retention (und kaputte Zeilen) aus
/// `stats.jsonl`; gibt die Anzahl entfernter Zeilen zurück, falls die Datei
/// neu geschrieben werden musste.
fn compact_file(path: &Path, cutoff_ms: i64) -> std::io::Result<Option<usize>> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Ok(None);
    };
    let mut body = String::new();
    let mut removed = 0usize;
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let keep = serde_json::from_str::<StatRecord>(line)
            .ok()
            .and_then(|rec| parse_finished_ms(&rec))
            .is_some_and(|ts| ts >= cutoff_ms);
        if keep {
            body.push_str(line);
            body.push('\n');
        } else {
            removed += 1;
        }
    }
    if removed == 0 {
        return Ok(None);
    }
    write_records_atomic(path, &body)?;
    Ok(Some(removed))
}

fn serialize_records(records: &[StatRecord]) -> String {
    let mut body = String::new();
    for rec in records {
        if let Ok(line) = serde_json::to_string(rec) {
            body.push_str(&line);
            body.push('\n');
        }
    }
    body
}

/// Atomarer Ersatz: erst temporäre Datei schreiben, dann umbenennen.
fn write_records_atomic(path: &Path, body: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("jsonl.tmp-{}", std::process::id()));
    fs::write(&tmp, body)?;
    fs::rename(&tmp, path)
}

// ----- Referenz-Aggregation (nur Tests/Verifikation, PLAN §10.1) -----

/// Referenzimplementation über die komplette Record-Liste; dient ausschließlich
/// Tests/Verifikation der inkrementellen Aggregation (PLAN §10.1). Produktion
/// leitet Snapshots aus den StatsEngine-Rollups ab; die öffentliche JSON-Form
/// ist über `summary_json`/`summary_from_parts` identisch gehalten.
#[allow(dead_code)]
pub fn summarize_records(
    records: &[StatRecord],
    range: &str,
    from_override: Option<&str>,
) -> Value {
    let now = Utc::now();
    let from_ms = match range {
        "session" => None,
        r => range_start_ms(r),
    };
    let mut value = summary_from_parts(records, range, from_ms, now);
    if let Some(f) = from_override
        && let Some(obj) = value.as_object_mut()
    {
        obj.insert("from".into(), Value::String(f.to_string()));
    }
    value
}

#[cfg(test)]
fn summarize_at(
    records: &[StatRecord],
    range: &str,
    from_ms: Option<i64>,
    now: DateTime<Utc>,
) -> Value {
    summary_from_parts(records, range, from_ms, now)
}

#[allow(dead_code)]
fn summary_from_parts(
    records: &[StatRecord],
    range: &str,
    from_ms: Option<i64>,
    now: DateTime<Utc>,
) -> Value {
    let mut total = Agg::default();
    let mut by_model: BTreeMap<String, Agg> = BTreeMap::new();
    for rec in records {
        if let Some(from) = from_ms {
            let t = parse_finished_ms(rec).unwrap_or(i64::MIN);
            if t < from {
                continue;
            }
        }
        total.add(rec);
        let name = model_key(rec);
        by_model.entry(name).or_default().add(rec);
    }
    summary_json(range, from_ms, now, &total, &by_model)
}

/// Einzige Quelle der öffentlichen Summary-JSON-Form (`/status`,
/// `/v1/proxy/stats`): Engine und Referenz bauen hieraus.
fn summary_json(
    range: &str,
    from_ms: Option<i64>,
    now: DateTime<Utc>,
    total: &Agg,
    by_model: &BTreeMap<String, Agg>,
) -> Value {
    let from_value = match from_ms {
        Some(ms) => Utc
            .timestamp_millis_opt(ms)
            .single()
            .map(|d| Value::String(d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
            .unwrap_or(Value::Null),
        None => Value::Null,
    };
    let mut by_model_json = Map::new();
    for (name, agg) in by_model {
        by_model_json.insert(name.clone(), agg.to_json());
    }
    json!({
        "range": range,
        "from": from_value,
        "to": now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "totals": total.to_json(),
        "byModel": Value::Object(by_model_json),
    })
}

/// Rollup über die Tages-Buckets ab `boundary` (lokal); `None` = alles.
/// Da alle Range-Grenzen lokale Mitternacht sind, ist der Tagesvergleich
/// exakt äquivalent zum Zeitstempel-Filter `finished_at >= from`.
fn range_aggs(
    daily: &BTreeMap<NaiveDate, DayBucket>,
    boundary: Option<NaiveDate>,
) -> (Agg, BTreeMap<String, Agg>) {
    let mut total = Agg::default();
    let mut by_model: BTreeMap<String, Agg> = BTreeMap::new();
    for (day, bucket) in daily {
        if let Some(boundary) = boundary
            && day < &boundary
        {
            continue;
        }
        for (name, agg) in &bucket.by_model {
            total.merge(agg);
            by_model.entry(name.clone()).or_default().merge(agg);
        }
    }
    (total, by_model)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const DAY_MS: i64 = 86_400_000;

    fn ms_iso(ms: i64) -> String {
        DateTime::from_timestamp_millis(ms)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    /// Record mit ganzzahligen, exakt darstellbaren Werten (Paritäts Tests
    /// vergleichen JSON exakt; Float-Summenordnung darf nichts kippen).
    fn record(id: u64, finished_ms: i64, model: &str, outcome: &str) -> StatRecord {
        StatRecord {
            request_id: id,
            started_at: ms_iso(finished_ms - 1000),
            finished_at: ms_iso(finished_ms),
            model: model.to_string(),
            upstream_model: Some(format!("owner/{model}")),
            method: "POST".into(),
            path: "/v1/chat/completions".into(),
            client: None,
            status_code: Some(200),
            outcome: outcome.to_string(),
            error_code: None,
            streaming: false,
            duration_ms: 100.0 + (id % 3) as f64 * 50.0,
            queue_wait_ms: None,
            tokens_in: Some(10.0 + (id % 4) as f64),
            tokens_out: Some(5.0),
            cached_tokens: None,
            prefill_tokens: None,
            ttft_ms: Some(30.0),
            prefill_tok_per_sec: None,
            decode_tok_per_sec: None,
        }
    }

    fn in_memory_engine() -> StatsEngine {
        StatsEngine::in_memory(crate::logger::Logger::new(None))
    }

    fn write_lines(path: &Path, records: &[StatRecord]) {
        fs::write(path, serialize_records(records)).unwrap();
    }

    fn read_lines(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(String::from)
            .collect()
    }

    /// Parität inkrementelle Aggregation ↔ `summarize_records` über alle
    /// Ranges, inklusive lokaler Zeitgrenzen (Acceptance-Kriterium 1).
    #[test]
    fn incremental_aggregation_matches_summarize_records() {
        let now = Utc::now();
        let now_ms = now.timestamp_millis();
        // Offsets innerhalb der 90-Tage-Retention, verteilt über Tag/Woche/
        // Monat-Grenzen relativ zu "jetzt".
        let offsets_ms = [
            60_000,
            3_600_000,
            26 * 3_600_000,
            3 * DAY_MS,
            10 * DAY_MS,
            35 * DAY_MS,
            89 * DAY_MS,
        ];
        let models = ["Model-A", "Model-B", "Model-C"];
        let outcomes = ["ok", "ok", "failed", "aborted"];
        let records: Vec<StatRecord> = offsets_ms
            .iter()
            .enumerate()
            .map(|(i, off)| {
                record(
                    i as u64 + 1,
                    now_ms - off,
                    models[i % models.len()],
                    outcomes[(i + 1) % outcomes.len()],
                )
            })
            .collect();

        let engine = in_memory_engine();
        for rec in &records {
            engine.record(rec);
        }

        let (session, _) = engine.snapshot_at("session", None, now);
        assert_eq!(session, summarize_at(&records, "session", None, now));
        for range in ["day", "week", "month", "all"] {
            let from_ms = range_start_ms(range);
            let (_, overall) = engine.snapshot_at(range, from_ms, now);
            assert_eq!(
                overall,
                summarize_at(&records, range, from_ms, now),
                "range {range}"
            );
        }
        // Zusätzliche Prüfung gegen die öffentliche Referenzfunktion für
        // "all" (ohne Zeitgrenze damit deterministisch vergleichbar).
        let reference = summarize_records(&records, "all", None);
        let (_, engine_all) = engine.snapshot_at("all", None, now);
        assert_eq!(reference["totals"], engine_all["totals"]);
        assert_eq!(reference["byModel"], engine_all["byModel"]);
    }

    /// Range-Grenze ist inklusiv: Record exakt auf lokaler Mitternacht zählt
    /// zur neuen Periode, eine Millisekunde davor nicht.
    #[test]
    fn range_boundary_is_inclusive_at_local_midnight() {
        let now = Utc::now();
        for range in ["day", "week", "month"] {
            let Some(from_ms) = range_start_ms(range) else {
                continue; // DST-Sonderfall: Engine und Referenz schließen beide alles ein.
            };
            let records = vec![
                record(1, from_ms - 1, "Model-A", "ok"),
                record(2, from_ms, "Model-A", "ok"),
                record(3, from_ms + 1, "Model-B", "failed"),
            ];
            let engine = in_memory_engine();
            for rec in &records {
                engine.record(rec);
            }
            let (_, overall) = engine.snapshot_at(range, Some(from_ms), now);
            assert_eq!(
                overall,
                summarize_at(&records, range, Some(from_ms), now),
                "range {range}"
            );
            assert_eq!(overall["totals"]["requests"], 2, "range {range}");
        }
    }

    /// Parität auch für beim Start aus `stats.jsonl` geladene Records.
    #[test]
    fn loaded_records_match_summarize_records() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("stats.jsonl");
        let now = Utc::now();
        let now_ms = now.timestamp_millis();
        let offsets_ms = [3_600_000, 2 * DAY_MS, 9 * DAY_MS, 20 * DAY_MS, 45 * DAY_MS];
        let records: Vec<StatRecord> = offsets_ms
            .iter()
            .enumerate()
            .map(|(i, off)| {
                record(
                    i as u64 + 1,
                    now_ms - off,
                    if i.is_multiple_of(2) {
                        "Model-A"
                    } else {
                        "Model-B"
                    },
                    if i.is_multiple_of(3) { "ok" } else { "failed" },
                )
            })
            .collect();
        write_lines(&path, &records);

        let engine = StatsEngine::load(Some(path.clone()), crate::logger::Logger::new(None));
        for range in ["session", "day", "week", "month", "all"] {
            let from_ms = range_start_ms(range);
            let (session, overall) = engine.snapshot_at(range, from_ms, now);
            if range == "session" {
                // Session enthält nur den laufenden Prozess (leer); Overall
                // spiegelt die geladenen Records.
                assert_eq!(session["totals"]["requests"], 0);
                assert_eq!(overall["totals"]["requests"], records.len());
                continue;
            }
            assert_eq!(
                overall,
                summarize_at(&records, range, from_ms, now),
                "range {range}"
            );
        }
        // Kein Rewrite nötig (alles innerhalb der Retention, nichts kaputt).
        let expected: Vec<String> = serialize_records(&records)
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(read_lines(&path), expected);
    }

    /// Laufende Retention/Kompaktierung ohne Neustart (Acceptance-Kriterium 2):
    /// ein Record, der während des Betriebs über 90 Tage altert, verschwindet
    /// aus Speicher und Datei.
    #[tokio::test]
    async fn retention_prunes_memory_and_file_at_runtime() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("stats.jsonl");
        let now_ms = Utc::now().timestamp_millis();
        let fresh = record(1, now_ms - 60_000, "Model-A", "ok");
        let mid = record(2, now_ms - 89 * DAY_MS, "Model-B", "ok");
        let old = record(3, now_ms - 91 * DAY_MS, "Model-C", "failed");
        write_lines(&path, &[fresh, mid]);

        let engine = Arc::new(StatsEngine::load(
            Some(path.clone()),
            crate::logger::Logger::new(None),
        ));
        start_persistence(&engine);
        assert_eq!(engine.day_bucket_count(), 2);
        let (_, all) = engine.snapshot_at("all", None, Utc::now());
        assert_eq!(all["totals"]["requests"], 2);

        // Record, der inzwischen über die Retention gealtert ist, trifft ein
        // und wird zunächst auch aggregiert (parity zum bisherigen Verhalten).
        engine.record(&old);
        let (_, all) = engine.snapshot_at("all", None, Utc::now());
        assert_eq!(all["totals"]["requests"], 3);
        engine.flush().await;
        let lines = read_lines(&path);
        assert_eq!(lines.len(), 3);

        // Laufende Wartung entfernt ihn aus Speicher und Datei.
        engine.maintain().await;
        let (_, all) = engine.snapshot_at("all", None, Utc::now());
        assert_eq!(all["totals"]["requests"], 2);
        let lines = read_lines(&path);
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| !l.contains("Model-C")));
        // Keine temporären Dateien zurückgelassen.
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temporäre Dateien: {leftovers:?}");
    }

    /// Kaputte/abgeschnittene Zeilen werden ignoriert und beim Laden
    /// aus der Datei entfernt (Acceptance-Kriterium 3).
    #[test]
    fn load_ignores_corrupt_and_old_lines() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("stats.jsonl");
        let now_ms = Utc::now().timestamp_millis();
        let valid = record(1, now_ms - 60_000, "Model-A", "ok");
        let old = record(2, now_ms - 95 * DAY_MS, "Model-B", "ok");
        let mut content = String::new();
        content.push_str(&serde_json::to_string(&valid).unwrap());
        content.push('\n');
        content.push('\n'); // Leerzeile
        content.push_str("{\"request_id\": 9, \"finished_at\": \"2026-13-45T99:99\n"); // abgeschnitten
        content.push_str("definitiv-kein-json\n");
        content.push_str(&serde_json::to_string(&old).unwrap());
        content.push('\n');
        fs::write(&path, content).unwrap();

        let engine = StatsEngine::load(Some(path.clone()), crate::logger::Logger::new(None));
        let lines = read_lines(&path);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("\"Model-A\""));
        let (_, all) = engine.snapshot_at("all", None, Utc::now());
        assert_eq!(all["totals"]["requests"], 1);
    }

    /// Voller/Closed Queue blockiert den Request-Pfad nie; Verwerfen wird
    /// gezählt (PLAN §10.1: bounded Channel).
    #[test]
    fn persist_queue_is_bounded_and_never_blocks() {
        let engine = StatsEngine::in_memory(crate::logger::Logger::new(None));
        let (tx, _rx) = tokio::sync::mpsc::channel::<StatRecord>(2);
        *lock_stats(&engine.persist_tx) = Some(tx);
        let now_ms = Utc::now().timestamp_millis();
        for i in 0..5i64 {
            engine.record(&record((i + 1) as u64, now_ms - i * 1000, "Model-A", "ok"));
        }
        assert!(engine.persist_dropped() >= 3);

        // Geschlossener Channel: kein Panic, Count steigt.
        let engine2 = StatsEngine::in_memory(crate::logger::Logger::new(None));
        let (tx2, rx2) = tokio::sync::mpsc::channel::<StatRecord>(1);
        drop(rx2);
        *lock_stats(&engine2.persist_tx) = Some(tx2);
        engine2.record(&record(99, now_ms, "Model-A", "ok"));
        assert_eq!(engine2.persist_dropped(), 1);
    }

    /// Shutdown-Flush schreibt alle gepufferten Records nach `stats.jsonl`.
    #[tokio::test]
    async fn flush_persists_buffered_records() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("stats.jsonl");
        let engine = Arc::new(StatsEngine::load(
            Some(path.clone()),
            crate::logger::Logger::new(None),
        ));
        start_persistence(&engine);
        let now_ms = Utc::now().timestamp_millis();
        for i in 0..3i64 {
            engine.record(&record((i + 1) as u64, now_ms - i * 1000, "Model-A", "ok"));
        }
        engine.flush().await;
        assert_eq!(read_lines(&path).len(), 3);
        // Zweiter Flush ist idempotent.
        engine.flush().await;
        assert_eq!(read_lines(&path).len(), 3);
    }

    /// Concurrent Append + Snapshot: keine Panik, keine verlorenen Updates.
    #[tokio::test]
    async fn concurrent_records_and_snapshots_stay_consistent() {
        let engine = Arc::new(in_memory_engine());
        const TASKS: usize = 8;
        const PER_TASK: u64 = 125;
        let mut writers = Vec::new();
        for t in 0..TASKS {
            let engine = engine.clone();
            writers.push(tokio::spawn(async move {
                for i in 0..PER_TASK {
                    let id = t as u64 * PER_TASK + i + 1;
                    let model = if id.is_multiple_of(2) {
                        "Model-A"
                    } else {
                        "Model-B"
                    };
                    let outcome = if id.is_multiple_of(7) { "failed" } else { "ok" };
                    engine.record(&record(id, Utc::now().timestamp_millis(), model, outcome));
                }
            }));
        }
        let mut snapshots = Vec::new();
        for _ in 0..4 {
            let engine = engine.clone();
            snapshots.push(tokio::spawn(async move {
                let mut last = Value::Null;
                for _ in 0..50 {
                    let (session, _) = engine.snapshot("session");
                    last = session;
                    tokio::task::yield_now().await;
                }
                last
            }));
        }
        for writer in writers {
            writer.await.unwrap();
        }
        for snapshot in snapshots {
            snapshot.await.unwrap();
        }
        let (session, _) = engine.snapshot("session");
        let total = (TASKS as u64) * PER_TASK;
        assert_eq!(session["totals"]["requests"], total);
    }

    /// Prefill-Rate pro Modell: Session bevorzugt, Fallback auf Rollups,
    /// `None` ohne Messdaten (keine erfundene Rate für die Statusseite).
    #[test]
    fn prefill_rate_prefers_session_then_daily_rollups() {
        let now_ms = Utc::now().timestamp_millis();
        let mut session_rec = record(1, now_ms - 60_000, "Model-A", "ok");
        session_rec.prefill_tokens = Some(2000.0);
        session_rec.prefill_tok_per_sec = Some(1000.0);
        let mut other = record(2, now_ms - 60_000, "Model-B", "ok");
        other.prefill_tokens = Some(100.0);
        other.prefill_tok_per_sec = Some(500.0);

        let engine = in_memory_engine();
        assert_eq!(engine.prefill_rate_for_model("Model-A"), None);
        engine.record(&session_rec);
        engine.record(&other);
        assert_eq!(engine.prefill_rate_for_model("Model-A"), Some(1000.0));
        assert_eq!(engine.prefill_rate_for_model("Model-B"), Some(500.0));
        assert_eq!(engine.prefill_rate_for_model("Model-C"), None);

        // Aus einem geladenen Rollup (ohne Session) wird die Rate abgeleitet.
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("stats.jsonl");
        write_lines(&path, &[session_rec]);
        let loaded = StatsEngine::load(Some(path), crate::logger::Logger::new(None));
        assert_eq!(loaded.prefill_rate_for_model("Model-A"), Some(1000.0));
    }

    /// Speicher bleibt über 400 Tage Historie begrenzt (Acceptance-Kriterium 4).
    #[test]
    fn memory_stays_bounded_for_long_histories() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("stats.jsonl");
        let now_ms = Utc::now().timestamp_millis();
        let records: Vec<StatRecord> = (1..=400i64)
            .map(|d| {
                record(
                    d as u64,
                    now_ms - d * DAY_MS,
                    if d % 2 == 0 { "Model-A" } else { "Model-B" },
                    "ok",
                )
            })
            .collect();
        write_lines(&path, &records);

        let engine = StatsEngine::load(Some(path.clone()), crate::logger::Logger::new(None));
        let buckets = engine.day_bucket_count();
        assert!(buckets <= 91, "zu viele Tages-Buckets: {buckets}");
        assert!(buckets >= 80, "verdächtig wenige Tages-Buckets: {buckets}");
        let (_, all) = engine.snapshot_at("all", None, Utc::now());
        assert!(all["totals"]["requests"].as_u64().unwrap() <= 91);
    }

    /// Grobe Soak-Prüfung (manuell: `cargo test --release -- --ignored
    /// --nocapture`): Snapshot-Lazität hängt von Buckets ab, nicht von der
    /// Gesamtnutzeranzahl.
    #[test]
    #[ignore = "Benchmark: manuell ausführen (siehe Kommentar)"]
    fn soak_snapshot_latency_is_independent_of_record_count() {
        let engine = in_memory_engine();
        let now_ms = Utc::now().timestamp_millis();
        const COUNT: i64 = 200_000;
        let started = Instant::now();
        for i in 0..COUNT {
            // Verteilung der letzten ~90 Tage in Stunden-Buckets.
            let ts = now_ms - (i % (90 * 24)) * 3_600_000;
            let model = if i % 2 == 0 { "Model-A" } else { "Model-B" };
            engine.record(&record(i as u64 + 1, ts, model, "ok"));
        }
        let ingest = started.elapsed();
        let snap_started = Instant::now();
        let (session, overall) = engine.snapshot("all");
        let snapshot = snap_started.elapsed();
        println!(
            "Ingest {COUNT} Records: {ingest:?}, Snapshot 'all': {snapshot:?}, Tages-Buckets: {}",
            engine.day_bucket_count()
        );
        assert_eq!(session["totals"]["requests"].as_u64(), Some(COUNT as u64));
        assert_eq!(overall["totals"]["requests"].as_u64(), Some(COUNT as u64));
        assert!(engine.day_bucket_count() <= 91);
        assert!(
            snapshot < Duration::from_secs(1),
            "Snapshot zu langsam: {snapshot:?}"
        );
    }
}

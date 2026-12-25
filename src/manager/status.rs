use super::Manager;
use super::state::{ActiveRequest, Local, MetricsPatch, Phase, RouterState};
use crate::splash_output::{self, SplashEvent, SplashLine};
use crate::stats::{StatRecord, now_iso};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

impl Manager {
    pub async fn phase(&self) -> Phase {
        self.inner.lock().await.serving.phase()
    }

    pub async fn ready_info(&self) -> (bool, String, Option<String>) {
        let inner = self.inner.lock().await;
        let ready = inner.serving.is_ready() && !inner.lifecycle.is_shutting_down();
        (
            ready,
            inner.serving.phase().as_str().to_string(),
            inner
                .serving
                .current_model()
                .map(|k| self.cfg.models[k].name.clone()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn begin_request(
        &self,
        method: &str,
        path: &str,
        upstream_model: &str,
        model_key: usize,
        client: Option<String>,
        streaming: bool,
        queue_wait_ms: Option<f64>,
        generation: bool,
    ) -> u64 {
        let mut inner = self.inner.lock().await;
        let id = inner.next_request_id;
        inner.next_request_id += 1;
        inner.request_counts.total += 1;
        let model_name = self.cfg.models[model_key].name.clone();
        inner
            .by_model_counts
            .entry(model_name.clone())
            .or_default()
            .total += 1;
        inner.active.insert(
            id,
            ActiveRequest {
                id,
                method: method.to_string(),
                path: path.to_string(),
                model: model_name,
                upstream_model: upstream_model.to_string(),
                client,
                streaming,
                queue_wait_ms,
                generation,
                started_at: now_iso(),
                started_ms: Instant::now(),
                tokens_in: None,
                tokens_out: None,
                cached_tokens: None,
                ttft_ms: None,
                prefill_ms: None,
                decode_ms: None,
                decode_tok_per_sec: None,
                splash_request: None,
                effort: None,
            },
        );
        id
    }

    pub async fn update_metrics(&self, id: u64, patch: MetricsPatch) {
        let mut inner = self.inner.lock().await;
        if let Some(rec) = inner.active.get_mut(&id) {
            if patch.tokens_in.is_some() {
                rec.tokens_in = patch.tokens_in;
            }
            if patch.tokens_out.is_some() {
                rec.tokens_out = patch.tokens_out;
            }
            if patch.cached_tokens.is_some() {
                rec.cached_tokens = patch.cached_tokens;
            }
            if patch.ttft_ms.is_some() {
                rec.ttft_ms = patch.ttft_ms;
            }
            if patch.prefill_ms.is_some() {
                rec.prefill_ms = patch.prefill_ms;
            }
            if patch.decode_ms.is_some() {
                rec.decode_ms = patch.decode_ms;
            }
            if patch.decode_tok_per_sec.is_some() {
                rec.decode_tok_per_sec = patch.decode_tok_per_sec;
            }
            if patch.splash_request.is_some() {
                rec.splash_request = patch.splash_request;
            }
            if patch.effort.is_some() {
                rec.effort = patch.effort.clone();
            }
        }
    }

    pub async fn finish_request(
        &self,
        id: u64,
        status_code: Option<u16>,
        outcome_kind: &str,
        error_code: Option<String>,
        error_message: Option<String>,
    ) {
        let (record, stats_record, duration, model_key) = {
            let mut inner = self.inner.lock().await;
            let Some(rec) = inner.active.remove(&id) else {
                return;
            };
            let duration_ms = rec.started_ms.elapsed().as_millis() as f64;
            let finished_at = now_iso();
            let tokens_in = rec.tokens_in;
            let tokens_out = rec.tokens_out;
            let cached = rec.cached_tokens;
            let ttft = rec.ttft_ms;
            let prefill_tokens = tokens_in.map(|t| (t - cached.unwrap_or(0.0)).max(0.0));
            let prefill_tok_per_sec = match (
                prefill_tokens,
                prefill_ttft(prefill_tokens, rec.prefill_ms, ttft),
            ) {
                (Some(pt), Some(ms)) if pt > 0.0 && ms > 0.0 => {
                    Some(((pt / (ms / 1000.0)) * 100.0).round() / 100.0)
                }
                _ => None,
            };
            let mut decode_tok_per_sec = rec.decode_tok_per_sec;
            if decode_tok_per_sec.is_none()
                && let (Some(out), Some(ms)) = (tokens_out, rec.decode_ms)
                && out > 0.0
                && ms > 0.0
            {
                decode_tok_per_sec = Some(((out / (ms / 1000.0)) * 100.0).round() / 100.0);
            }
            let stats_record = StatRecord {
                request_id: id,
                started_at: rec.started_at.clone(),
                finished_at: finished_at.clone(),
                model: rec.model.clone(),
                upstream_model: Some(rec.upstream_model.clone()),
                method: rec.method.clone(),
                path: rec.path.clone(),
                client: rec.client.clone(),
                status_code,
                outcome: outcome_kind.to_string(),
                error_code: error_code.clone(),
                streaming: rec.streaming,
                duration_ms,
                queue_wait_ms: rec.queue_wait_ms,
                tokens_in,
                tokens_out,
                cached_tokens: cached,
                prefill_tokens,
                ttft_ms: ttft,
                prefill_tok_per_sec,
                decode_tok_per_sec,
            };
            inner
                .request_counts
                .finish(outcome_kind, duration_ms, status_code, &finished_at);
            if let Some(c) = inner.by_model_counts.get_mut(&rec.model) {
                c.finish(outcome_kind, duration_ms, status_code, &finished_at);
            }
            if rec.generation && outcome_kind == "ok" {
                let tokens_per_second = decode_tok_per_sec;
                inner.last_generation = Some(json!({
                    "requestId": id,
                    "model": rec.model,
                    "finishedAt": stats_record.finished_at,
                    "durationMs": duration_ms,
                    "tokensIn": tokens_in,
                    "tokensOut": tokens_out,
                    "inputTokens": tokens_in,
                    "outputTokens": tokens_out,
                    "cachedTokens": cached,
                    "ttftMs": ttft,
                    "tokensPerSecond": tokens_per_second,
                }));
            }
            let model_key = rec.model.clone();
            (rec, stats_record, duration_ms, model_key)
        };
        // Übergabe an die dedizierte Statistik-Komponente: kurze separate
        // Lock, keine Dateisystem-I/O auf dem Request-Pfad; die Persistenz
        // übernimmt der Hintergrund-Writer (volle Queue verwirft mit Warnung).
        self.stats.record(&stats_record);
        let mut fields = Map::new();
        fields.insert("requestId".into(), json!(id));
        fields.insert("model".into(), json!(model_key));
        fields.insert("method".into(), json!(record.method));
        fields.insert("path".into(), json!(record.path));
        fields.insert("statusCode".into(), json!(stats_record.status_code));
        fields.insert("outcome".into(), json!(outcome_kind));
        fields.insert("errorCode".into(), json!(error_code));
        fields.insert("durationMs".into(), json!(duration));
        fields.insert("queueWaitMs".into(), json!(stats_record.queue_wait_ms));
        fields.insert("tokensIn".into(), json!(stats_record.tokens_in));
        fields.insert("tokensOut".into(), json!(stats_record.tokens_out));
        fields.insert("cachedTokens".into(), json!(stats_record.cached_tokens));
        fields.insert("ttftMs".into(), json!(stats_record.ttft_ms));
        fields.insert(
            "prefillTokPerSec".into(),
            json!(stats_record.prefill_tok_per_sec),
        );
        fields.insert(
            "decodeTokPerSec".into(),
            json!(stats_record.decode_tok_per_sec),
        );
        self.logger.event(
            "info",
            "request.finish",
            &format!(
                "{} {} -> {} ({}, {} ms)",
                record.method,
                record.path,
                model_key,
                stats_record
                    .status_code
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "error".into()),
                duration as u64
            ),
            fields,
        );
        if outcome_kind == "error" {
            let mut f = Map::new();
            f.insert("requestId".into(), json!(id));
            f.insert("model".into(), json!(model_key));
            f.insert("statusCode".into(), json!(stats_record.status_code));
            f.insert("errorCode".into(), json!(error_code));
            f.insert("error".into(), json!(error_message));
            self.logger.warn(
                "request.error",
                &format!(
                    "{} {} -> {}: {}",
                    record.method,
                    record.path,
                    model_key,
                    error_message.unwrap_or_else(|| "error".into())
                ),
                f,
            );
        } else if outcome_kind == "aborted" {
            let mut f = Map::new();
            f.insert("requestId".into(), json!(id));
            f.insert("model".into(), json!(model_key));
            f.insert("durationMs".into(), json!(duration));
            self.logger.warn(
                "request.aborted",
                &format!(
                    "{} {} -> {} abgebrochen",
                    record.method, record.path, model_key
                ),
                f,
            );
        }
    }

    pub async fn splash_log_snapshot(&self, after: u64, limit: usize) -> Value {
        let inner = self.inner.lock().await;
        let log = &inner.splash_log;
        let mut out = Vec::new();
        for entry in &log.lines {
            if entry.seq <= after {
                continue;
            }
            out.push(json!({"seq": entry.seq, "ts": entry.ts, "line": entry.line}));
            if out.len() >= limit {
                break;
            }
        }
        let next_after = out
            .last()
            .and_then(|v| v.get("seq"))
            .and_then(|v| v.as_u64())
            .unwrap_or(after);
        json!({
            "instanceId": log.instance_id,
            "model": log.model,
            "modelId": log.model_id,
            "seq": log.seq,
            "total": log.lines.len(),
            "truncated": log.truncated,
            "droppedLines": log.dropped_lines,
            "after": after,
            "nextAfter": next_after,
            "hasMore": !out.is_empty() && next_after < log.seq,
            "lines": out,
        })
    }

    pub async fn stats_snapshot(&self, range: &str) -> Value {
        let (requests, by_model, last_generation, model_starts) = {
            let inner = self.inner.lock().await;
            let mut by_model = Map::new();
            for (name, counter) in &inner.by_model_counts {
                by_model.insert(name.clone(), counter.to_json());
            }
            let history: Vec<Value> = inner
                .model_history
                .iter()
                .rev()
                .map(|h| {
                    json!({
                        "model": self.cfg.models[h.model_key].name,
                        "upstreamModel": self.cfg.models[h.model_key].id,
                        "startedAt": h.started_at,
                        "readyAt": h.ready_at,
                        "durationMs": h.duration_ms,
                        "outcome": h.outcome,
                        "error": h.error,
                    })
                })
                .collect();
            (
                inner.request_counts.to_json(),
                Value::Object(by_model),
                inner.last_generation.clone(),
                history,
            )
        };
        // Session/Overall werden aus den Inkrement-Rollups der StatsEngine
        // abgeleitet: O(Tage × Modelle), unabhängig von der Gesamtnutzeranzahl
        // und ohne Scan aller Records unter der RouterState-Lock.
        let (session, overall) = self.stats.snapshot(range);
        json!({
            "requests": requests,
            "byModel": by_model,
            "lastGeneration": last_generation,
            "modelStarts": model_starts,
            "session": session,
            "overall": overall,
        })
    }

    pub async fn model_entries(&self, live: Option<&Value>) -> Vec<Value> {
        let inner = self.inner.lock().await;
        let mut configured = HashSet::new();
        let mut out = Vec::new();
        let phase = inner.serving.phase();
        let current_model = inner.serving.current_model();
        let current_error = inner.serving.error().map(str::to_string);
        let current_ready_at = inner.serving.ready_at().map(str::to_string);
        for m in &self.cfg.models {
            configured.insert(m.name.clone());
            configured.insert(m.id.clone());
            for a in &m.aliases {
                configured.insert(a.clone());
            }
            let current = current_model == Some(m.key);
            let missing_locally = inner
                .local(m.key)
                .is_some_and(|local| *local == Local::Missing);
            let last = inner
                .model_history
                .iter()
                .rev()
                .find(|h| h.model_key == m.key);
            let state = if current {
                match phase {
                    Phase::Ready => "ready",
                    Phase::Starting => "starting",
                    Phase::Stopping => "stopping",
                    Phase::Failed => "failed",
                    Phase::Stopped => "not_loaded",
                }
            } else if !missing_locally && last.map(|h| h.outcome == "failed").unwrap_or(false) {
                "failed"
            } else {
                "not_loaded"
            };
            let last_error = if state == "failed" {
                if current {
                    current_error.clone()
                } else {
                    last.and_then(|h| h.error.clone())
                }
            } else {
                None
            };
            let mut entry = json!({
                "id": m.name,
                "object": "model",
                "created": m.created,
                "owned_by": "freeside",
                "name": m.name,
                "upstreamId": m.id,
                "aliases": m.aliases,
                "lora": m.lora(),
                "configured": true,
                "active": current && phase == Phase::Ready,
                "current": current,
                "default": m.key == self.cfg.default_model,
                "state": state,
                "readyAt": if current { current_ready_at.clone() } else { last.and_then(|h| h.ready_at.clone()) },
                "lastError": last_error,
            });
            // Merge live metadata for the loaded model from Splash.
            if current
                && phase == Phase::Ready
                && let Some(live_data) = live.and_then(|v| v.get("data")).and_then(|v| v.as_array())
                && let Some(live_entry) = live_data.iter().find(|e| {
                    e.get("id")
                        .and_then(|v| v.as_str())
                        .map(|id| id == m.name || m.aliases.iter().any(|a| a == id))
                        .unwrap_or(false)
                })
                && let (Some(dst), Some(src)) = (entry.as_object_mut(), live_entry.as_object())
            {
                for (k, v) in src {
                    if k != "id" && k != "object" {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            out.push(entry);
        }
        if let Some(live_data) = live.and_then(|v| v.get("data")).and_then(|v| v.as_array()) {
            for e in live_data {
                if let Some(id) = e.get("id").and_then(|v| v.as_str())
                    && !configured.contains(id)
                {
                    out.push(json!({
                        "id": id,
                        "object": "model",
                        "created": e.get("created").cloned().unwrap_or(json!(0)),
                        "owned_by": e.get("owned_by").cloned().unwrap_or(json!("freeside")),
                        "configured": false,
                        "aliases": [],
                        "lora": null,
                        "active": false,
                        "current": false,
                        "default": false,
                        "state": "ready",
                        "readyAt": null,
                        "lastError": null,
                    }));
                }
            }
        }
        out
    }

    pub async fn model_entries_for_http(&self) -> Vec<Value> {
        let live = self.fetch_upstream_models().await;
        self.model_entries(live.as_ref()).await
    }

    pub async fn fetch_upstream_models(&self) -> Option<Value> {
        let ready = {
            let inner = self.inner.lock().await;
            inner.serving.is_ready()
        };
        if !ready {
            return None;
        }
        let url = format!("http://127.0.0.1:{}/v1/models", self.cfg.splash.port);
        let mut req = self.client.get(url).timeout(Duration::from_millis(1500));
        if let Some(key) = &self.cfg.splash.api_key {
            req = req.bearer_auth(key);
        }
        match req.send().await {
            Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
            _ => None,
        }
    }

    pub async fn upstream_status(&self) -> Option<Value> {
        let ready = {
            let inner = self.inner.lock().await;
            inner.serving.is_ready()
        };
        if !ready {
            return None;
        }
        let url = format!("http://127.0.0.1:{}/status", self.cfg.splash.port);
        let mut req = self.client.get(url).timeout(Duration::from_millis(1500));
        if let Some(key) = &self.cfg.splash.api_key {
            req = req.bearer_auth(key);
        }
        match req.send().await {
            Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
            _ => None,
        }
    }

    pub(super) async fn sample_memory(&self) {
        let ready = {
            let inner = self.inner.lock().await;
            inner.serving.is_ready()
        };
        if !ready {
            return;
        }
        let url = format!("http://127.0.0.1:{}/status", self.cfg.splash.port);
        let mut req = self.client.get(url).timeout(Duration::from_millis(1500));
        if let Some(key) = &self.cfg.splash.api_key {
            req = req.bearer_auth(key);
        }
        let Ok(resp) = req.send().await else { return };
        if !resp.status().is_success() {
            return;
        }
        let Ok(u) = resp.json::<Value>().await else {
            return;
        };
        let model = {
            let inner = self.inner.lock().await;
            inner
                .serving
                .current_model()
                .map(|k| self.cfg.models[k].name.clone())
        };
        let sample = json!({
            "ts": now_iso(),
            "model": model,
            "currentBytes": u.pointer("/memory_actual/current_bytes").and_then(|v| v.as_f64()),
            "peakBytes": u.pointer("/memory_actual/peak_bytes").and_then(|v| v.as_f64()),
            "allocatedBytes": u.pointer("/memory_actual/allocated_bytes").and_then(|v| v.as_f64()),
            "kvActiveBytes": u.pointer("/kv/active_bytes").and_then(|v| v.as_f64()),
            "kvAllocatedBytes": u.pointer("/kv/allocated_bytes").and_then(|v| v.as_f64()),
            "physicalMemoryBytes": u.pointer("/memory_plan/device/physical_memory_bytes").and_then(|v| v.as_f64()),
            "recommendedMaxBytes": u.pointer("/memory_plan/device/recommended_max_working_set_bytes").and_then(|v| v.as_f64()),
            "memoryPressure": u.get("memory_pressure").and_then(|v| v.as_str()),
            "splashFootprintBytes": u.pointer("/memory_governor/host_telemetry/phys_footprint_bytes").and_then(|v| v.as_f64()),
            "host": sample_host_memory(),
        });
        let mut inner = self.inner.lock().await;
        inner.memory_samples.push_back(sample);
        while inner.memory_samples.len() > 600 {
            inner.memory_samples.pop_front();
        }
    }

    pub async fn status_snapshot(&self, range: &str) -> Value {
        let phase;
        let current_model;
        let last_model;
        let pid;
        let error;
        let started_at;
        let ready_at;
        let last_switch_ms;
        let pending_switch;
        let shutting_down;
        let active_json: Vec<Value>;
        let queue_json: Vec<Value>;
        let active_count: usize;
        let memory_samples: Vec<Value>;
        let downloads: Vec<Value>;
        let loading_progress: Option<Value>;
        let availability_json: Vec<Value>;
        {
            let inner = self.inner.lock().await;
            let now = Instant::now();
            active_json = inner
                .active
                .values()
                .map(|r| {
                    json!({
                        "id": r.id,
                        "splashRequest": r.splash_request,
                        "method": r.method,
                        "path": r.path,
                        "model": r.model,
                        "upstreamModel": r.upstream_model,
                        "client": r.client,
                        "startedAt": r.started_at,
                        "durationMs": now.duration_since(r.started_ms).as_millis() as u64,
                        "tokensIn": r.tokens_in,
                        "cachedTokens": r.cached_tokens,
                        "effort": r.effort,
                    })
                })
                .collect();
            active_count = inner.active.len();
            let queue = self.queue.lock().await;
            let mut groups: BTreeMap<String, (u64, u64)> = BTreeMap::new();
            let qnow = Instant::now();
            for w in queue.iter() {
                if w.tx.is_closed() {
                    continue;
                }
                let name = self.cfg.models[w.model].name.clone();
                let e = groups.entry(name).or_insert((0, 0));
                e.0 += 1;
                e.1 =
                    e.1.max(qnow.duration_since(w.created_at).as_millis() as u64);
            }
            queue_json = groups
                .into_iter()
                .map(|(model, (count, oldest))| json!({"model": model, "count": count, "oldestWaitMs": oldest}))
                .collect();
            phase = inner.serving.phase();
            current_model = inner.serving.current_model();
            last_model = inner.last_model;
            pid = inner.serving.pid();
            error = inner.serving.error().map(str::to_string);
            started_at = inner.serving.started_at().map(str::to_string);
            ready_at = inner.serving.ready_at().map(str::to_string);
            last_switch_ms = inner.last_switch_ms;
            pending_switch = inner.pending_switch;
            shutting_down = inner.lifecycle.is_shutting_down();
            memory_samples = inner.memory_samples.iter().cloned().collect();
            downloads = inner.downloads.values().cloned().collect();
            loading_progress = inner.loading_progress.clone();
            availability_json = (0..self.cfg.models.len())
                .map(|k| inner.model_availability_json(k))
                .collect();
        }
        let recent_output: Vec<Value> = {
            let log = self.splash_log_snapshot(0, 50).await;
            log.get("lines")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default()
        };
        let current_name = current_model.map(|k| self.cfg.models[k].name.clone());
        let last_name = last_model.map(|k| self.cfg.models[k].name.clone());
        let upstream_model_id = current_model.map(|k| self.cfg.models[k].id.clone());
        let default_name = self.cfg.models[self.cfg.default_model].name.clone();
        let loading = loading_progress.map(|mut l| {
            if let Some(obj) = l.as_object_mut() {
                obj.insert("model".into(), json!(current_name));
                obj.insert("upstreamModel".into(), json!(upstream_model_id));
            }
            l
        });
        let queued_requests: u64 = queue_json
            .iter()
            .filter_map(|q| q.get("count").and_then(|v| v.as_u64()))
            .sum();
        let memory = json!({
            "intervalMs": 3000,
            "maxSamples": 600,
            "samples": memory_samples,
        });
        let live = self.fetch_upstream_models().await;
        let models = self.model_entries(live.as_ref()).await;
        let cfg = &self.cfg;
        let status_models: Vec<Value> = models
            .iter()
            .map(|m| {
                let name = m.get("name").cloned().unwrap_or_else(|| m.get("id").cloned().unwrap_or(Value::Null));
                let availability = name
                    .as_str()
                    .and_then(|n| cfg.resolve(n))
                    .and_then(|k| availability_json.get(k))
                    .cloned()
                    .unwrap_or_else(|| json!({"state": "unknown", "localAvailable": false}));
                json!({
                    "name": name,
                    "id": m.get("upstreamId").cloned().unwrap_or_else(|| m.get("id").cloned().unwrap_or(Value::Null)),
                    "aliases": m.get("aliases").cloned().unwrap_or(json!([])),
                    "lora": m.get("lora").cloned().unwrap_or(Value::Null),
                    "active": m.get("active").cloned().unwrap_or(json!(false)),
                    "current": m.get("current").cloned().unwrap_or(json!(false)),
                    "default": m.get("default").cloned().unwrap_or(json!(false)),
                    "configured": m.get("configured").cloned().unwrap_or(json!(true)),
                    "state": m.get("state").cloned().unwrap_or(json!("not_loaded")),
                    "readyAt": m.get("readyAt").cloned().unwrap_or(Value::Null),
                    "lastError": m.get("lastError").cloned().unwrap_or(Value::Null),
                    "availability": availability,
                })
            })
            .collect();
        let stats = self.stats_snapshot(range).await;
        let upstream = self.upstream_status().await;
        let uptime_ms = self.proxy_started_instant.elapsed().as_millis() as u64;
        let pending_switch_name = pending_switch.map(|k| self.cfg.models[k].name.clone());
        let proxy = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "listen": format!("{}:{}", self.cfg.listen.host, self.cfg.listen.port),
            "phase": phase.as_str(),
            "model": current_name.clone(),
            "currentModel": current_name,
            "lastModel": last_name,
            "upstreamModel": upstream_model_id,
            "defaultModel": default_name,
            "pid": pid,
            "error": error,
            "startedAt": started_at,
            "readyAt": ready_at,
            "lastSwitchMs": last_switch_ms,
            "pendingSwitch": pending_switch_name,
            "switching": pending_switch_name.is_some(),
            "shuttingDown": shutting_down,
            "activeRequests": active_count,
            "queuedRequests": queued_requests,
            "active": active_json,
            "queued": queue_json,
            "downloads": downloads,
            "loading": loading,
            "recentOutput": recent_output,
            "proxyStartedAt": self.proxy_started_at,
            "uptimeMs": uptime_ms,
            "models": status_models,
            "memory": memory,
            "stats": stats,
        });
        json!({
            "proxy": proxy,
            "upstream": upstream,
            "models": models,
            "memory": memory,
            "stats": stats,
            "splashLog": self.splash_log_snapshot(0, 200).await,
        })
    }
}

fn prefill_ttft(
    prefill_tokens: Option<f64>,
    prefill_ms: Option<f64>,
    ttft: Option<f64>,
) -> Option<f64> {
    if let Some(ms) = prefill_ms
        && ms > 0.0
    {
        return Some(ms);
    }
    if prefill_tokens.unwrap_or(0.0) > 0.0 {
        ttft
    } else {
        None
    }
}

fn sample_host_memory() -> Option<Value> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = std::process::Command::new("vm_stat").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let page_size: u64 = text
        .lines()
        .find_map(|l| l.split("page size of").nth(1))
        .and_then(|r| r.split_whitespace().next())
        .and_then(|n| n.parse().ok())?;
    let pages = |label: &str| -> Option<u64> {
        let re = format!("{label}:");
        text.lines().find_map(|l| {
            if l.starts_with(&re) {
                l[re.len()..]
                    .trim()
                    .trim_end_matches('.')
                    .parse::<u64>()
                    .ok()
                    .map(|p| p * page_size)
            } else {
                None
            }
        })
    };
    Some(json!({
        "pageSizeBytes": page_size,
        "wiredBytes": pages("Pages wired down"),
        "activeBytes": pages("Pages active"),
        "inactiveBytes": pages("Pages inactive"),
        "speculativeBytes": pages("Pages speculative"),
        "compressedBytes": pages("Pages occupied by compressor"),
        "freeBytes": pages("Pages free"),
        "purgeableBytes": pages("Pages purgeable"),
        "anonymousBytes": pages("Anonymous pages"),
        "fileBackedBytes": pages("File-backed pages"),
        "compressedStoredBytes": pages("Pages stored in compressor"),
    }))
}

pub(super) fn observe_splash_line(inner: &mut RouterState, line: &str) {
    if let SplashLine::Event(event) = splash_output::classify_line(line) {
        apply_splash_event(inner, &event);
    }
}

pub(super) fn apply_splash_event(inner: &mut RouterState, event: &SplashEvent) {
    match event {
        SplashEvent::WarmingUp { step, total } => {
            inner.loading_progress = Some(json!({
                "stage": "warming_up",
                "step": step,
                "totalSteps": total,
            }));
        }
        SplashEvent::DownloadProgress {
            repo,
            done_bytes,
            total_bytes,
            percent,
        } => {
            let percent = percent.unwrap_or_else(|| {
                if *total_bytes > 0.0 {
                    (done_bytes / total_bytes * 100.0).clamp(0.0, 100.0)
                } else {
                    0.0
                }
            });
            inner.downloads.insert(
                repo.clone(),
                json!({
                    "repo": repo,
                    "state": if percent >= 100.0 { "done" } else { "downloading" },
                    "doneBytes": done_bytes.round(),
                    "totalBytes": total_bytes.round(),
                    "percent": percent,
                    "updatedAt": now_iso(),
                }),
            );
        }
        SplashEvent::Ready => {
            inner.loading_progress = None;
        }
        SplashEvent::Loading { .. } | SplashEvent::MissingModel => {}
    }
}

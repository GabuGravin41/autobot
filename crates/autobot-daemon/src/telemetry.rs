use autobot_protocol::rpc::{MethodMetrics, MetricsSummary, PhaseTimings};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Default)]
struct MethodAgg {
    calls: u64,
    failures: u64,
    fallbacks: u64,
    sum_total_ms: u64,
    max_total_ms: u64,
    sum_dispatch_ms: u64,
    sum_settle_ms: u64,
    sum_verify_ms: u64,
}

#[derive(Debug, Serialize)]
struct TelemetryEvent<'a> {
    ts_ms: u128,
    method: &'a str,
    ok: bool,
    used_fallback: bool,
    vision_capture: bool,
    timings: &'a PhaseTimings,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<&'a str>,
}

pub struct TelemetryStore {
    path: PathBuf,
    inner: Mutex<TelemetryInner>,
}

#[derive(Debug, Default)]
struct TelemetryInner {
    total_calls: u64,
    total_vision_captures: u64,
    total_fallbacks: u64,
    methods: BTreeMap<String, MethodAgg>,
}

impl TelemetryStore {
    pub fn new(path: PathBuf) -> Self {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        Self {
            path,
            inner: Mutex::new(TelemetryInner::default()),
        }
    }

    pub fn record(
        &self,
        method: &str,
        ok: bool,
        used_fallback: bool,
        vision_capture: bool,
        timings: &PhaseTimings,
        note: Option<&str>,
    ) {
        {
            let mut g = self.inner.lock().unwrap();
            g.total_calls += 1;
            if vision_capture {
                g.total_vision_captures += 1;
            }
            if used_fallback {
                g.total_fallbacks += 1;
            }
            let agg = g.methods.entry(method.to_string()).or_default();
            agg.calls += 1;
            if !ok {
                agg.failures += 1;
            }
            if used_fallback {
                agg.fallbacks += 1;
            }
            agg.sum_total_ms += timings.total_ms;
            agg.max_total_ms = agg.max_total_ms.max(timings.total_ms);
            agg.sum_dispatch_ms += timings.dispatch_ms;
            agg.sum_settle_ms += timings.settle_ms;
            agg.sum_verify_ms += timings.verify_ms;
        }

        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let ev = TelemetryEvent {
            ts_ms,
            method,
            ok,
            used_fallback,
            vision_capture,
            timings,
            note,
        };
        if let Ok(line) = serde_json::to_string(&ev) {
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.path) {
                let _ = writeln!(f, "{line}");
            }
        }
    }

    pub fn summary(&self) -> MetricsSummary {
        let g = self.inner.lock().unwrap();
        let methods = g
            .methods
            .iter()
            .map(|(name, agg)| {
                let denom = agg.calls.max(1) as f64;
                MethodMetrics {
                    method: name.clone(),
                    calls: agg.calls,
                    failures: agg.failures,
                    fallbacks: agg.fallbacks,
                    avg_total_ms: (agg.sum_total_ms as f64 / denom * 10.0).round() / 10.0,
                    max_total_ms: agg.max_total_ms,
                    avg_dispatch_ms: (agg.sum_dispatch_ms as f64 / denom * 10.0).round() / 10.0,
                    avg_settle_ms: (agg.sum_settle_ms as f64 / denom * 10.0).round() / 10.0,
                    avg_verify_ms: (agg.sum_verify_ms as f64 / denom * 10.0).round() / 10.0,
                }
            })
            .collect();
        MetricsSummary {
            telemetry_path: self.path.to_string_lossy().into_owned(),
            total_calls: g.total_calls,
            total_vision_captures: g.total_vision_captures,
            total_fallbacks: g.total_fallbacks,
            methods,
        }
    }
}

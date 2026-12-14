use crate::protocol::{DecisionEvent, MetricPoint};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::path::Path;

const MAX_EVENTS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RingTier {
    bucket_secs: i64,
    capacity: usize,
    points: VecDeque<MetricPoint>,
    #[serde(skip)]
    acc_bucket: Option<i64>,
    #[serde(skip)]
    acc_count: u32,
    #[serde(skip)]
    acc_cpu: f64,
    #[serde(skip)]
    acc_mem: f64,
    #[serde(skip)]
    acc_gpu: f64,
    #[serde(skip)]
    acc_pulsed: bool,
}

impl RingTier {
    fn new(bucket_secs: i64, capacity: usize) -> Self {
        Self {
            bucket_secs,
            capacity,
            points: VecDeque::with_capacity(capacity),
            acc_bucket: None,
            acc_count: 0,
            acc_cpu: 0.0,
            acc_mem: 0.0,
            acc_gpu: 0.0,
            acc_pulsed: false,
        }
    }

    fn push(&mut self, pt: MetricPoint) {
        if self.bucket_secs <= 2 {
            self.push_final(pt);
            return;
        }
        let bucket = pt.timestamp_unix - (pt.timestamp_unix % self.bucket_secs);
        match self.acc_bucket {
            None => {
                self.acc_bucket = Some(bucket);
                self.acc_count = 1;
                self.acc_cpu = pt.cpu_pct as f64;
                self.acc_mem = pt.mem_pct as f64;
                self.acc_gpu = pt.gpu_pct as f64;
                self.acc_pulsed = pt.pulsed;
            }
            Some(curr) if curr == bucket => {
                self.acc_count += 1;
                self.acc_cpu += pt.cpu_pct as f64;
                self.acc_mem += pt.mem_pct as f64;
                self.acc_gpu += pt.gpu_pct as f64;
                self.acc_pulsed |= pt.pulsed;
            }
            Some(curr) => {
                self.flush_bucket(curr);
                self.acc_bucket = Some(bucket);
                self.acc_count = 1;
                self.acc_cpu = pt.cpu_pct as f64;
                self.acc_mem = pt.mem_pct as f64;
                self.acc_gpu = pt.gpu_pct as f64;
                self.acc_pulsed = pt.pulsed;
            }
        }
    }

    fn flush_bucket(&mut self, bucket_ts: i64) {
        if self.acc_count == 0 {
            return;
        }
        let n = self.acc_count as f64;
        self.push_final(MetricPoint {
            timestamp_unix: bucket_ts,
            cpu_pct: (self.acc_cpu / n) as f32,
            mem_pct: (self.acc_mem / n) as f32,
            gpu_pct: (self.acc_gpu / n) as f32,
            pulsed: self.acc_pulsed,
        });
    }

    fn push_final(&mut self, pt: MetricPoint) {
        if self.points.len() >= self.capacity {
            self.points.pop_front();
        }
        self.points.push_back(pt);
    }

    fn snapshot_points(&self) -> Vec<MetricPoint> {
        let mut out: Vec<MetricPoint> = self.points.iter().copied().collect();
        if let Some(bucket_ts) = self.acc_bucket
            && self.acc_count > 0
        {
            let n = self.acc_count as f64;
            out.push(MetricPoint {
                timestamp_unix: bucket_ts,
                cpu_pct: (self.acc_cpu / n) as f32,
                mem_pct: (self.acc_mem / n) as f32,
                gpu_pct: (self.acc_gpu / n) as f32,
                pulsed: self.acc_pulsed,
            });
        }
        out
    }
}

/// Multi-resolution in-memory ring buffer (~100 KiB RAM total, zero database required).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryStore {
    tier_15m: RingTier,
    tier_1h: RingTier,
    tier_6h: RingTier,
    tier_24h: RingTier,
    events: VecDeque<DecisionEvent>,
}

impl Default for HistoryStore {
    fn default() -> Self {
        Self {
            tier_15m: RingTier::new(2, 450),
            tier_1h: RingTier::new(10, 360),
            tier_6h: RingTier::new(60, 360),
            tier_24h: RingTier::new(240, 360),
            events: VecDeque::with_capacity(MAX_EVENTS),
        }
    }
}

impl HistoryStore {
    pub fn record_metric(&mut self, pt: MetricPoint) {
        self.tier_15m.push(pt);
        self.tier_1h.push(pt);
        self.tier_6h.push(pt);
        self.tier_24h.push(pt);
    }

    pub fn record_event(&mut self, ev: DecisionEvent) {
        if self.events.len() >= MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(ev);
    }

    pub fn query_window(&self, window_secs: u64) -> Vec<MetricPoint> {
        let raw = if window_secs <= 900 {
            self.tier_15m.snapshot_points()
        } else if window_secs <= 3600 {
            let pts = self.tier_1h.snapshot_points();
            if pts.len() < 12 {
                self.tier_15m.snapshot_points()
            } else {
                pts
            }
        } else if window_secs <= 6 * 3600 {
            let pts = self.tier_6h.snapshot_points();
            if pts.len() < 12 {
                self.tier_1h.snapshot_points()
            } else {
                pts
            }
        } else {
            let pts = self.tier_24h.snapshot_points();
            if pts.len() < 12 {
                self.tier_6h.snapshot_points()
            } else {
                pts
            }
        };

        let Some(latest) = raw.last().map(|p| p.timestamp_unix) else {
            return Vec::new();
        };
        let cutoff = latest - window_secs as i64;
        raw.into_iter()
            .filter(|p| p.timestamp_unix >= cutoff)
            .collect()
    }

    pub fn sparkline_1h(&self, max_points: usize) -> Vec<MetricPoint> {
        let pts = self.query_window(3600);
        downsample(&pts, max_points)
    }

    pub fn recent_events(&self, limit: usize) -> Vec<DecisionEvent> {
        self.events.iter().rev().take(limit).cloned().collect()
    }

    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let data = serde_json::to_vec(self).context("failed to serialize history snapshot")?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, data)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn load_or_default(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
}

pub fn downsample(points: &[MetricPoint], max_points: usize) -> Vec<MetricPoint> {
    if max_points == 0 || points.len() <= max_points {
        return points.to_vec();
    }
    let mut out = Vec::with_capacity(max_points);
    let step = points.len() as f64 / max_points as f64;
    for i in 0..max_points {
        let start = (i as f64 * step).floor() as usize;
        let end = (((i + 1) as f64 * step).ceil() as usize).min(points.len());
        let slice = &points[start..end.max(start + 1)];
        let n = slice.len() as f32;
        let cpu = slice.iter().map(|p| p.cpu_pct).sum::<f32>() / n;
        let mem = slice.iter().map(|p| p.mem_pct).sum::<f32>() / n;
        let gpu = slice.iter().map(|p| p.gpu_pct).sum::<f32>() / n;
        let pulsed = slice.iter().any(|p| p.pulsed);
        out.push(MetricPoint {
            timestamp_unix: slice.last().unwrap().timestamp_unix,
            cpu_pct: cpu,
            mem_pct: mem,
            gpu_pct: gpu,
            pulsed,
        });
    }
    out
}

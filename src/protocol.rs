use crate::config::{CombineMode, GuardMode};
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DaemonState {
    Active,
    IdleWatch,
    AtRisk,
    KeepingWarm,
    Yielding,
    Paused,
}

impl DaemonState {
    pub fn label(&self) -> &'static str {
        match self {
            DaemonState::Active => "ACTIVE",
            DaemonState::IdleWatch => "IDLE WATCH",
            DaemonState::AtRisk => "AT RISK",
            DaemonState::KeepingWarm => "KEEPING WARM",
            DaemonState::Yielding => "YIELDING",
            DaemonState::Paused => "PAUSED",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RiskLevel {
    Safe,
    Watch,
    AtRisk,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuMetrics {
    pub index: u32,
    pub name: String,
    pub util_pct: f64,
    pub vram_used_mib: u64,
    pub vram_total_mib: u64,
    pub temp_c: u32,
    pub power_w: Option<f64>,
    pub power_limit_w: Option<f64>,
    /// Number of compute processes on this GPU excluding tend's own pulse worker.
    pub external_procs: u32,
    pub backend: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemMetrics {
    pub timestamp_unix: i64,
    pub cpu_pct: f64,
    pub cpu_used_cores: f64,
    pub cpu_quota_cores: f64,
    pub cpu_source: String,
    pub mem_pct: f64,
    pub mem_used_bytes: u64,
    pub mem_limit_bytes: u64,
    pub mem_source: String,
    pub gpus: Vec<GpuMetrics>,
}

impl SystemMetrics {
    pub fn max_gpu_util_pct(&self) -> f64 {
        self.gpus
            .iter()
            .map(|g| g.util_pct)
            .fold(0.0_f64, f64::max)
    }

    pub fn total_external_gpu_procs(&self) -> u32 {
        self.gpus.iter().map(|g| g.external_procs).sum()
    }

    pub fn max_gpu_temp_c(&self) -> u32 {
        self.gpus.iter().map(|g| g.temp_c).max().unwrap_or(0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdleAssessment {
    pub is_idle: bool,
    pub cpu_idle: bool,
    pub mem_idle: bool,
    pub gpu_idle: bool,
    pub combine: CombineMode,
    pub cpu_threshold_pct: f64,
    pub mem_threshold_pct: f64,
    pub gpu_threshold_pct: f64,
    pub elapsed_secs: u64,
    pub window_secs: u64,
    pub remaining_secs: u64,
    pub warn_at_secs: u64,
    pub trigger_at_secs: u64,
    pub next_pulse_in_secs: Option<u64>,
    pub risk_level: RiskLevel,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PulseStats {
    pub mode: GuardMode,
    pub total_pulses: u64,
    pub pulses_today: u64,
    pub yields_total: u64,
    pub last_pulse_unix: Option<i64>,
    pub last_pulse_duration_secs: Option<u64>,
    pub last_pulse_result: Option<String>,
    pub active_pulse_kind: Option<String>,
    pub active_pulse_elapsed_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionEvent {
    pub timestamp_unix: i64,
    pub state: DaemonState,
    pub summary: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MetricPoint {
    pub timestamp_unix: i64,
    pub cpu_pct: f32,
    pub mem_pct: f32,
    pub gpu_pct: f32,
    pub pulsed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonSnapshot {
    pub schema_version: u32,
    pub version: String,
    pub hostname: String,
    pub pid: u32,
    pub uptime_secs: u64,
    pub state: DaemonState,
    pub paused_until_unix: Option<i64>,
    pub degraded_reasons: Vec<String>,
    pub metrics: SystemMetrics,
    pub idle: IdleAssessment,
    pub pulse: PulseStats,
    pub sparkline_1h: Vec<MetricPoint>,
    pub recent_events: Vec<DecisionEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryResponse {
    pub window_secs: u64,
    pub points: Vec<MetricPoint>,
    pub cpu_threshold_pct: f64,
    pub mem_threshold_pct: f64,
    pub gpu_threshold_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ClientRequest {
    Ping,
    Status,
    History {
        window_secs: u64,
    },
    Events {
        limit: usize,
    },
    Subscribe,
    Pause {
        duration_secs: Option<u64>,
    },
    Resume,
    SetMode {
        mode: GuardMode,
        persist: bool,
    },
    TriggerPulse,
    ReloadConfig,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Pong {
        version: String,
        pid: u32,
    },
    Ok {
        message: String,
    },
    Error {
        code: String,
        message: String,
    },
    Snapshot(Box<DaemonSnapshot>),
    History(HistoryResponse),
    Events {
        events: Vec<DecisionEvent>,
    },
    Update(Box<DaemonSnapshot>),
}

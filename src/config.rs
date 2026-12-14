use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::Path;
use std::str::FromStr;

pub const CONFIG_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardMode {
    MinimalCpu,
    GpuPulse,
    NotifyOnly,
}

impl GuardMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            GuardMode::MinimalCpu => "minimal_cpu",
            GuardMode::GpuPulse => "gpu_pulse",
            GuardMode::NotifyOnly => "notify_only",
        }
    }

    pub fn next(self) -> Self {
        match self {
            GuardMode::MinimalCpu => GuardMode::GpuPulse,
            GuardMode::GpuPulse => GuardMode::NotifyOnly,
            GuardMode::NotifyOnly => GuardMode::MinimalCpu,
        }
    }
}

impl fmt::Display for GuardMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GuardMode {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "minimal_cpu" | "minimal-cpu" | "cpu" => Ok(GuardMode::MinimalCpu),
            "gpu_pulse" | "gpu-pulse" | "gpu" => Ok(GuardMode::GpuPulse),
            "notify_only" | "notify-only" | "notify" => Ok(GuardMode::NotifyOnly),
            other => bail!(
                "invalid guard mode '{other}'; expected one of: minimal_cpu, gpu_pulse, notify_only"
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CombineMode {
    All,
    Any,
}

impl fmt::Display for CombineMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CombineMode::All => write!(f, "AND"),
            CombineMode::Any => write!(f, "OR"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuBackend {
    Auto,
    Nvml,
    Smi,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PolicyPreset {
    PaiDsw,
    GenericGpu,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub schema_version: u32,
    pub telemetry: TelemetryConfig,
    pub idle_policy: IdlePolicyConfig,
    pub guard: GuardConfig,
    pub notifications: NotificationConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TelemetryConfig {
    pub poll_interval_secs: u64,
    pub idle_poll_interval_secs: u64,
    pub gpu_backend: GpuBackend,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IdlePolicyConfig {
    pub preset: PolicyPreset,
    /// Idle shutdown cutoff window in seconds (PAI DSW default: 480m = 28800s).
    pub window_secs: u64,
    /// Consecutive seconds below thresholds before counting as idle (fast enter).
    pub debounce_secs: u64,
    /// Consecutive seconds of real activity required before resetting idle timer (slow exit).
    /// Prevents short spikes (e.g. a 5-second command) from falsely resetting the watchdog.
    pub active_reset_secs: u64,
    pub combine: CombineMode,
    /// Ratio of idle window at which state transitions to AT_RISK (e.g. 0.60).
    pub warn_at: f64,
    /// Ratio of idle window at which automatic pulse triggers (e.g. 0.65 = 312m / 480m).
    pub trigger_at: f64,
    pub thresholds: ThresholdsConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ThresholdsConfig {
    pub cpu_pct: f64,
    pub mem_pct: f64,
    pub gpu_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GuardConfig {
    /// Active immediately on daemon start (continuous protection until paused or stopped).
    pub mode: GuardMode,
    /// Duration of each keep-warm pulse in seconds.
    pub pulse_duration_secs: u64,
    /// Minimum cooldown between consecutive pulses in seconds.
    pub pulse_cooldown_secs: u64,
    /// Target CPU utilization % (relative to container quota) for minimal_cpu pulse.
    pub cpu_target_util_pct: f64,
    /// Target GPU SM utilization % for gpu_pulse PTX worker.
    pub gpu_target_util_pct: u32,
    /// Yield immediately if any external process uses the GPU.
    pub yield_on_external_gpu_proc: bool,
    /// Yield immediately if GPU temperature exceeds this threshold (Celsius).
    pub yield_on_gpu_temp_c: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NotificationConfig {
    /// Optional webhook URL (prefer TEND_WEBHOOK_URL env var to avoid plaintext secrets on disk).
    pub webhook_url: Option<String>,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            poll_interval_secs: 2,
            idle_poll_interval_secs: 5,
            gpu_backend: GpuBackend::Auto,
        }
    }
}

impl Default for ThresholdsConfig {
    fn default() -> Self {
        Self {
            cpu_pct: 5.0,
            mem_pct: 10.0,
            gpu_pct: 10.0,
        }
    }
}

impl Default for IdlePolicyConfig {
    fn default() -> Self {
        Self {
            preset: PolicyPreset::PaiDsw,
            window_secs: 480 * 60,
            debounce_secs: 30,
            active_reset_secs: 120,
            combine: CombineMode::All,
            warn_at: 0.60,
            trigger_at: 0.65,
            thresholds: ThresholdsConfig::default(),
        }
    }
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            mode: GuardMode::MinimalCpu,
            pulse_duration_secs: 90,
            pulse_cooldown_secs: 120,
            cpu_target_util_pct: 20.0,
            gpu_target_util_pct: 30,
            yield_on_external_gpu_proc: true,
            yield_on_gpu_temp_c: 75,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            telemetry: TelemetryConfig::default(),
            idle_policy: IdlePolicyConfig::default(),
            guard: GuardConfig::default(),
            notifications: NotificationConfig::default(),
        }
    }
}

impl Config {
    pub fn load_or_default(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read config {}", path.display()))?;
        let cfg: Config = toml::from_str(&raw)
            .with_context(|| format!("failed to parse TOML config {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let rendered = self.to_pretty_toml()?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, rendered)
            .with_context(|| format!("failed to write temporary config {}", tmp.display()))?;
        fs::rename(&tmp, path)
            .with_context(|| format!("failed to replace config {}", path.display()))?;
        Ok(())
    }

    pub fn to_pretty_toml(&self) -> Result<String> {
        let header = "# tend configuration\n# Defaults target Aliyun PAI DSW (480m idle, CPU<=5% AND MEM<=10% AND GPU<=10%, minimal_cpu pulse).\n\n";
        let body = toml::to_string_pretty(self).context("failed to serialize config")?;
        Ok(format!("{header}{body}"))
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != CONFIG_SCHEMA_VERSION {
            bail!(
                "unsupported config schema_version {} (expected {})",
                self.schema_version,
                CONFIG_SCHEMA_VERSION
            );
        }
        if self.telemetry.poll_interval_secs == 0 || self.telemetry.poll_interval_secs > 60 {
            bail!("telemetry.poll_interval_secs must be between 1 and 60");
        }
        if self.telemetry.idle_poll_interval_secs < self.telemetry.poll_interval_secs {
            bail!("telemetry.idle_poll_interval_secs must be >= telemetry.poll_interval_secs");
        }
        if self.idle_policy.window_secs < 60 {
            bail!("idle_policy.window_secs must be at least 60 seconds");
        }
        if !(0.05..=0.95).contains(&self.idle_policy.warn_at) {
            bail!("idle_policy.warn_at must be between 0.05 and 0.95");
        }
        if !(0.10..=0.98).contains(&self.idle_policy.trigger_at) {
            bail!("idle_policy.trigger_at must be between 0.10 and 0.98");
        }
        if self.idle_policy.trigger_at < self.idle_policy.warn_at {
            bail!("idle_policy.trigger_at must be >= idle_policy.warn_at");
        }
        for (name, val) in [
            ("cpu_pct", self.idle_policy.thresholds.cpu_pct),
            ("mem_pct", self.idle_policy.thresholds.mem_pct),
            ("gpu_pct", self.idle_policy.thresholds.gpu_pct),
        ] {
            if !(0.0..=100.0).contains(&val) {
                bail!("idle_policy.thresholds.{name} must be within 0..=100");
            }
        }
        if self.guard.pulse_duration_secs < 3 || self.guard.pulse_duration_secs > 600 {
            bail!("guard.pulse_duration_secs must be between 3 and 600 seconds");
        }
        if self.idle_policy.active_reset_secs > 3600 {
            bail!("idle_policy.active_reset_secs must be <= 3600 seconds");
        }
        if !(5.0..=80.0).contains(&self.guard.cpu_target_util_pct) {
            bail!("guard.cpu_target_util_pct must be within 5..=80");
        }
        if !(10..=80).contains(&self.guard.gpu_target_util_pct) {
            bail!("guard.gpu_target_util_pct must be within 10..=80");
        }
        if !(50..=95).contains(&self.guard.yield_on_gpu_temp_c) {
            bail!("guard.yield_on_gpu_temp_c must be within 50..=95");
        }
        Ok(())
    }

    pub fn set_field(&mut self, key: &str, value: &str) -> Result<()> {
        match key.trim() {
            "guard.mode" => self.guard.mode = GuardMode::from_str(value)?,
            "guard.pulse_duration_secs" | "guard.pulse_duration" => {
                self.guard.pulse_duration_secs = parse_duration_secs(value)?;
            }
            "guard.pulse_cooldown_secs" | "guard.pulse_cooldown" => {
                self.guard.pulse_cooldown_secs = parse_duration_secs(value)?;
            }
            "guard.cpu_target_util_pct" => {
                self.guard.cpu_target_util_pct = value.parse().context("invalid float")?;
            }
            "guard.gpu_target_util_pct" => {
                self.guard.gpu_target_util_pct = value.parse().context("invalid integer")?;
            }
            "guard.yield_on_external_gpu_proc" => {
                self.guard.yield_on_external_gpu_proc = value.parse().context("invalid bool")?;
            }
            "guard.yield_on_gpu_temp_c" => {
                self.guard.yield_on_gpu_temp_c = value.parse().context("invalid integer")?;
            }
            "idle_policy.window_secs" | "idle_policy.window" => {
                self.idle_policy.window_secs = parse_duration_secs(value)?;
                self.idle_policy.preset = PolicyPreset::Custom;
            }
            "idle_policy.debounce_secs" | "idle_policy.debounce" => {
                self.idle_policy.debounce_secs = parse_duration_secs(value)?;
            }
            "idle_policy.active_reset_secs" | "idle_policy.active_reset" => {
                self.idle_policy.active_reset_secs = parse_duration_secs(value)?;
            }
            "idle_policy.warn_at" => {
                self.idle_policy.warn_at = value.parse().context("invalid float")?;
            }
            "idle_policy.trigger_at" => {
                self.idle_policy.trigger_at = value.parse().context("invalid float")?;
            }
            "idle_policy.combine" => {
                self.idle_policy.combine = match value.to_ascii_lowercase().as_str() {
                    "all" | "and" => CombineMode::All,
                    "any" | "or" => CombineMode::Any,
                    _ => bail!("expected 'all' (AND) or 'any' (OR)"),
                };
                self.idle_policy.preset = PolicyPreset::Custom;
            }
            "idle_policy.thresholds.cpu_pct" => {
                self.idle_policy.thresholds.cpu_pct = value.parse().context("invalid float")?;
                self.idle_policy.preset = PolicyPreset::Custom;
            }
            "idle_policy.thresholds.mem_pct" => {
                self.idle_policy.thresholds.mem_pct = value.parse().context("invalid float")?;
                self.idle_policy.preset = PolicyPreset::Custom;
            }
            "idle_policy.thresholds.gpu_pct" => {
                self.idle_policy.thresholds.gpu_pct = value.parse().context("invalid float")?;
                self.idle_policy.preset = PolicyPreset::Custom;
            }
            "telemetry.poll_interval_secs" | "telemetry.poll_interval" => {
                self.telemetry.poll_interval_secs = parse_duration_secs(value)?;
            }
            "telemetry.idle_poll_interval_secs" | "telemetry.idle_poll_interval" => {
                self.telemetry.idle_poll_interval_secs = parse_duration_secs(value)?;
            }
            "telemetry.gpu_backend" => {
                self.telemetry.gpu_backend = match value.to_ascii_lowercase().as_str() {
                    "auto" => GpuBackend::Auto,
                    "nvml" => GpuBackend::Nvml,
                    "smi" => GpuBackend::Smi,
                    "disabled" => GpuBackend::Disabled,
                    _ => bail!("expected one of: auto, nvml, smi, disabled"),
                };
            }
            "notifications.webhook_url" => {
                let trimmed = value.trim();
                self.notifications.webhook_url = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                };
            }
            other => bail!("unknown config key '{other}'"),
        }
        self.validate()
    }
}

/// Parse human duration strings such as "30s", "15m", "2h", "1h30m", "480m", or plain seconds "120".
pub fn parse_duration_secs(input: &str) -> Result<u64> {
    let s = input.trim();
    if s.is_empty() {
        bail!("empty duration");
    }
    if let Ok(plain) = s.parse::<u64>() {
        return Ok(plain);
    }

    let mut total: u64 = 0;
    let mut num_buf = String::new();
    let mut matched_any = false;

    for ch in s.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
        } else {
            if num_buf.is_empty() {
                bail!("invalid duration '{input}'");
            }
            let val: u64 = num_buf.parse().context("duration number overflow")?;
            num_buf.clear();
            let mult = match ch {
                's' | 'S' => 1,
                'm' | 'M' => 60,
                'h' | 'H' => 3600,
                'd' | 'D' => 86400,
                _ => bail!("unknown duration unit '{ch}' in '{input}' (use s, m, h, d)"),
            };
            total = total
                .checked_add(val.checked_mul(mult).context("duration overflow")?)
                .context("duration overflow")?;
            matched_any = true;
        }
    }

    if !num_buf.is_empty() || !matched_any {
        bail!("invalid duration '{input}' (examples: 30s, 15m, 2h, 1h30m)");
    }
    Ok(total)
}

/// Format seconds cleanly for terminal display (e.g. "5h 38m", "22m", "45s").
pub fn format_duration_compact(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs}s");
    }
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        if hours > 0 {
            format!("{days}d {hours}h")
        } else {
            format!("{days}d")
        }
    } else if hours > 0 {
        if mins > 0 {
            format!("{hours}h {mins}m")
        } else {
            format!("{hours}h")
        }
    } else {
        let rem_s = secs % 60;
        if mins < 5 && rem_s > 0 {
            format!("{mins}m {rem_s}s")
        } else {
            format!("{mins}m")
        }
    }
}

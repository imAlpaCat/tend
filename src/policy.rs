use crate::config::{CombineMode, Config, GuardMode, format_duration_compact};
use crate::protocol::{
    DaemonState, DecisionEvent, IdleAssessment, PulseStats, RiskLevel, SystemMetrics,
};
use crate::ringbuf::HistoryStore;
use chrono::{TimeZone, Utc};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PulseKind {
    Cpu,
    Gpu,
}

impl PulseKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            PulseKind::Cpu => "minimal_cpu",
            PulseKind::Gpu => "gpu_pulse",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyAction {
    None,
    StartPulse { kind: PulseKind, duration_secs: u64 },
    YieldPulse { reason: String },
}

/// Explicit Finite State Machine driving idle risk assessment and polite auto-pulsing.
/// Continuous protection by default until explicitly paused or stopped (no lease/expiry concept).
pub struct PolicyEngine {
    config: Config,
    state: DaemonState,
    paused_until_unix: Option<i64>,
    below_threshold_secs: u64,
    above_threshold_secs: u64,
    idle_elapsed_secs: u64,
    active_pulse: Option<(PulseKind, i64)>,
    last_pulse_unix: Option<i64>,
    last_pulse_duration_secs: Option<u64>,
    last_pulse_result: Option<String>,
    total_pulses: u64,
    pulses_today: u64,
    pulses_day_ordinal: u32,
    yields_total: u64,
}

impl PolicyEngine {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            state: DaemonState::Active,
            paused_until_unix: None,
            below_threshold_secs: 0,
            above_threshold_secs: 0,
            idle_elapsed_secs: 0,
            active_pulse: None,
            last_pulse_unix: None,
            last_pulse_duration_secs: None,
            last_pulse_result: None,
            total_pulses: 0,
            pulses_today: 0,
            pulses_day_ordinal: 0,
            yields_total: 0,
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn state(&self) -> DaemonState {
        self.state
    }

    pub fn paused_until_unix(&self) -> Option<i64> {
        self.paused_until_unix
    }

    pub fn is_pulsing(&self) -> bool {
        self.active_pulse.is_some()
    }

    pub fn seed_mock_idle(&mut self, idle_secs: u64, now_unix: i64) {
        self.below_threshold_secs = self.config.idle_policy.debounce_secs;
        self.idle_elapsed_secs = idle_secs;
        self.state = if idle_secs >= self.warn_at_secs() {
            DaemonState::AtRisk
        } else {
            DaemonState::IdleWatch
        };
        self.pulses_day_ordinal = day_ordinal(now_unix);
    }

    pub fn advance_mock_idle(&mut self, add_secs: u64, _now_unix: i64) {
        if self.state == DaemonState::Paused {
            return;
        }
        self.below_threshold_secs = self.config.idle_policy.debounce_secs;
        self.idle_elapsed_secs = self
            .idle_elapsed_secs
            .saturating_add(add_secs)
            .min(self.config.idle_policy.window_secs);
    }

    pub fn update_config(&mut self, new_cfg: Config, now_unix: i64, history: &mut HistoryStore) {
        let old_mode = self.config.guard.mode;
        let new_mode = new_cfg.guard.mode;
        self.config = new_cfg;
        if old_mode != new_mode {
            history.record_event(DecisionEvent {
                timestamp_unix: now_unix,
                state: self.state,
                summary: format!("Guard mode switched: {old_mode} -> {new_mode}"),
            });
        } else {
            history.record_event(DecisionEvent {
                timestamp_unix: now_unix,
                state: self.state,
                summary: "Configuration reloaded cleanly".to_string(),
            });
        }
    }

    pub fn pause(&mut self, duration_secs: Option<u64>, now_unix: i64, history: &mut HistoryStore) {
        self.state = DaemonState::Paused;
        self.paused_until_unix = duration_secs.map(|d| now_unix + d as i64);
        self.active_pulse = None;
        let msg = match duration_secs {
            Some(d) => format!(
                "Guard paused for {}; monitoring continues",
                format_duration_compact(d)
            ),
            None => "Guard paused manually; monitoring continues".to_string(),
        };
        history.record_event(DecisionEvent {
            timestamp_unix: now_unix,
            state: DaemonState::Paused,
            summary: msg,
        });
    }

    pub fn resume(&mut self, now_unix: i64, history: &mut HistoryStore) {
        if self.state != DaemonState::Paused {
            return;
        }
        self.paused_until_unix = None;
        self.state = if self.idle_elapsed_secs >= self.warn_at_secs() {
            DaemonState::AtRisk
        } else if self.idle_elapsed_secs > 0 {
            DaemonState::IdleWatch
        } else {
            DaemonState::Active
        };
        history.record_event(DecisionEvent {
            timestamp_unix: now_unix,
            state: self.state,
            summary: "Guard resumed; automatic protection active".to_string(),
        });
    }

    pub fn request_manual_pulse(
        &mut self,
        now_unix: i64,
        history: &mut HistoryStore,
    ) -> Option<u64> {
        let kind = match self.config.guard.mode {
            GuardMode::MinimalCpu => PulseKind::Cpu,
            GuardMode::GpuPulse => PulseKind::Gpu,
            GuardMode::NotifyOnly => {
                history.record_event(DecisionEvent {
                    timestamp_unix: now_unix,
                    state: self.state,
                    summary: "Manual pulse skipped: guard.mode is notify_only".to_string(),
                });
                return None;
            }
        };
        if self.active_pulse.is_some() {
            return None;
        }
        let dur = self.config.guard.pulse_duration_secs;
        self.state = DaemonState::KeepingWarm;
        self.active_pulse = Some((kind.clone(), now_unix));
        history.record_event(DecisionEvent {
            timestamp_unix: now_unix,
            state: DaemonState::KeepingWarm,
            summary: format!("Manual {} pulse started ({dur}s)", kind.as_str()),
        });
        Some(dur)
    }

    pub fn evaluate(
        &mut self,
        metrics: &SystemMetrics,
        dt_secs: u64,
        now_unix: i64,
        history: &mut HistoryStore,
    ) -> PolicyAction {
        self.roll_day_counter(now_unix);

        // Auto-resume timed pause if elapsed.
        if self.state == DaemonState::Paused
            && let Some(until) = self.paused_until_unix
            && now_unix >= until
        {
            self.resume(now_unix, history);
        }

        // If a pulse is currently running, check yield conditions first (Zero-Interference Yield).
        if let Some((ref kind, _started)) = self.active_pulse {
            if let Some(reason) = self.check_yield_condition(metrics, kind) {
                self.state = DaemonState::Yielding;
                return PolicyAction::YieldPulse { reason };
            }
            return PolicyAction::None;
        }

        let (is_idle, _cpu_i, _mem_i, _gpu_i) = self.eval_thresholds(metrics);

        if is_idle {
            self.above_threshold_secs = 0;
            self.below_threshold_secs = self.below_threshold_secs.saturating_add(dt_secs);
            if self.below_threshold_secs >= self.config.idle_policy.debounce_secs {
                let prev_idle = self.idle_elapsed_secs;
                self.idle_elapsed_secs = self
                    .idle_elapsed_secs
                    .saturating_add(dt_secs)
                    .min(self.config.idle_policy.window_secs);

                if self.state != DaemonState::Paused {
                    if prev_idle == 0 {
                        self.state = DaemonState::IdleWatch;
                        history.record_event(DecisionEvent {
                            timestamp_unix: now_unix,
                            state: DaemonState::IdleWatch,
                            summary: format!(
                                "Metrics below idle threshold for {}s; idle timer started",
                                self.config.idle_policy.debounce_secs
                            ),
                        });
                    } else if self.idle_elapsed_secs >= self.warn_at_secs()
                        && self.state == DaemonState::IdleWatch
                    {
                        self.state = DaemonState::AtRisk;
                        history.record_event(DecisionEvent {
                            timestamp_unix: now_unix,
                            state: DaemonState::AtRisk,
                            summary: format!(
                                "Reached {} idle ({} left before cutoff)",
                                format_duration_compact(self.idle_elapsed_secs),
                                format_duration_compact(
                                    self.config
                                        .idle_policy
                                        .window_secs
                                        .saturating_sub(self.idle_elapsed_secs)
                                )
                            ),
                        });
                    }

                    // Trigger polite keep-warm pulse when reaching trigger_at mark.
                    if self.idle_elapsed_secs >= self.trigger_at_secs()
                        && self.cooldown_ready(now_unix)
                        && let Some(kind) = self.desired_pulse_kind()
                    {
                        if let Some(skip_reason) = self.check_yield_condition(metrics, &kind) {
                            history.record_event(DecisionEvent {
                                timestamp_unix: now_unix,
                                state: self.state,
                                summary: format!(
                                    "Skipped pulse due to safety guard: {skip_reason}"
                                ),
                            });
                            return PolicyAction::None;
                        }
                        let duration_secs = self.config.guard.pulse_duration_secs;
                        self.state = DaemonState::KeepingWarm;
                        self.active_pulse = Some((kind.clone(), now_unix));
                        history.record_event(DecisionEvent {
                            timestamp_unix: now_unix,
                            state: DaemonState::KeepingWarm,
                            summary: format!(
                                "Starting {} pulse ({duration_secs}s) at {} idle mark",
                                kind.as_str(),
                                format_duration_compact(self.idle_elapsed_secs)
                            ),
                        });
                        return PolicyAction::StartPulse {
                            kind,
                            duration_secs,
                        };
                    }
                }
            }
        } else if self.idle_elapsed_secs > 0 {
            // Asymmetric conservative debounce: require sustained activity (>= active_reset_secs)
            // before clearing accumulated idle time, so brief spikes (e.g. a 5s command) never
            // cause tend to underestimate the platform's idle timer.
            self.above_threshold_secs = self.above_threshold_secs.saturating_add(dt_secs);
            if self.above_threshold_secs >= self.config.idle_policy.active_reset_secs {
                self.below_threshold_secs = 0;
                self.above_threshold_secs = 0;
                self.idle_elapsed_secs = 0;
                if self.state != DaemonState::Paused {
                    self.state = DaemonState::Active;
                    history.record_event(DecisionEvent {
                        timestamp_unix: now_unix,
                        state: DaemonState::Active,
                        summary: format!(
                            "Sustained workload confirmed for {}s (CPU {:.1}%, MEM {:.1}%, GPU {:.1}%); idle timer reset",
                            self.config.idle_policy.active_reset_secs,
                            metrics.cpu_pct,
                            metrics.mem_pct,
                            metrics.max_gpu_util_pct()
                        ),
                    });
                }
            }
        } else {
            self.below_threshold_secs = 0;
            self.above_threshold_secs = 0;
            if self.state != DaemonState::Paused && self.state != DaemonState::Active {
                self.state = DaemonState::Active;
            }
        }

        PolicyAction::None
    }

    pub fn on_pulse_finished(
        &mut self,
        now_unix: i64,
        elapsed_secs: u64,
        detail: &str,
        history: &mut HistoryStore,
    ) {
        let kind_name = self
            .active_pulse
            .take()
            .map(|(k, _)| k.as_str())
            .unwrap_or("pulse");
        self.roll_day_counter(now_unix);
        self.total_pulses += 1;
        self.pulses_today += 1;
        self.last_pulse_unix = Some(now_unix);
        self.last_pulse_duration_secs = Some(elapsed_secs);
        self.last_pulse_result = Some(detail.to_string());

        let min_effective = (self.config.guard.pulse_duration_secs / 2).max(1);
        let reset_ok = elapsed_secs >= min_effective;
        if reset_ok {
            self.below_threshold_secs = 0;
            self.above_threshold_secs = 0;
            self.idle_elapsed_secs = 0;
            if self.state != DaemonState::Paused {
                self.state = DaemonState::Active;
            }
        } else if self.state != DaemonState::Paused {
            self.state = if self.idle_elapsed_secs >= self.warn_at_secs() {
                DaemonState::AtRisk
            } else if self.idle_elapsed_secs > 0 {
                DaemonState::IdleWatch
            } else {
                DaemonState::Active
            };
        }

        let suffix = if reset_ok {
            "idle window reset"
        } else {
            "ended too early; idle timer preserved"
        };
        history.record_event(DecisionEvent {
            timestamp_unix: now_unix,
            state: self.state,
            summary: format!(
                "Pulse #{} ({kind_name}) finished in {elapsed_secs}s: {detail}; {suffix}",
                self.total_pulses
            ),
        });
    }

    pub fn on_pulse_yielded(&mut self, now_unix: i64, reason: &str, history: &mut HistoryStore) {
        let started = self.active_pulse.take().map(|(_, s)| s).unwrap_or(now_unix);
        let elapsed = (now_unix - started).max(0) as u64;
        self.yields_total += 1;
        self.last_pulse_unix = Some(now_unix);
        self.last_pulse_duration_secs = Some(elapsed);
        self.last_pulse_result = Some(format!("yielded ({reason})"));
        // Preserve idle_elapsed_secs on yield; real sustained workload (>= active_reset_secs)
        // will cleanly reset it, while brief bursts will not cause missed protection.
        if self.state != DaemonState::Paused {
            self.state = if self.idle_elapsed_secs >= self.warn_at_secs() {
                DaemonState::AtRisk
            } else if self.idle_elapsed_secs > 0 {
                DaemonState::IdleWatch
            } else {
                DaemonState::Active
            };
        }
        history.record_event(DecisionEvent {
            timestamp_unix: now_unix,
            state: DaemonState::Yielding,
            summary: format!(
                "Yielded pulse immediately after {elapsed}s ({reason}); idle timer preserved"
            ),
        });
    }

    pub fn on_pulse_failed(&mut self, now_unix: i64, err: &str, history: &mut HistoryStore) {
        self.active_pulse = None;
        self.last_pulse_unix = Some(now_unix);
        self.last_pulse_result = Some(format!("error: {err}"));
        if self.state != DaemonState::Paused {
            self.state = DaemonState::AtRisk;
        }
        history.record_event(DecisionEvent {
            timestamp_unix: now_unix,
            state: self.state,
            summary: format!("Pulse worker failed: {err}"),
        });
    }

    pub fn last_assessment(&self, metrics: &SystemMetrics) -> IdleAssessment {
        let (is_idle, cpu_idle, mem_idle, gpu_idle) = self.eval_thresholds(metrics);
        let window_secs = self.config.idle_policy.window_secs;
        let remaining_secs = window_secs.saturating_sub(self.idle_elapsed_secs);
        let warn_at_secs = self.warn_at_secs();
        let trigger_at_secs = self.trigger_at_secs();

        let next_pulse_in_secs = if self.state == DaemonState::Paused
            || self.config.guard.mode == GuardMode::NotifyOnly
            || self.active_pulse.is_some()
        {
            None
        } else if self.idle_elapsed_secs >= trigger_at_secs {
            Some(0)
        } else if self.idle_elapsed_secs > 0 {
            Some(trigger_at_secs.saturating_sub(self.idle_elapsed_secs))
        } else {
            None
        };

        let ratio = if window_secs > 0 {
            self.idle_elapsed_secs as f64 / window_secs as f64
        } else {
            0.0
        };
        let risk_level = if ratio >= 0.90 {
            RiskLevel::Critical
        } else if self.idle_elapsed_secs >= warn_at_secs {
            RiskLevel::AtRisk
        } else if self.idle_elapsed_secs > 0 {
            RiskLevel::Watch
        } else {
            RiskLevel::Safe
        };

        let reason = match self.state {
            DaemonState::Paused => match self.paused_until_unix {
                Some(until) => {
                    let left = (until - metrics.timestamp_unix).max(0) as u64;
                    format!(
                        "Guard paused (auto-resumes in {}). Monitoring continues.",
                        format_duration_compact(left)
                    )
                }
                None => {
                    "Guard paused manually. Monitoring continues; run 'tend resume' to re-enable."
                        .to_string()
                }
            },
            DaemonState::KeepingWarm => format!(
                "Running short {} pulse to reset idle window. Yields immediately on user workload.",
                self.config.guard.mode
            ),
            DaemonState::Yielding => {
                "External workload detected; pulse worker stopped with 0 MiB VRAM left.".to_string()
            }
            DaemonState::Active => {
                "Active workload detected; idle shutdown timer is reset.".to_string()
            }
            DaemonState::IdleWatch | DaemonState::AtRisk => {
                let next_hint = match next_pulse_in_secs {
                    Some(0) => format!("{} pulse ready now.", self.config.guard.mode),
                    Some(secs) => format!(
                        "Next {} pulse in {} (at {} mark).",
                        self.config.guard.mode,
                        format_duration_compact(secs),
                        format_duration_compact(trigger_at_secs)
                    ),
                    None => "Guard mode is notify_only; no automatic pulse will run.".to_string(),
                };
                format!(
                    "Idle for {} ({} before {} cutoff). {}",
                    format_duration_compact(self.idle_elapsed_secs),
                    format_duration_compact(remaining_secs),
                    format_duration_compact(window_secs),
                    next_hint
                )
            }
        };

        IdleAssessment {
            is_idle,
            cpu_idle,
            mem_idle,
            gpu_idle,
            combine: self.config.idle_policy.combine,
            cpu_threshold_pct: self.config.idle_policy.thresholds.cpu_pct,
            mem_threshold_pct: self.config.idle_policy.thresholds.mem_pct,
            gpu_threshold_pct: self.config.idle_policy.thresholds.gpu_pct,
            elapsed_secs: self.idle_elapsed_secs,
            window_secs,
            remaining_secs,
            warn_at_secs,
            trigger_at_secs,
            next_pulse_in_secs,
            risk_level,
            reason,
        }
    }

    pub fn pulse_stats(&self, now_unix: i64) -> PulseStats {
        let (active_kind, active_elapsed) = match &self.active_pulse {
            Some((k, started)) => (
                Some(k.as_str().to_string()),
                Some((now_unix - *started).max(0) as u64),
            ),
            None => (None, None),
        };
        PulseStats {
            mode: self.config.guard.mode,
            total_pulses: self.total_pulses,
            pulses_today: self.pulses_today,
            yields_total: self.yields_total,
            last_pulse_unix: self.last_pulse_unix,
            last_pulse_duration_secs: self.last_pulse_duration_secs,
            last_pulse_result: self.last_pulse_result.clone(),
            active_pulse_kind: active_kind,
            active_pulse_elapsed_secs: active_elapsed,
        }
    }

    fn eval_thresholds(&self, m: &SystemMetrics) -> (bool, bool, bool, bool) {
        let t = &self.config.idle_policy.thresholds;
        let cpu_idle = m.cpu_pct <= t.cpu_pct;
        let mem_idle = m.mem_pct <= t.mem_pct;
        let gpu_idle = if m.gpus.is_empty() {
            true
        } else {
            m.max_gpu_util_pct() <= t.gpu_pct
        };
        let is_idle = match self.config.idle_policy.combine {
            CombineMode::All => cpu_idle && mem_idle && gpu_idle,
            CombineMode::Any => cpu_idle || mem_idle || gpu_idle,
        };
        (is_idle, cpu_idle, mem_idle, gpu_idle)
    }

    fn check_yield_condition(&self, m: &SystemMetrics, kind: &PulseKind) -> Option<String> {
        if self.config.guard.yield_on_external_gpu_proc && m.total_external_gpu_procs() > 0 {
            return Some(format!(
                "{} external GPU process(es) active",
                m.total_external_gpu_procs()
            ));
        }
        if !m.gpus.is_empty() && m.max_gpu_temp_c() >= self.config.guard.yield_on_gpu_temp_c {
            return Some(format!(
                "GPU temperature {}°C >= limit {}°C",
                m.max_gpu_temp_c(),
                self.config.guard.yield_on_gpu_temp_c
            ));
        }
        // If running a CPU pulse and external GPU compute suddenly ramps up, yield immediately.
        if *kind == PulseKind::Cpu
            && !m.gpus.is_empty()
            && m.max_gpu_util_pct() > self.config.idle_policy.thresholds.gpu_pct
        {
            return Some(format!(
                "GPU utilization rose to {:.1}%",
                m.max_gpu_util_pct()
            ));
        }
        None
    }

    fn desired_pulse_kind(&self) -> Option<PulseKind> {
        match self.config.guard.mode {
            GuardMode::MinimalCpu => Some(PulseKind::Cpu),
            GuardMode::GpuPulse => Some(PulseKind::Gpu),
            GuardMode::NotifyOnly => None,
        }
    }

    fn warn_at_secs(&self) -> u64 {
        ((self.config.idle_policy.window_secs as f64) * self.config.idle_policy.warn_at).round()
            as u64
    }

    fn trigger_at_secs(&self) -> u64 {
        ((self.config.idle_policy.window_secs as f64) * self.config.idle_policy.trigger_at).round()
            as u64
    }

    fn cooldown_ready(&self, now_unix: i64) -> bool {
        match self.last_pulse_unix {
            None => true,
            Some(last) => (now_unix - last) >= self.config.guard.pulse_cooldown_secs as i64,
        }
    }

    fn roll_day_counter(&mut self, now_unix: i64) {
        let ord = day_ordinal(now_unix);
        if self.pulses_day_ordinal != ord {
            self.pulses_day_ordinal = ord;
            self.pulses_today = 0;
        }
    }
}

fn day_ordinal(unix_ts: i64) -> u32 {
    Utc.timestamp_opt(unix_ts, 0)
        .single()
        .map(|dt| dt.format("%Y%j").to_string().parse().unwrap_or(0))
        .unwrap_or(0)
}

use crate::config::{Config, GuardMode};
use crate::policy::{PolicyAction, PolicyEngine};
use crate::protocol::{
    DaemonSnapshot, DaemonState, DecisionEvent, GpuMetrics, MetricPoint, SystemMetrics,
};
use crate::ringbuf::HistoryStore;
use chrono::Utc;

/// Interactive deterministic simulation driver for `tend --mock`.
/// Lets developers inspect Editorial Calm TUI states, pulsing, yielding, and 24h charts without a real GPU.
pub struct MockSimulator {
    pub config: Config,
    pub engine: PolicyEngine,
    pub history: HistoryStore,
    pub sim_now: i64,
    pub started_at: i64,
    pub user_busy: bool,
    pub tick_count: u64,
    pub active_pulse_remaining: u64,
}

impl MockSimulator {
    pub fn new(config: Config) -> Self {
        let now = Utc::now().timestamp();
        let mut history = HistoryStore::default();
        let mut engine = PolicyEngine::new(config.clone());

        // Seed 60 minutes of realistic historical points so charts look alive immediately.
        let seed_points = 180;
        let step = 20;
        for i in 0..seed_points {
            let ts = now - (seed_points - i) * step;
            let (cpu, mem, gpu, pulsed) = if i < 45 {
                // Early training burst
                (
                    36.0 + ((i as f32 * 0.4).sin() * 8.0),
                    44.0 + ((i as f32 * 0.1).cos() * 2.0),
                    82.0 + ((i as f32 * 0.3).sin() * 9.0),
                    false,
                )
            } else if i == 110 {
                // Previous polite pulse
                (14.0, 6.5, 24.0, true)
            } else {
                // Calm idle state
                (
                    1.6 + ((i as f32 * 0.25).sin().abs() * 0.7),
                    6.4 + ((i as f32 * 0.05).cos() * 0.1),
                    0.0,
                    false,
                )
            };
            history.record_metric(MetricPoint {
                timestamp_unix: ts,
                cpu_pct: cpu,
                mem_pct: mem,
                gpu_pct: gpu,
                pulsed,
            });
        }

        // Fast-forward idle elapsed to 142m so the timeline ruler is immediately meaningful.
        engine.seed_mock_idle(142 * 60, now);
        history.record_event(DecisionEvent {
            timestamp_unix: now - 8520,
            state: DaemonState::IdleWatch,
            summary: "All 3 metrics below threshold for 30s; idle timer started".to_string(),
        });
        history.record_event(DecisionEvent {
            timestamp_unix: now - 8550,
            state: DaemonState::Active,
            summary: "External GPU workload finished; VRAM returned to 0 MiB".to_string(),
        });
        history.record_event(DecisionEvent {
            timestamp_unix: now - 1400,
            state: DaemonState::IdleWatch,
            summary: "Mock mode active (press 'w' to toggle workload, 'f' to fast-forward idle)"
                .to_string(),
        });

        Self {
            config,
            engine,
            history,
            sim_now: now,
            started_at: now - 3 * 86400 - 14 * 3600,
            user_busy: false,
            tick_count: 0,
            active_pulse_remaining: 0,
        }
    }

    pub fn step(&mut self, dt_secs: u64) -> DaemonSnapshot {
        self.tick_count += 1;
        self.sim_now += dt_secs as i64;

        let pulsing = self.active_pulse_remaining > 0;
        let pulse_mode = self.config.guard.mode;

        let (cpu_pct, mem_pct, gpu_pct, vram_mib, temp_c, power_w, ext_procs) = if self.user_busy {
            (
                42.0 + ((self.tick_count as f64 * 0.4).sin() * 6.0),
                38.5,
                84.0 + ((self.tick_count as f64 * 0.3).cos() * 5.0),
                14820,
                63,
                312.0,
                1,
            )
        } else if pulsing {
            match pulse_mode {
                GuardMode::MinimalCpu => (
                    self.config.guard.cpu_target_util_pct + 1.2,
                    6.4,
                    0.0,
                    0,
                    34,
                    18.5,
                    0,
                ),
                GuardMode::GpuPulse => (
                    2.4,
                    6.5,
                    self.config.guard.gpu_target_util_pct as f64,
                    48,
                    41,
                    86.0,
                    0,
                ),
                GuardMode::NotifyOnly => (1.8, 6.4, 0.0, 0, 34, 18.0, 0),
            }
        } else {
            (
                1.7 + ((self.tick_count as f64 * 0.5).sin().abs() * 0.5),
                6.4,
                0.0,
                0,
                34,
                18.2,
                0,
            )
        };

        let metrics = SystemMetrics {
            timestamp_unix: self.sim_now,
            cpu_pct,
            cpu_used_cores: cpu_pct / 100.0 * 14.0,
            cpu_quota_cores: 14.0,
            cpu_source: "cgroup v2 (mock)".to_string(),
            mem_pct,
            mem_used_bytes: ((mem_pct / 100.0) * 100.0 * 1024.0 * 1024.0 * 1024.0) as u64,
            mem_limit_bytes: 100 * 1024 * 1024 * 1024,
            mem_source: "cgroup v2 (mock)".to_string(),
            gpus: vec![GpuMetrics {
                index: 0,
                name: "NVIDIA GeForce RTX 4090".to_string(),
                util_pct: gpu_pct,
                vram_used_mib: vram_mib,
                vram_total_mib: 24564,
                temp_c,
                power_w: Some(power_w),
                power_limit_w: Some(450.0),
                external_procs: ext_procs,
                backend: "mock-nvml".to_string(),
            }],
        };

        let action = self
            .engine
            .evaluate(&metrics, dt_secs, self.sim_now, &mut self.history);

        match action {
            PolicyAction::StartPulse {
                kind: _,
                duration_secs,
            } => {
                self.active_pulse_remaining = duration_secs.min(6);
            }
            PolicyAction::YieldPulse { reason } => {
                self.active_pulse_remaining = 0;
                self.engine
                    .on_pulse_yielded(self.sim_now, &reason, &mut self.history);
            }
            PolicyAction::None => {}
        }

        if self.active_pulse_remaining > 0 {
            self.active_pulse_remaining = self.active_pulse_remaining.saturating_sub(dt_secs);
            if self.active_pulse_remaining == 0 {
                self.engine.on_pulse_finished(
                    self.sim_now,
                    self.config.guard.pulse_duration_secs,
                    "completed cleanly (0 MiB VRAM left)",
                    &mut self.history,
                );
            }
        }

        self.history.record_metric(MetricPoint {
            timestamp_unix: self.sim_now,
            cpu_pct: metrics.cpu_pct as f32,
            mem_pct: metrics.mem_pct as f32,
            gpu_pct: metrics.max_gpu_util_pct() as f32,
            pulsed: pulsing,
        });

        self.build_snapshot(metrics)
    }

    pub fn build_snapshot(&self, metrics: SystemMetrics) -> DaemonSnapshot {
        DaemonSnapshot {
            schema_version: crate::protocol::PROTOCOL_VERSION,
            version: env!("CARGO_PKG_VERSION").to_string(),
            hostname: "pai-dsw-4090-mock".to_string(),
            pid: std::process::id(),
            uptime_secs: (self.sim_now - self.started_at).max(0) as u64,
            state: self.engine.state(),
            paused_until_unix: self.engine.paused_until_unix(),
            degraded_reasons: Vec::new(),
            idle: self.engine.last_assessment(&metrics),
            pulse: self.engine.pulse_stats(self.sim_now),
            sparkline_1h: self.history.sparkline_1h(32),
            recent_events: self.history.recent_events(20),
            metrics,
        }
    }

    pub fn toggle_pause(&mut self) {
        if self.engine.state() == DaemonState::Paused {
            self.engine.resume(self.sim_now, &mut self.history);
        } else {
            self.active_pulse_remaining = 0;
            self.engine.pause(None, self.sim_now, &mut self.history);
        }
    }

    pub fn cycle_mode(&mut self) {
        let next = self.config.guard.mode.next();
        self.config.guard.mode = next;
        self.engine
            .update_config(self.config.clone(), self.sim_now, &mut self.history);
    }

    pub fn trigger_manual_pulse(&mut self) {
        if let Some(dur) = self
            .engine
            .request_manual_pulse(self.sim_now, &mut self.history)
        {
            self.active_pulse_remaining = dur.min(6);
        }
    }

    pub fn fast_forward_idle(&mut self) {
        self.user_busy = false;
        self.engine.advance_mock_idle(60 * 60, self.sim_now);
    }
}

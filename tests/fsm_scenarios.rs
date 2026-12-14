use tend::config::{Config, GuardMode};
use tend::policy::{PolicyAction, PolicyEngine, PulseKind};
use tend::protocol::{DaemonState, GpuMetrics, SystemMetrics};
use tend::ringbuf::HistoryStore;

fn make_metrics(
    ts: i64,
    cpu: f64,
    mem: f64,
    gpu: f64,
    ext_procs: u32,
    temp_c: u32,
) -> SystemMetrics {
    SystemMetrics {
        timestamp_unix: ts,
        cpu_pct: cpu,
        cpu_used_cores: cpu / 100.0 * 14.0,
        cpu_quota_cores: 14.0,
        cpu_source: "cgroup v2".to_string(),
        mem_pct: mem,
        mem_used_bytes: (mem * 1e9) as u64,
        mem_limit_bytes: 100_000_000_000,
        mem_source: "cgroup v2".to_string(),
        gpus: vec![GpuMetrics {
            index: 0,
            name: "NVIDIA GeForce RTX 4090".to_string(),
            util_pct: gpu,
            vram_used_mib: if ext_procs > 0 { 12000 } else { 0 },
            vram_total_mib: 24564,
            temp_c,
            power_w: Some(25.0),
            power_limit_w: Some(450.0),
            external_procs: ext_procs,
            backend: "mock".to_string(),
        }],
    }
}

#[test]
fn pai_dsw_default_idle_triggers_minimal_cpu_pulse_and_resets_window() {
    let cfg = Config::default();
    assert_eq!(cfg.guard.mode, GuardMode::MinimalCpu);
    assert_eq!(cfg.idle_policy.window_secs, 480 * 60);
    assert_eq!(cfg.idle_policy.active_reset_secs, 120);
    assert_eq!(cfg.guard.pulse_duration_secs, 90);
    assert!((cfg.guard.cpu_target_util_pct - 20.0).abs() < 1e-6);

    let mut engine = PolicyEngine::new(cfg);
    let mut history = HistoryStore::default();
    let mut ts = 1_700_000_000_i64;

    // 1. Debounce period (30s): should stay ACTIVE before 30s passes.
    let m_idle = make_metrics(ts, 1.5, 6.0, 0.0, 0, 34);
    assert_eq!(
        engine.evaluate(&m_idle, 10, ts, &mut history),
        PolicyAction::None
    );
    assert_eq!(engine.state(), DaemonState::Active);

    ts += 20;
    let m_idle = make_metrics(ts, 1.5, 6.0, 0.0, 0, 34);
    assert_eq!(
        engine.evaluate(&m_idle, 20, ts, &mut history),
        PolicyAction::None
    );
    assert_eq!(engine.state(), DaemonState::IdleWatch);

    // 2. Advance to 60% (288m) -> AT_RISK.
    ts += 288 * 60;
    let m_idle = make_metrics(ts, 1.5, 6.0, 0.0, 0, 34);
    assert_eq!(
        engine.evaluate(&m_idle, 288 * 60, ts, &mut history),
        PolicyAction::None
    );
    assert_eq!(engine.state(), DaemonState::AtRisk);

    // 3. Advance to 65% (312m) -> triggers 90s minimal_cpu pulse automatically.
    ts += 24 * 60;
    let m_idle = make_metrics(ts, 1.5, 6.0, 0.0, 0, 34);
    let act = engine.evaluate(&m_idle, 24 * 60, ts, &mut history);
    assert_eq!(
        act,
        PolicyAction::StartPulse {
            kind: PulseKind::Cpu,
            duration_secs: 90
        }
    );
    assert_eq!(engine.state(), DaemonState::KeepingWarm);

    // 4. Full pulse finishes -> idle timer resets to 0 and state returns to ACTIVE.
    ts += 90;
    engine.on_pulse_finished(ts, 90, "CPU pulse completed cleanly", &mut history);
    assert_eq!(engine.state(), DaemonState::Active);
    let assess = engine.last_assessment(&make_metrics(ts, 1.5, 6.0, 0.0, 0, 34));
    assert_eq!(assess.elapsed_secs, 0);
}

#[test]
fn short_5s_workload_spike_does_not_reset_idle_timer() {
    let cfg = Config::default();
    let mut engine = PolicyEngine::new(cfg);
    let mut history = HistoryStore::default();
    let mut ts = 1_700_000_000_i64;

    // Accumulate 250 minutes of idle time.
    let m_idle = make_metrics(ts, 1.2, 5.0, 0.0, 0, 34);
    engine.evaluate(&m_idle, 30, ts, &mut history);
    ts += 250 * 60;
    engine.evaluate(
        &make_metrics(ts, 1.2, 5.0, 0.0, 0, 34),
        250 * 60,
        ts,
        &mut history,
    );
    let before = engine.last_assessment(&m_idle).elapsed_secs;
    assert!(before >= 250 * 60);

    // User runs a short 5-second command spiking CPU to 35%.
    ts += 5;
    let m_spike = make_metrics(ts, 35.0, 8.0, 0.0, 0, 36);
    assert_eq!(
        engine.evaluate(&m_spike, 5, ts, &mut history),
        PolicyAction::None
    );

    // Idle timer MUST NOT be cleared by a 5-second spike.
    let after_spike = engine.last_assessment(&m_idle).elapsed_secs;
    assert_eq!(after_spike, before);
    assert_eq!(engine.state(), DaemonState::IdleWatch);

    // Returning to idle resumes seamlessly without losing accumulated idle duration.
    ts += 60;
    engine.evaluate(
        &make_metrics(ts, 1.2, 5.0, 0.0, 0, 34),
        60,
        ts,
        &mut history,
    );
    assert_eq!(engine.last_assessment(&m_idle).elapsed_secs, before + 60);
}

#[test]
fn sustained_workload_above_active_reset_secs_resets_idle_timer() {
    let cfg = Config::default(); // active_reset_secs = 120
    let mut engine = PolicyEngine::new(cfg);
    let mut history = HistoryStore::default();
    let mut ts = 1_700_000_000_i64;

    engine.evaluate(
        &make_metrics(ts, 1.0, 5.0, 0.0, 0, 34),
        30,
        ts,
        &mut history,
    );
    ts += 180 * 60;
    engine.evaluate(
        &make_metrics(ts, 1.0, 5.0, 0.0, 0, 34),
        180 * 60,
        ts,
        &mut history,
    );
    assert!(
        engine
            .last_assessment(&make_metrics(ts, 1.0, 5.0, 0.0, 0, 34))
            .elapsed_secs
            >= 180 * 60
    );

    // 60s of activity is still below active_reset_secs (120s): keep conservative idle timer.
    ts += 60;
    engine.evaluate(
        &make_metrics(ts, 40.0, 20.0, 50.0, 1, 55),
        60,
        ts,
        &mut history,
    );
    assert!(
        engine
            .last_assessment(&make_metrics(ts, 1.0, 5.0, 0.0, 0, 34))
            .elapsed_secs
            >= 180 * 60
    );

    // Another 60s (total 120s sustained activity) cleanly resets idle timer to 0.
    ts += 60;
    engine.evaluate(
        &make_metrics(ts, 40.0, 20.0, 50.0, 1, 55),
        60,
        ts,
        &mut history,
    );
    assert_eq!(
        engine
            .last_assessment(&make_metrics(ts, 1.0, 5.0, 0.0, 0, 34))
            .elapsed_secs,
        0
    );
    assert_eq!(engine.state(), DaemonState::Active);
}

#[test]
fn pulse_yields_immediately_and_preserves_idle_timer_when_external_gpu_process_appears() {
    let mut cfg = Config::default();
    cfg.guard.mode = GuardMode::GpuPulse;
    let mut engine = PolicyEngine::new(cfg);
    let mut history = HistoryStore::default();
    let mut ts = 1_700_000_000_i64;

    // Seed accumulated idle time before pulse.
    engine.seed_mock_idle(300 * 60, ts);

    // Trigger manual GPU pulse.
    assert!(engine.request_manual_pulse(ts, &mut history).is_some());
    assert_eq!(engine.state(), DaemonState::KeepingWarm);

    // External training script starts on GPU -> immediate yield.
    ts += 2;
    let m_busy = make_metrics(ts, 10.0, 15.0, 65.0, 1, 58);
    let act = engine.evaluate(&m_busy, 2, ts, &mut history);
    match act {
        PolicyAction::YieldPulse { reason } => {
            assert!(reason.contains("external GPU process"));
            engine.on_pulse_yielded(ts, &reason, &mut history);
        }
        other => panic!("expected YieldPulse, got {other:?}"),
    }
    assert_eq!(engine.pulse_stats(ts).yields_total, 1);
    // Yielding after 2s must preserve accumulated idle time so a brief burst cannot cause missed protection.
    assert_eq!(engine.last_assessment(&m_busy).elapsed_secs, 300 * 60);
    assert_eq!(engine.state(), DaemonState::AtRisk);
}

#[test]
fn pause_blocks_pulses_until_resumed_or_timed_expiry() {
    let mut cfg = Config::default();
    cfg.idle_policy.window_secs = 600;
    cfg.idle_policy.debounce_secs = 10;
    let mut engine = PolicyEngine::new(cfg);
    let mut history = HistoryStore::default();
    let mut ts = 1_700_000_000_i64;

    engine.pause(Some(120), ts, &mut history);
    assert_eq!(engine.state(), DaemonState::Paused);

    // Even past trigger_at, paused state must NOT fire a pulse.
    ts += 60;
    let m_idle = make_metrics(ts, 1.0, 5.0, 0.0, 0, 33);
    assert_eq!(
        engine.evaluate(&m_idle, 500, ts, &mut history),
        PolicyAction::None
    );
    assert_eq!(engine.state(), DaemonState::Paused);

    // Once pause duration (120s) expires, guard auto-resumes and triggers pulse on next idle eval.
    ts += 70;
    let m_idle = make_metrics(ts, 1.0, 5.0, 0.0, 0, 33);
    let act = engine.evaluate(&m_idle, 10, ts, &mut history);
    assert!(matches!(act, PolicyAction::StartPulse { .. }));
}

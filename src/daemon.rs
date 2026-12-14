use crate::collector::HostCollector;
use crate::config::{Config, GpuBackend};
use crate::notify::WebhookDispatcher;
use crate::paths::AppPaths;
use crate::policy::{PolicyAction, PolicyEngine, PulseKind};
use crate::protocol::{
    ClientRequest, DaemonSnapshot, DaemonState, DecisionEvent, HistoryResponse, MetricPoint,
    PROTOCOL_VERSION, ServerMessage, SystemMetrics,
};
use crate::ringbuf::HistoryStore;
use anyhow::{Context, Result, bail};
use chrono::Utc;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, watch};

struct ActivePulseChild {
    child: Child,
    pid: u32,
    kind: PulseKind,
    started_at: Instant,
}

enum DaemonCommand {
    Request {
        req: ClientRequest,
        reply: oneshot::Sender<ServerMessage>,
    },
    ReloadFromSignal,
    ShutdownFromSignal,
}

struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    fn acquire(lock_path: &Path) -> Result<Self> {
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)
            .with_context(|| format!("failed to open lock file {}", lock_path.display()))?;
        let _ = fs::set_permissions(lock_path, fs::Permissions::from_mode(0o600));

        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            bail!("another tend daemon instance is already running");
        }

        let meta = serde_json::json!({
            "pid": std::process::id(),
            "version": env!("CARGO_PKG_VERSION"),
            "started_at": Utc::now().to_rfc3339(),
        });
        file.set_len(0)?;
        use std::io::Seek;
        file.seek(std::io::SeekFrom::Start(0))?;
        writeln!(file, "{meta}")?;
        file.flush()?;
        Ok(Self { _file: file })
    }
}

/// Entrypoint for `tend __daemon`. Runs a lean single-threaded tokio control loop.
pub fn run_daemon(paths: AppPaths) -> Result<()> {
    paths.ensure_dirs()?;
    let _lock = InstanceLock::acquire(&paths.lock_path)?;

    // Safe to remove stale socket after holding exclusive flock.
    if paths.socket_path.exists() {
        let _ = fs::remove_file(&paths.socket_path);
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("failed to initialize daemon single-thread runtime")?;

    let result = rt.block_on(run_daemon_async(paths.clone()));

    let _ = fs::remove_file(&paths.socket_path);
    result
}

async fn run_daemon_async(paths: AppPaths) -> Result<()> {
    let config = Config::load_or_default(&paths.config_file)?;
    let hostname = read_hostname();
    let started_at = Instant::now();
    let pid = std::process::id();

    let mut history = HistoryStore::load_or_default(&paths.snapshot_path);
    let now_unix = Utc::now().timestamp();
    history.record_event(DecisionEvent {
        timestamp_unix: now_unix,
        state: DaemonState::Active,
        summary: format!(
            "Daemon started (PID {pid}, mode: {}, window: {}m)",
            config.guard.mode,
            config.idle_policy.window_secs / 60
        ),
    });

    let mut engine = PolicyEngine::new(config.clone());

    // Dedicated blocking collector thread isolates any NVML driver stalls from the control loop.
    let collector_stop = Arc::new(AtomicBool::new(false));
    let ignore_gpu_pid = Arc::new(AtomicU32::new(0));
    let poll_ms = Arc::new(AtomicU64::new(config.telemetry.poll_interval_secs * 1000));
    let gpu_backend_flag = Arc::new(AtomicU32::new(encode_gpu_backend(
        config.telemetry.gpu_backend,
    )));
    let (metrics_tx, mut metrics_rx) = mpsc::channel::<(SystemMetrics, Vec<String>)>(8);

    let collector_handle = {
        let stop = Arc::clone(&collector_stop);
        let ignore_pid = Arc::clone(&ignore_gpu_pid);
        let poll = Arc::clone(&poll_ms);
        let backend_flag = Arc::clone(&gpu_backend_flag);
        std::thread::Builder::new()
            .name("tend-collector".to_string())
            .spawn(move || {
                let mut collector =
                    HostCollector::new(decode_gpu_backend(backend_flag.load(Ordering::Relaxed)));
                // Warm up CPU diff immediately.
                let _ = collector.sample(None);
                std::thread::sleep(Duration::from_millis(120));

                while !stop.load(Ordering::Relaxed) {
                    collector
                        .set_gpu_backend(decode_gpu_backend(backend_flag.load(Ordering::Relaxed)));
                    let skip = ignore_pid.load(Ordering::Relaxed);
                    let sample = collector.sample(if skip == 0 { None } else { Some(skip) });
                    if metrics_tx.blocking_send(sample).is_err() {
                        break;
                    }
                    let sleep_total = poll.load(Ordering::Relaxed).clamp(200, 60_000);
                    let mut slept = 0;
                    while slept < sleep_total && !stop.load(Ordering::Relaxed) {
                        let step = (sleep_total - slept).min(100);
                        std::thread::sleep(Duration::from_millis(step));
                        slept += step;
                        // React immediately if polling interval shrunk (e.g. pulse started).
                        if poll.load(Ordering::Relaxed) < sleep_total {
                            break;
                        }
                    }
                }
            })
            .context("failed to spawn collector thread")?
    };

    // Wait for initial sample so socket serves valid metrics from millisecond zero.
    let (mut latest_metrics, mut degraded_reasons) = metrics_rx
        .recv()
        .await
        .context("collector exited before first sample")?;

    let initial_snapshot = build_snapshot(
        &hostname,
        pid,
        started_at,
        &engine,
        &history,
        &latest_metrics,
        &degraded_reasons,
    );
    let (snap_tx, snap_rx) = watch::channel(Arc::new(initial_snapshot));

    let listener = UnixListener::bind(&paths.socket_path)
        .with_context(|| format!("failed to bind socket {}", paths.socket_path.display()))?;
    fs::set_permissions(&paths.socket_path, fs::Permissions::from_mode(0o600))?;

    let (cmd_tx, mut cmd_rx) = mpsc::channel::<DaemonCommand>(64);

    // Spawn Unix socket accept loop.
    let accept_cmd_tx = cmd_tx.clone();
    let accept_snap_rx = snap_rx.clone();
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let tx = accept_cmd_tx.clone();
                    let rx = accept_snap_rx.clone();
                    tokio::spawn(handle_client(stream, tx, rx));
                }
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    });

    // Spawn Unix signal handlers (SIGTERM, SIGINT, SIGHUP).
    let sig_tx = cmd_tx.clone();
    tokio::spawn(async move {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        let mut sigint = signal(SignalKind::interrupt()).ok();
        let mut sighup = signal(SignalKind::hangup()).ok();

        loop {
            tokio::select! {
                _ = async {
                    if let Some(s) = sigterm.as_mut() { s.recv().await } else { std::future::pending().await }
                } => {
                    let _ = sig_tx.send(DaemonCommand::ShutdownFromSignal).await;
                    break;
                }
                _ = async {
                    if let Some(s) = sigint.as_mut() { s.recv().await } else { std::future::pending().await }
                } => {
                    let _ = sig_tx.send(DaemonCommand::ShutdownFromSignal).await;
                    break;
                }
                _ = async {
                    if let Some(s) = sighup.as_mut() { s.recv().await } else { std::future::pending().await }
                } => {
                    let _ = sig_tx.send(DaemonCommand::ReloadFromSignal).await;
                }
            }
        }
    });

    let mut active_pulse: Option<ActivePulseChild> = None;
    let mut webhook = WebhookDispatcher::default();
    let mut last_sample_instant = Instant::now();
    let mut last_persist = Instant::now();
    let mut pulse_reap_tick = tokio::time::interval(Duration::from_millis(200));

    let mut shutting_down = false;

    while !shutting_down {
        tokio::select! {
            maybe_sample = metrics_rx.recv() => {
                let Some((metrics, degraded)) = maybe_sample else {
                    break;
                };
                let now_inst = Instant::now();
                let dt_secs = now_inst.duration_since(last_sample_instant).as_secs();
                // Keep sub-second samples during active pulsing from stalling idle time,
                // while advancing idle timer accurately in integer seconds.
                if dt_secs > 0 {
                    last_sample_instant = now_inst;
                }

                latest_metrics = metrics;
                degraded_reasons = degraded;
                let now_unix = latest_metrics.timestamp_unix;

                let prev_state = engine.state();
                let action = engine.evaluate(&latest_metrics, dt_secs, now_unix, &mut history);
                if prev_state != DaemonState::AtRisk && engine.state() == DaemonState::AtRisk {
                    let assess = engine.last_assessment(&latest_metrics);
                    webhook.maybe_notify(
                        &engine.config().notifications,
                        "at_risk",
                        &hostname,
                        &assess.reason,
                    );
                }
                match action {
                    PolicyAction::StartPulse { kind, duration_secs } => {
                        match spawn_pulse_child(&kind, duration_secs, engine.config(), latest_metrics.cpu_quota_cores) {
                            Ok(child) => {
                                ignore_gpu_pid.store(child.pid, Ordering::Relaxed);
                                poll_ms.store(250, Ordering::Relaxed);
                                active_pulse = Some(child);
                            }
                            Err(e) => {
                                let msg = e.to_string();
                                engine.on_pulse_failed(now_unix, &msg, &mut history);
                                webhook.maybe_notify(
                                    &engine.config().notifications,
                                    "pulse_failed",
                                    &hostname,
                                    &format!("Pulse worker failed to start: {msg}"),
                                );
                            }
                        }
                    }
                    PolicyAction::YieldPulse { reason } => {
                        if let Some(mut pulse) = active_pulse.take() {
                            terminate_pulse_child(&mut pulse);
                            ignore_gpu_pid.store(0, Ordering::Relaxed);
                        }
                        engine.on_pulse_yielded(now_unix, &reason, &mut history);
                    }
                    PolicyAction::None => {}
                }

                // Adjust polling cadence: fast (250ms) during pulse, idle_poll during calm idle, normal otherwise.
                let desired_poll_ms = if active_pulse.is_some() {
                    250
                } else if engine.state() == DaemonState::IdleWatch {
                    engine.config().telemetry.idle_poll_interval_secs * 1000
                } else {
                    engine.config().telemetry.poll_interval_secs * 1000
                };
                poll_ms.store(desired_poll_ms, Ordering::Relaxed);

                // Record metric point (throttle to >= 1s intervals during fast 250ms pulse polling).
                if dt_secs > 0 || active_pulse.is_none() {
                    history.record_metric(MetricPoint {
                        timestamp_unix: now_unix,
                        cpu_pct: latest_metrics.cpu_pct as f32,
                        mem_pct: latest_metrics.mem_pct as f32,
                        gpu_pct: latest_metrics.max_gpu_util_pct() as f32,
                        pulsed: active_pulse.is_some(),
                    });
                }

                let snap = build_snapshot(
                    &hostname,
                    pid,
                    started_at,
                    &engine,
                    &history,
                    &latest_metrics,
                    &degraded_reasons,
                );
                let _ = snap_tx.send(Arc::new(snap));

                if last_persist.elapsed() >= Duration::from_secs(60) {
                    let _ = history.save_atomic(&paths.snapshot_path);
                    last_persist = Instant::now();
                }
            }

            _ = pulse_reap_tick.tick() => {
                if let Some(pulse) = active_pulse.as_mut() {
                    match pulse.child.try_wait() {
                        Ok(Some(status)) => {
                            let pulse = active_pulse.take().unwrap();
                            ignore_gpu_pid.store(0, Ordering::Relaxed);
                            let elapsed = pulse.started_at.elapsed().as_secs();
                            let now_unix = Utc::now().timestamp();
                            if status.success() {
                                let detail = match pulse.kind {
                                    PulseKind::Cpu => "CPU pulse completed cleanly",
                                    PulseKind::Gpu => "GPU PTX worker exited (0 MiB VRAM left)",
                                };
                                engine.on_pulse_finished(now_unix, elapsed, detail, &mut history);
                            } else {
                                engine.on_pulse_failed(
                                    now_unix,
                                    &format!("worker exited with status {status}"),
                                    &mut history,
                                );
                            }
                            let snap = build_snapshot(
                                &hostname,
                                pid,
                                started_at,
                                &engine,
                                &history,
                                &latest_metrics,
                                &degraded_reasons,
                            );
                            let _ = snap_tx.send(Arc::new(snap));
                        }
                        Ok(None) => {}
                        Err(e) => {
                            let mut pulse = active_pulse.take().unwrap();
                            terminate_pulse_child(&mut pulse);
                            ignore_gpu_pid.store(0, Ordering::Relaxed);
                            engine.on_pulse_failed(
                                Utc::now().timestamp(),
                                &format!("waitpid error: {e}"),
                                &mut history,
                            );
                        }
                    }
                }
            }

            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    break;
                };
                match cmd {
                    DaemonCommand::ShutdownFromSignal => {
                        shutting_down = true;
                    }
                    DaemonCommand::ReloadFromSignal => {
                        if let Ok(new_cfg) = Config::load_or_default(&paths.config_file) {
                            gpu_backend_flag.store(encode_gpu_backend(new_cfg.telemetry.gpu_backend), Ordering::Relaxed);
                            engine.update_config(new_cfg, Utc::now().timestamp(), &mut history);
                        }
                    }
                    DaemonCommand::Request { req, reply } => {
                        let now_unix = Utc::now().timestamp();
                        let resp = match req {
                            ClientRequest::Ping => ServerMessage::Pong {
                                version: env!("CARGO_PKG_VERSION").to_string(),
                                pid,
                            },
                            ClientRequest::Status => {
                                let snap = build_snapshot(
                                    &hostname,
                                    pid,
                                    started_at,
                                    &engine,
                                    &history,
                                    &latest_metrics,
                                    &degraded_reasons,
                                );
                                ServerMessage::Snapshot(Box::new(snap))
                            }
                            ClientRequest::History { window_secs } => {
                                let pts = history.query_window(window_secs);
                                let t = &engine.config().idle_policy.thresholds;
                                ServerMessage::History(HistoryResponse {
                                    window_secs,
                                    points: pts,
                                    cpu_threshold_pct: t.cpu_pct,
                                    mem_threshold_pct: t.mem_pct,
                                    gpu_threshold_pct: t.gpu_pct,
                                })
                            }
                            ClientRequest::Events { limit } => ServerMessage::Events {
                                events: history.recent_events(limit.clamp(1, 500)),
                            },
                            ClientRequest::Subscribe => ServerMessage::Error {
                                code: "internal".to_string(),
                                message: "subscribe handled directly by connection task".to_string(),
                            },
                            ClientRequest::Pause { duration_secs } => {
                                if let Some(mut pulse) = active_pulse.take() {
                                    terminate_pulse_child(&mut pulse);
                                    ignore_gpu_pid.store(0, Ordering::Relaxed);
                                }
                                engine.pause(duration_secs, now_unix, &mut history);
                                ServerMessage::Ok {
                                    message: "guard paused".to_string(),
                                }
                            }
                            ClientRequest::Resume => {
                                engine.resume(now_unix, &mut history);
                                ServerMessage::Ok {
                                    message: "guard resumed".to_string(),
                                }
                            }
                            ClientRequest::SetMode { mode, persist } => {
                                let mut new_cfg = engine.config().clone();
                                new_cfg.guard.mode = mode;
                                if persist
                                    && let Err(e) = new_cfg.save_atomic(&paths.config_file)
                                {
                                    let _ = reply.send(ServerMessage::Error {
                                        code: "config_save_failed".to_string(),
                                        message: e.to_string(),
                                    });
                                    continue;
                                }
                                if let Some(mut pulse) = active_pulse.take() {
                                    terminate_pulse_child(&mut pulse);
                                    ignore_gpu_pid.store(0, Ordering::Relaxed);
                                }
                                engine.update_config(new_cfg, now_unix, &mut history);
                                ServerMessage::Ok {
                                    message: format!("guard mode set to {mode}"),
                                }
                            }
                            ClientRequest::TriggerPulse => {
                                if active_pulse.is_some() {
                                    ServerMessage::Error {
                                        code: "pulse_active".to_string(),
                                        message: "a pulse is already running".to_string(),
                                    }
                                } else if engine.config().guard.yield_on_external_gpu_proc
                                    && latest_metrics.total_external_gpu_procs() > 0
                                {
                                    ServerMessage::Error {
                                        code: "yield_active".to_string(),
                                        message: "external GPU workload detected; refusing to pulse"
                                            .to_string(),
                                    }
                                } else if let Some(dur) =
                                    engine.request_manual_pulse(now_unix, &mut history)
                                {
                                    let kind = match engine.config().guard.mode {
                                        crate::config::GuardMode::GpuPulse => PulseKind::Gpu,
                                        _ => PulseKind::Cpu,
                                    };
                                    match spawn_pulse_child(
                                        &kind,
                                        dur,
                                        engine.config(),
                                        latest_metrics.cpu_quota_cores,
                                    ) {
                                        Ok(child) => {
                                            ignore_gpu_pid.store(child.pid, Ordering::Relaxed);
                                            poll_ms.store(250, Ordering::Relaxed);
                                            active_pulse = Some(child);
                                            ServerMessage::Ok {
                                                message: format!(
                                                    "started {} pulse ({dur}s)",
                                                    kind.as_str()
                                                ),
                                            }
                                        }
                                        Err(e) => {
                                            engine.on_pulse_failed(now_unix, &e.to_string(), &mut history);
                                            ServerMessage::Error {
                                                code: "pulse_spawn_failed".to_string(),
                                                message: e.to_string(),
                                            }
                                        }
                                    }
                                } else {
                                    ServerMessage::Error {
                                        code: "pulse_disabled".to_string(),
                                        message: "guard.mode is notify_only; switch mode first with 'tend mode minimal_cpu' or 'tend mode gpu_pulse'".to_string(),
                                    }
                                }
                            }
                            ClientRequest::ReloadConfig => {
                                match Config::load_or_default(&paths.config_file) {
                                    Ok(new_cfg) => {
                                        gpu_backend_flag.store(
                                            encode_gpu_backend(new_cfg.telemetry.gpu_backend),
                                            Ordering::Relaxed,
                                        );
                                        engine.update_config(new_cfg, now_unix, &mut history);
                                        ServerMessage::Ok {
                                            message: "configuration reloaded".to_string(),
                                        }
                                    }
                                    Err(e) => ServerMessage::Error {
                                        code: "config_invalid".to_string(),
                                        message: e.to_string(),
                                    },
                                }
                            }
                            ClientRequest::Shutdown => {
                                shutting_down = true;
                                ServerMessage::Ok {
                                    message: "daemon shutting down".to_string(),
                                }
                            }
                        };

                        let _ = reply.send(resp);

                        let snap = build_snapshot(
                            &hostname,
                            pid,
                            started_at,
                            &engine,
                            &history,
                            &latest_metrics,
                            &degraded_reasons,
                        );
                        let _ = snap_tx.send(Arc::new(snap));
                    }
                }
            }
        }
    }

    // Graceful shutdown sequence: yield briefly so Shutdown RPC reply flushes to the client.
    tokio::time::sleep(Duration::from_millis(40)).await;

    if let Some(mut pulse) = active_pulse.take() {
        terminate_pulse_child(&mut pulse);
        ignore_gpu_pid.store(0, Ordering::Relaxed);
    }

    history.record_event(DecisionEvent {
        timestamp_unix: Utc::now().timestamp(),
        state: engine.state(),
        summary: "Daemon stopped cleanly".to_string(),
    });
    let _ = history.save_atomic(&paths.snapshot_path);
    let _ = append_events_snapshot(&paths.events_log_path, &history.recent_events(50));

    collector_stop.store(true, Ordering::Relaxed);
    let _ = collector_handle.join();
    Ok(())
}

async fn handle_client(
    stream: UnixStream,
    cmd_tx: mpsc::Sender<DaemonCommand>,
    mut snap_rx: watch::Receiver<Arc<DaemonSnapshot>>,
) {
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();

    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let req: ClientRequest = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                let err = ServerMessage::Error {
                    code: "bad_request".to_string(),
                    message: format!("invalid JSON request: {e}"),
                };
                if write_msg(&mut writer, &err).await.is_err() {
                    break;
                }
                continue;
            }
        };

        if matches!(req, ClientRequest::Subscribe) {
            let initial = snap_rx.borrow().as_ref().clone();
            if write_msg(&mut writer, &ServerMessage::Update(Box::new(initial)))
                .await
                .is_err()
            {
                break;
            }
            while snap_rx.changed().await.is_ok() {
                let snap = snap_rx.borrow().as_ref().clone();
                if write_msg(&mut writer, &ServerMessage::Update(Box::new(snap)))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            break;
        }

        let (reply_tx, reply_rx) = oneshot::channel();
        if cmd_tx
            .send(DaemonCommand::Request {
                req,
                reply: reply_tx,
            })
            .await
            .is_err()
        {
            break;
        }

        match reply_rx.await {
            Ok(resp) => {
                if write_msg(&mut writer, &resp).await.is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

async fn write_msg<W: AsyncWriteExt + Unpin>(writer: &mut W, msg: &ServerMessage) -> Result<()> {
    let mut payload = serde_json::to_vec(msg)?;
    payload.push(b'\n');
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

fn spawn_pulse_child(
    kind: &PulseKind,
    duration_secs: u64,
    config: &Config,
    quota_cores: f64,
) -> Result<ActivePulseChild> {
    let exe = std::env::current_exe().context("failed to locate current tend binary")?;
    let kind_arg = match kind {
        PulseKind::Cpu => "cpu",
        PulseKind::Gpu => "gpu",
    };

    let child = Command::new(exe)
        .args([
            "__pulse",
            "--kind",
            kind_arg,
            "--duration-secs",
            &duration_secs.to_string(),
            "--cpu-target",
            &format!("{:.2}", config.guard.cpu_target_util_pct),
            "--quota-cores",
            &format!("{:.2}", quota_cores),
            "--gpu-target",
            &config.guard.gpu_target_util_pct.to_string(),
            "--gpu-index",
            "0",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("failed to spawn isolated pulse worker")?;

    let pid = child.id();
    Ok(ActivePulseChild {
        child,
        pid,
        kind: kind.clone(),
        started_at: Instant::now(),
    })
}

fn terminate_pulse_child(pulse: &mut ActivePulseChild) {
    unsafe {
        libc::kill(pulse.pid as libc::pid_t, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        if let Ok(Some(_)) = pulse.child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = pulse.child.kill();
    let _ = pulse.child.wait();
}

fn build_snapshot(
    hostname: &str,
    pid: u32,
    started_at: Instant,
    engine: &PolicyEngine,
    history: &HistoryStore,
    metrics: &SystemMetrics,
    degraded: &[String],
) -> DaemonSnapshot {
    let now_unix = Utc::now().timestamp();
    DaemonSnapshot {
        schema_version: PROTOCOL_VERSION,
        version: env!("CARGO_PKG_VERSION").to_string(),
        hostname: hostname.to_string(),
        pid,
        uptime_secs: started_at.elapsed().as_secs(),
        state: engine.state(),
        paused_until_unix: engine.paused_until_unix(),
        degraded_reasons: degraded.to_vec(),
        idle: engine.last_assessment(metrics),
        pulse: engine.pulse_stats(now_unix),
        sparkline_1h: history.sparkline_1h(32),
        recent_events: history.recent_events(30),
        metrics: metrics.clone(),
    }
}

fn append_events_snapshot(path: &Path, events: &[DecisionEvent]) -> Result<()> {
    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)?;
    for ev in events.iter().rev() {
        writeln!(f, "{}", serde_json::to_string(ev)?)?;
    }
    Ok(())
}

fn read_hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "localhost".to_string())
}

fn encode_gpu_backend(b: GpuBackend) -> u32 {
    match b {
        GpuBackend::Auto => 0,
        GpuBackend::Nvml => 1,
        GpuBackend::Smi => 2,
        GpuBackend::Disabled => 3,
    }
}

fn decode_gpu_backend(v: u32) -> GpuBackend {
    match v {
        1 => GpuBackend::Nvml,
        2 => GpuBackend::Smi,
        3 => GpuBackend::Disabled,
        _ => GpuBackend::Auto,
    }
}

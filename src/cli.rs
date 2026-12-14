use crate::client;
use crate::config::{Config, GuardMode, format_duration_compact, parse_duration_secs};
use crate::daemon;
use crate::doctor::{CheckStatus, run_doctor};
use crate::guard;
use crate::notify::{redact_url, resolve_webhook_url, send_webhook_sync};
use crate::paths::AppPaths;
use crate::protocol::{ClientRequest, DaemonSnapshot, DecisionEvent, RiskLevel, ServerMessage};
use crate::self_ops;
use crate::tui;
use crate::tui::widgets::sparkline_string;
use anyhow::{Result, bail};
use chrono::{Local, TimeZone};
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::{Shell, generate};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::str::FromStr;

#[derive(Parser, Debug)]
#[command(
    name = "tend",
    version,
    about = "Keep your remote GPU workstation warm, visible, and politely alive — without systemd.",
    long_about = None
)]
pub struct Cli {
    /// Disable ANSI color output (also respects NO_COLOR=1).
    #[arg(long, global = true)]
    pub no_color: bool,

    /// Launch interactive TUI with deterministic simulated telemetry (no daemon or GPU required).
    #[arg(long)]
    pub mock: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Start the background daemon without opening the interactive TUI.
    Up {
        /// Optional guard mode override (minimal_cpu | gpu_pulse | notify_only).
        #[arg(long)]
        mode: Option<String>,
        /// Trigger an initial keep-warm pulse immediately to sync the platform idle timer.
        #[arg(long)]
        initial_pulse: bool,
    },
    /// Gracefully stop the background daemon.
    #[command(alias = "down")]
    Stop,
    /// Restart the background daemon cleanly.
    Restart,
    /// Print a concise single-screen status summary (or JSON for scripts).
    Status {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
        /// Plain text without decorative formatting.
        #[arg(long)]
        plain: bool,
        /// Exit with code 4 if state is AT_RISK or degraded.
        #[arg(long)]
        strict: bool,
    },
    /// Display resource utilization history sparklines in the terminal.
    History {
        /// Window duration: 15m, 1h, 6h, or 24h.
        #[arg(long, default_value = "1h")]
        last: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show decision audit events or daemon stderr logs.
    Logs {
        /// Number of recent entries to show.
        #[arg(short = 'n', long, default_value_t = 30)]
        lines: usize,
        /// Show raw daemon stderr log instead of structured decision events.
        #[arg(long)]
        daemon_log: bool,
    },
    /// Pause automatic keep-warm pulsing (monitoring continues).
    Pause {
        /// Optional duration before auto-resuming (e.g. 30m, 2h). Omit to pause indefinitely.
        duration: Option<String>,
    },
    /// Resume automatic keep-warm protection.
    Resume,
    /// Switch guard pulse mode on the fly (minimal_cpu | gpu_pulse | notify_only).
    Mode {
        /// Target mode: minimal_cpu, gpu_pulse, or notify_only.
        mode: String,
        /// Apply in memory only without saving to config.toml.
        #[arg(long)]
        temporary: bool,
    },
    /// Trigger one immediate test pulse (still respects external GPU yield safety).
    Pulse,
    /// View, initialize, validate, or update config.toml.
    Config {
        #[command(subcommand)]
        action: Option<ConfigAction>,
    },
    /// Validate and hot-reload config.toml into the running daemon.
    Reload,
    /// Diagnose container cgroup, NVML, CUDA driver, socket, and config health.
    Doctor,
    /// Test configured webhook alert delivery.
    Notify {
        #[command(subcommand)]
        action: NotifyAction,
    },
    /// Self-update, rollback, or cleanly uninstall tend.
    #[command(name = "self")]
    SelfCmd {
        #[command(subcommand)]
        action: SelfAction,
    },
    /// Generate shell completion script.
    Completion {
        #[arg(value_enum)]
        shell: ShellArg,
    },

    /// Hidden internal daemon entrypoint (spawned detached via setsid).
    #[command(name = "__daemon", hide = true)]
    InternalDaemon,

    /// Hidden internal isolated pulse worker subprocess.
    #[command(name = "__pulse", hide = true)]
    InternalPulse {
        #[arg(long)]
        kind: String,
        #[arg(long)]
        duration_secs: u64,
        #[arg(long, default_value_t = 12.0)]
        cpu_target: f64,
        #[arg(long, default_value_t = 4.0)]
        quota_cores: f64,
        #[arg(long, default_value_t = 25)]
        gpu_target: u32,
        #[arg(long, default_value_t = 0)]
        gpu_index: i32,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigAction {
    /// Print effective configuration as TOML.
    Show,
    /// Print configuration file path.
    Path,
    /// Write default PAI DSW configuration to config.toml.
    Init {
        #[arg(long)]
        force: bool,
    },
    /// Set a single configuration key (e.g. `tend config set guard.mode=gpu_pulse`) and hot-reload.
    Set { assignment: String },
    /// Validate config.toml syntax and bounds.
    Validate,
}

#[derive(Subcommand, Debug)]
pub enum NotifyAction {
    /// Send a test webhook notification using TEND_WEBHOOK_URL or config.toml.
    Test,
}

#[derive(Subcommand, Debug)]
pub enum SelfAction {
    /// Download, verify SHA-256, and atomically update tend from GitHub Releases.
    Update {
        /// Install a specific release tag (e.g. v0.2.0) instead of latest.
        #[arg(long)]
        version: Option<String>,
    },
    /// Restore the previous binary backed up by `tend self update`.
    Rollback,
    /// Stop daemon, remove state/runtime files, and delete the tend binary.
    Uninstall {
        /// Also remove ~/.config/tend configuration directory.
        #[arg(long)]
        purge: bool,
        /// Skip interactive confirmation prompt.
        #[arg(short = 'y', long)]
        yes: bool,
    },
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum ShellArg {
    Bash,
    Zsh,
    Fish,
}

pub fn run() -> ExitCode {
    let cli = Cli::parse();
    match dispatch(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::from(1)
        }
    }
}

fn dispatch(cli: Cli) -> Result<ExitCode> {
    let paths = AppPaths::resolve()?;

    match cli.command {
        Some(Commands::InternalDaemon) => {
            daemon::run_daemon(paths)?;
            return Ok(ExitCode::SUCCESS);
        }
        Some(Commands::InternalPulse {
            kind,
            duration_secs,
            cpu_target,
            quota_cores,
            gpu_target,
            gpu_index,
        }) => {
            guard::run_pulse_worker(
                &kind,
                duration_secs,
                cpu_target,
                quota_cores,
                gpu_target,
                gpu_index,
            )?;
            return Ok(ExitCode::SUCCESS);
        }
        None => {
            if cli.mock {
                let cfg = Config::load_or_default(&paths.config_file).unwrap_or_default();
                tui::run_mock_tui(cfg, cli.no_color)?;
                return Ok(ExitCode::SUCCESS);
            }
            if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
                // Non-interactive pipe: output clean status without spawning TUI.
                return cmd_status(&paths, false, true, false);
            }
            let (_started, _ver, _pid) = client::ensure_daemon_running(&paths)?;
            maybe_prompt_initial_keepwarm(&paths)?;
            if let Some((pid, mode)) = tui::run_live_tui(&paths, cli.no_color)? {
                println!(
                    "Detached. tend daemon is running (PID {pid} · mode: {mode}). Run 'tend' to reattach or 'tend stop' to stop."
                );
            }
            return Ok(ExitCode::SUCCESS);
        }
        Some(Commands::Up {
            mode,
            initial_pulse,
        }) => {
            let (started, ver, pid) = client::ensure_daemon_running(&paths)?;
            if let Some(m) = mode {
                let parsed = GuardMode::from_str(&m)?;
                let _ = client::send_request(
                    &paths,
                    &ClientRequest::SetMode {
                        mode: parsed,
                        persist: false,
                    },
                )?;
            }
            if initial_pulse {
                match client::send_request(&paths, &ClientRequest::TriggerPulse)? {
                    ServerMessage::Ok { message } => println!("Initial keep-warm pulse: {message}"),
                    ServerMessage::Error { message, .. } => {
                        println!("Initial keep-warm pulse skipped: {message}")
                    }
                    _ => {}
                }
                mark_initialized(&paths);
            }
            if started {
                println!(
                    "tend {ver} started in background (PID {pid}). Run 'tend' to open dashboard."
                );
            } else {
                println!("tend {ver} is already running (PID {pid}). Run 'tend' to attach.");
            }
        }
        Some(Commands::Stop) => {
            if client::is_daemon_running(&paths).is_none() {
                println!("tend daemon is not running.");
                return Ok(ExitCode::from(3));
            }
            let _ = client::send_request(&paths, &ClientRequest::Shutdown)?;
            for _ in 0..40 {
                if client::is_daemon_running(&paths).is_none() {
                    println!("tend daemon stopped.");
                    return Ok(ExitCode::SUCCESS);
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            println!("Shutdown signal sent; daemon is exiting.");
        }
        Some(Commands::Restart) => {
            if client::is_daemon_running(&paths).is_some() {
                let _ = client::send_request(&paths, &ClientRequest::Shutdown);
                for _ in 0..40 {
                    if client::is_daemon_running(&paths).is_none() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
            let (_started, ver, pid) = client::ensure_daemon_running(&paths)?;
            println!("tend {ver} restarted (PID {pid}).");
        }
        Some(Commands::Status {
            json,
            plain,
            strict,
        }) => {
            return cmd_status(&paths, json, plain, strict);
        }
        Some(Commands::History { last, json }) => {
            if client::is_daemon_running(&paths).is_none() {
                eprintln!("tend daemon is not running. Start it with 'tend up' or 'tend'.");
                return Ok(ExitCode::from(3));
            }
            let window_secs = parse_duration_secs(&last)?;
            match client::send_request(&paths, &ClientRequest::History { window_secs })? {
                ServerMessage::History(h) => {
                    if json {
                        println!("{}", serde_json::to_string_pretty(&h)?);
                    } else {
                        let cpu: Vec<f32> = h.points.iter().map(|p| p.cpu_pct).collect();
                        let mem: Vec<f32> = h.points.iter().map(|p| p.mem_pct).collect();
                        let gpu: Vec<f32> = h.points.iter().map(|p| p.gpu_pct).collect();
                        println!(
                            "tend history · last {} ({} samples)\n",
                            format_duration_compact(h.window_secs),
                            h.points.len()
                        );
                        println!(
                            "  CPU  {}  limit <= {:.0}%",
                            sparkline_string(&cpu, 40),
                            h.cpu_threshold_pct
                        );
                        println!(
                            "  MEM  {}  limit <= {:.0}%",
                            sparkline_string(&mem, 40),
                            h.mem_threshold_pct
                        );
                        println!(
                            "  GPU  {}  limit <= {:.0}%",
                            sparkline_string(&gpu, 40),
                            h.gpu_threshold_pct
                        );
                    }
                }
                ServerMessage::Error { message, .. } => bail!("{message}"),
                _ => bail!("unexpected response"),
            }
        }
        Some(Commands::Logs { lines, daemon_log }) => {
            if daemon_log {
                if !paths.daemon_log_path.exists() {
                    println!(
                        "No daemon log found at {}.",
                        paths.daemon_log_path.display()
                    );
                    return Ok(ExitCode::SUCCESS);
                }
                let raw = fs::read_to_string(&paths.daemon_log_path)?;
                let all: Vec<&str> = raw.lines().collect();
                let start = all.len().saturating_sub(lines);
                for l in &all[start..] {
                    println!("{l}");
                }
                return Ok(ExitCode::SUCCESS);
            }
            if client::is_daemon_running(&paths).is_none() {
                eprintln!("tend daemon is not running. Start it with 'tend up'.");
                return Ok(ExitCode::from(3));
            }
            match client::send_request(&paths, &ClientRequest::Events { limit: lines })? {
                ServerMessage::Events { events } => {
                    for ev in events.iter().rev() {
                        print_event(ev);
                    }
                }
                ServerMessage::Error { message, .. } => bail!("{message}"),
                _ => bail!("unexpected response"),
            }
        }
        Some(Commands::Pause { duration }) => {
            if client::is_daemon_running(&paths).is_none() {
                eprintln!("tend daemon is not running.");
                return Ok(ExitCode::from(3));
            }
            let duration_secs = match duration {
                Some(s) => Some(parse_duration_secs(&s)?),
                None => None,
            };
            match client::send_request(&paths, &ClientRequest::Pause { duration_secs })? {
                ServerMessage::Ok { message } => println!("{message}"),
                ServerMessage::Error { message, .. } => bail!("{message}"),
                _ => {}
            }
        }
        Some(Commands::Resume) => {
            if client::is_daemon_running(&paths).is_none() {
                eprintln!("tend daemon is not running.");
                return Ok(ExitCode::from(3));
            }
            match client::send_request(&paths, &ClientRequest::Resume)? {
                ServerMessage::Ok { message } => println!("{message}"),
                ServerMessage::Error { message, .. } => bail!("{message}"),
                _ => {}
            }
        }
        Some(Commands::Mode { mode, temporary }) => {
            let parsed = GuardMode::from_str(&mode)?;
            if client::is_daemon_running(&paths).is_some() {
                match client::send_request(
                    &paths,
                    &ClientRequest::SetMode {
                        mode: parsed,
                        persist: !temporary,
                    },
                )? {
                    ServerMessage::Ok { message } => println!("{message}"),
                    ServerMessage::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            } else {
                let mut cfg = Config::load_or_default(&paths.config_file)?;
                cfg.guard.mode = parsed;
                cfg.save_atomic(&paths.config_file)?;
                println!(
                    "Saved guard.mode = {parsed} to {} (daemon not running).",
                    paths.config_file.display()
                );
            }
        }
        Some(Commands::Pulse) => {
            if client::is_daemon_running(&paths).is_none() {
                eprintln!("tend daemon is not running. Start it with 'tend up'.");
                return Ok(ExitCode::from(3));
            }
            match client::send_request(&paths, &ClientRequest::TriggerPulse)? {
                ServerMessage::Ok { message } => println!("{message}"),
                ServerMessage::Error { message, .. } => bail!("{message}"),
                _ => {}
            }
        }
        Some(Commands::Config { action }) => match action.unwrap_or(ConfigAction::Show) {
            ConfigAction::Show => {
                let cfg = Config::load_or_default(&paths.config_file)?;
                print!("{}", cfg.to_pretty_toml()?);
            }
            ConfigAction::Path => {
                println!("{}", paths.config_file.display());
            }
            ConfigAction::Init { force } => {
                if paths.config_file.exists() && !force {
                    bail!(
                        "config already exists at {} (pass --force to overwrite)",
                        paths.config_file.display()
                    );
                }
                let cfg = Config::default();
                cfg.save_atomic(&paths.config_file)?;
                println!(
                    "Wrote default configuration to {}",
                    paths.config_file.display()
                );
            }
            ConfigAction::Set { assignment } => {
                let Some((k, v)) = assignment.split_once('=') else {
                    bail!("expected KEY=VALUE (e.g. guard.mode=gpu_pulse)");
                };
                let mut cfg = Config::load_or_default(&paths.config_file)?;
                cfg.set_field(k, v)?;
                cfg.save_atomic(&paths.config_file)?;
                println!("Updated {k} = {v} in {}", paths.config_file.display());
                if client::is_daemon_running(&paths).is_some() {
                    let _ = client::send_request(&paths, &ClientRequest::ReloadConfig)?;
                    println!("Hot-reloaded into running daemon.");
                }
            }
            ConfigAction::Validate => {
                let cfg = Config::load_or_default(&paths.config_file)?;
                cfg.validate()?;
                println!("Configuration is valid ({}).", paths.config_file.display());
            }
        },
        Some(Commands::Reload) => {
            if client::is_daemon_running(&paths).is_none() {
                eprintln!("tend daemon is not running.");
                return Ok(ExitCode::from(3));
            }
            match client::send_request(&paths, &ClientRequest::ReloadConfig)? {
                ServerMessage::Ok { message } => println!("{message}"),
                ServerMessage::Error { message, .. } => bail!("{message}"),
                _ => {}
            }
        }
        Some(Commands::Doctor) => {
            let items = run_doctor(&paths);
            println!("tend doctor · environment check\n");
            let mut errors = 0usize;
            let mut notices = 0usize;
            for item in &items {
                let mark = match item.status {
                    CheckStatus::Ok => "✓",
                    CheckStatus::Notice => {
                        notices += 1;
                        "!"
                    }
                    CheckStatus::Error => {
                        errors += 1;
                        "✕"
                    }
                };
                println!("  {mark} {:<13} {}", item.label, item.detail);
                if let Some(hint) = &item.hint {
                    println!("                  → {hint}");
                }
            }
            println!(
                "\nResult: {} ({errors} error(s), {notices} notice(s))",
                if errors == 0 {
                    "healthy"
                } else {
                    "needs attention"
                }
            );
            if errors > 0 {
                return Ok(ExitCode::from(1));
            }
        }
        Some(Commands::Notify { action }) => match action {
            NotifyAction::Test => {
                let cfg = Config::load_or_default(&paths.config_file)?;
                let Some(url) = resolve_webhook_url(&cfg.notifications) else {
                    bail!(
                        "no webhook URL configured; set TEND_WEBHOOK_URL or run: tend config set notifications.webhook_url=https://..."
                    );
                };
                let host = fs::read_to_string("/etc/hostname")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "localhost".to_string());
                send_webhook_sync(
                    &url,
                    "test",
                    &host,
                    "Test alert from tend — webhook channel is healthy.",
                )?;
                println!("Delivered test notification to {}.", redact_url(&url));
            }
        },
        Some(Commands::SelfCmd { action }) => match action {
            SelfAction::Update { version } => {
                self_ops::self_update(&paths, version.as_deref())?;
            }
            SelfAction::Rollback => {
                self_ops::self_rollback(&paths)?;
            }
            SelfAction::Uninstall { purge, yes } => {
                self_ops::self_uninstall(&paths, purge, yes)?;
            }
        },
        Some(Commands::Completion { shell }) => {
            let mut cmd = Cli::command();
            let sh = match shell {
                ShellArg::Bash => Shell::Bash,
                ShellArg::Zsh => Shell::Zsh,
                ShellArg::Fish => Shell::Fish,
            };
            generate(sh, &mut cmd, "tend", &mut io::stdout());
        }
    }

    Ok(ExitCode::SUCCESS)
}

fn maybe_prompt_initial_keepwarm(paths: &AppPaths) -> Result<()> {
    if paths.initialized_marker.exists() {
        return Ok(());
    }
    let cfg = Config::load_or_default(&paths.config_file).unwrap_or_default();
    if cfg.guard.mode == GuardMode::NotifyOnly {
        mark_initialized(paths);
        return Ok(());
    }

    println!("First run detected.");
    println!("Your workstation may already have accumulated idle time before tend started.");
    println!(
        "Mode: {} · duration: {}s (yields immediately if a GPU workload starts)",
        cfg.guard.mode, cfg.guard.pulse_duration_secs
    );
    print!("Run an initial keep-warm pulse now to reset & sync the platform idle timer? [Y/n] ");
    io::stdout().flush()?;

    let mut ans = String::new();
    io::stdin().read_line(&mut ans)?;
    let trimmed = ans.trim().to_ascii_lowercase();
    let run_now = trimmed.is_empty() || matches!(trimmed.as_str(), "y" | "yes");

    mark_initialized(paths);

    if run_now {
        match client::send_request(paths, &ClientRequest::TriggerPulse)? {
            ServerMessage::Ok { message } => println!("Started initial keep-warm pulse: {message}"),
            ServerMessage::Error { message, .. } => {
                println!("Skipped initial keep-warm pulse: {message}")
            }
            _ => {}
        }
    }
    Ok(())
}

fn mark_initialized(paths: &AppPaths) {
    let _ = paths.ensure_dirs();
    let _ = fs::write(
        &paths.initialized_marker,
        format!("{}\n", chrono::Utc::now().to_rfc3339()),
    );
}

fn cmd_status(paths: &AppPaths, json: bool, plain: bool, strict: bool) -> Result<ExitCode> {
    if client::is_daemon_running(paths).is_none() {
        if json {
            println!(r#"{{"running":false}}"#);
        } else {
            eprintln!("tend daemon is not running. Start it with 'tend' or 'tend up'.");
        }
        return Ok(ExitCode::from(3));
    }

    let snap = match client::send_request(paths, &ClientRequest::Status)? {
        ServerMessage::Snapshot(s) => *s,
        ServerMessage::Error { message, .. } => bail!("{message}"),
        _ => bail!("unexpected daemon response"),
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&snap)?);
    } else if plain {
        print_status_plain(&snap);
    } else {
        print_status_card(&snap);
    }

    if strict
        && (!snap.degraded_reasons.is_empty()
            || matches!(
                snap.idle.risk_level,
                RiskLevel::AtRisk | RiskLevel::Critical
            ))
    {
        return Ok(ExitCode::from(4));
    }
    Ok(ExitCode::SUCCESS)
}

fn print_status_card(s: &DaemonSnapshot) {
    println!(
        "tend {} · {} · uptime {} · PID {}\n",
        s.version,
        s.hostname,
        format_duration_compact(s.uptime_secs),
        s.pid
    );
    println!(
        "  STATE   ● {:<12}  idle {} / {} ({} left)",
        s.state.label(),
        format_duration_compact(s.idle.elapsed_secs),
        format_duration_compact(s.idle.window_secs),
        format_duration_compact(s.idle.remaining_secs)
    );
    println!(
        "  GUARD   mode: {} · pulses today: {} (total: {}, yields: {})",
        s.pulse.mode, s.pulse.pulses_today, s.pulse.total_pulses, s.pulse.yields_total
    );
    println!();

    let cpu_bar = mini_bar(s.metrics.cpu_pct, 10);
    println!(
        "  CPU     {:5.1}%  [{cpu_bar}]  {:4.2} / {:4.1} cores ({})   limit <= {:2.0}%  [{}]",
        s.metrics.cpu_pct,
        s.metrics.cpu_used_cores,
        s.metrics.cpu_quota_cores,
        s.metrics.cpu_source,
        s.idle.cpu_threshold_pct,
        if s.idle.cpu_idle { "idle" } else { "active" }
    );

    let mem_g = s.metrics.mem_used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let mem_t = s.metrics.mem_limit_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let mem_bar = mini_bar(s.metrics.mem_pct, 10);
    println!(
        "  MEM     {:5.1}%  [{mem_bar}]  {mem_g:4.1} / {mem_t:5.1} GiB ({})   limit <= {:2.0}%  [{}]",
        s.metrics.mem_pct,
        s.metrics.mem_source,
        s.idle.mem_threshold_pct,
        if s.idle.mem_idle { "idle" } else { "active" }
    );

    for g in &s.metrics.gpus {
        let gpu_bar = mini_bar(g.util_pct, 10);
        println!(
            "  GPU {:<2}  {:5.1}%  [{gpu_bar}]  {:5} / {:5} MiB  {} ({}°C)  limit <= {:2.0}%  [{}]",
            g.index,
            g.util_pct,
            g.vram_used_mib,
            g.vram_total_mib,
            g.name,
            g.temp_c,
            s.idle.gpu_threshold_pct,
            if g.util_pct <= s.idle.gpu_threshold_pct {
                "idle"
            } else {
                "active"
            }
        );
    }

    println!();
    println!("  NOTE    {}", s.idle.reason);
    for deg in &s.degraded_reasons {
        println!("  WARN    {deg}");
    }
}

fn print_status_plain(s: &DaemonSnapshot) {
    println!(
        "state={} mode={} idle_secs={} window_secs={} cpu_pct={:.1} mem_pct={:.1} gpu_pct={:.1} pulses_today={}",
        s.state.label().replace(' ', "_"),
        s.pulse.mode,
        s.idle.elapsed_secs,
        s.idle.window_secs,
        s.metrics.cpu_pct,
        s.metrics.mem_pct,
        s.metrics.max_gpu_util_pct(),
        s.pulse.pulses_today
    );
}

fn print_event(ev: &DecisionEvent) {
    let ts = Local
        .timestamp_opt(ev.timestamp_unix, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "unknown".to_string());
    println!("{ts}  {:<12}  {}", ev.state.label(), ev.summary);
}

fn mini_bar(pct: f64, width: usize) -> String {
    let filled = ((pct.clamp(0.0, 100.0) / 100.0) * width as f64).round() as usize;
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), " ".repeat(width - filled))
}

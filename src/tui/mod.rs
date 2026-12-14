pub mod theme;
pub mod views;
pub mod widgets;

use crate::client;
use crate::collector::mock::MockSimulator;
use crate::config::Config;
use crate::paths::AppPaths;
use crate::protocol::{
    ClientRequest, DaemonSnapshot, DaemonState, DecisionEvent, HistoryResponse, ServerMessage,
};
use crate::tui::theme::Theme;
use crate::tui::views::{ActiveTab, UiState, render_app};
use anyhow::{Context, Result};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode().context("failed to enable terminal raw mode")?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen)?;
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen);
    }
}

/// Run TUI attached to a live local tend daemon over Unix domain socket.
pub fn run_live_tui(paths: &AppPaths, no_color: bool) -> Result<Option<(u32, String)>> {
    let theme = Theme::detect(no_color);
    let mut ui = UiState::new(false);

    // Fetch initial snapshot & history before entering alternate screen for clean errors.
    let mut snap = match client::send_request(paths, &ClientRequest::Status)? {
        ServerMessage::Snapshot(s) => *s,
        ServerMessage::Error { message, .. } => anyhow::bail!("{message}"),
        _ => anyhow::bail!("unexpected daemon response"),
    };
    let mut history =
        fetch_history(paths, ui.history_window.secs()).unwrap_or_else(|_| HistoryResponse {
            window_secs: ui.history_window.secs(),
            points: snap.sparkline_1h.clone(),
            cpu_threshold_pct: snap.idle.cpu_threshold_pct,
            mem_threshold_pct: snap.idle.mem_threshold_pct,
            gpu_threshold_pct: snap.idle.gpu_threshold_pct,
        });
    let mut events = fetch_events(paths, 200).unwrap_or_else(|_| snap.recent_events.clone());

    // Subscribe to daemon push updates in a lightweight reader thread.
    let (sub_tx, sub_rx) = mpsc::channel::<DaemonSnapshot>();
    let sub_socket = paths.socket_path.clone();
    std::thread::Builder::new()
        .name("tend-tui-sub".to_string())
        .spawn(move || {
            if let Ok(mut stream) = UnixStream::connect(&sub_socket) {
                let req = serde_json::to_vec(&ClientRequest::Subscribe).unwrap_or_default();
                let _ = stream.write_all(&req);
                let _ = stream.write_all(b"\n");
                let _ = stream.flush();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(ServerMessage::Update(s)) = serde_json::from_str(&line)
                        && sub_tx.send(*s).is_err()
                    {
                        break;
                    }
                    line.clear();
                }
            }
        })?;

    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut last_tick = Instant::now();
    let mut last_hist_refresh = Instant::now();

    loop {
        while let Ok(latest) = sub_rx.try_recv() {
            snap = latest;
            if ui.tab == ActiveTab::Events {
                if let Ok(ev) = fetch_events(paths, 200) {
                    events = ev;
                }
            } else {
                events = snap.recent_events.clone();
            }
        }

        if ui.tab == ActiveTab::Telemetry && last_hist_refresh.elapsed() >= Duration::from_secs(4) {
            if let Ok(h) = fetch_history(paths, ui.history_window.secs()) {
                history = h;
            }
            last_hist_refresh = Instant::now();
        }

        // Synchronized update (DEC 2026) reduces SSH flicker.
        let _ = io::stdout().write_all(b"\x1b[?2026h");
        terminal.draw(|f| render_app(f, &snap, &history, &events, &ui, &theme))?;
        let _ = io::stdout().write_all(b"\x1b[?2026l");
        let _ = io::stdout().flush();

        if event::poll(Duration::from_millis(250))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                break;
            }
            if ui.show_help {
                if matches!(
                    key.code,
                    KeyCode::Char('?') | KeyCode::Esc | KeyCode::Char('q')
                ) {
                    ui.show_help = false;
                }
                continue;
            }

            match key.code {
                KeyCode::Char('q') | KeyCode::Esc => break,
                KeyCode::Char('?') => ui.show_help = true,
                KeyCode::Char('1') => ui.tab = ActiveTab::Overview,
                KeyCode::Char('2') => {
                    ui.tab = ActiveTab::Telemetry;
                    if let Ok(h) = fetch_history(paths, ui.history_window.secs()) {
                        history = h;
                    }
                    last_hist_refresh = Instant::now();
                }
                KeyCode::Char('3') => {
                    ui.tab = ActiveTab::Events;
                    if let Ok(ev) = fetch_events(paths, 200) {
                        events = ev;
                    }
                }
                KeyCode::Tab => {
                    ui.tab = match ui.tab {
                        ActiveTab::Overview => ActiveTab::Telemetry,
                        ActiveTab::Telemetry => ActiveTab::Events,
                        ActiveTab::Events => ActiveTab::Overview,
                    };
                    if ui.tab == ActiveTab::Telemetry
                        && let Ok(h) = fetch_history(paths, ui.history_window.secs())
                    {
                        history = h;
                    } else if ui.tab == ActiveTab::Events
                        && let Ok(ev) = fetch_events(paths, 200)
                    {
                        events = ev;
                    }
                }
                KeyCode::Char('h') => {
                    ui.history_window = ui.history_window.next();
                    ui.tab = ActiveTab::Telemetry;
                    if let Ok(h) = fetch_history(paths, ui.history_window.secs()) {
                        history = h;
                    }
                    ui.set_toast(format!("Telemetry window: {}", ui.history_window.label()));
                }
                KeyCode::Char('p') => {
                    let req = if snap.state == DaemonState::Paused {
                        ClientRequest::Resume
                    } else {
                        ClientRequest::Pause {
                            duration_secs: None,
                        }
                    };
                    match client::send_request(paths, &req) {
                        Ok(ServerMessage::Ok { message }) => ui.set_toast(message),
                        Ok(ServerMessage::Error { message, .. }) => ui.set_toast(message),
                        Err(e) => ui.set_toast(format!("error: {e}")),
                        _ => {}
                    }
                }
                KeyCode::Char('m') => {
                    let next = snap.pulse.mode.next();
                    match client::send_request(
                        paths,
                        &ClientRequest::SetMode {
                            mode: next,
                            persist: true,
                        },
                    ) {
                        Ok(ServerMessage::Ok { message }) => ui.set_toast(message),
                        Ok(ServerMessage::Error { message, .. }) => ui.set_toast(message),
                        Err(e) => ui.set_toast(format!("error: {e}")),
                        _ => {}
                    }
                }
                KeyCode::Char('r') => {
                    match client::send_request(paths, &ClientRequest::TriggerPulse) {
                        Ok(ServerMessage::Ok { message }) => ui.set_toast(message),
                        Ok(ServerMessage::Error { message, .. }) => ui.set_toast(message),
                        Err(e) => ui.set_toast(format!("error: {e}")),
                        _ => {}
                    }
                }
                KeyCode::Char('j') | KeyCode::Down if ui.tab == ActiveTab::Events => {
                    ui.events_scroll = ui.events_scroll.saturating_add(1);
                }
                KeyCode::Char('k') | KeyCode::Up if ui.tab == ActiveTab::Events => {
                    ui.events_scroll = ui.events_scroll.saturating_sub(1);
                }
                KeyCode::Char('g') if ui.tab == ActiveTab::Events => {
                    ui.events_scroll = 0;
                }
                KeyCode::Char('G') if ui.tab == ActiveTab::Events => {
                    ui.events_scroll = events.len();
                }
                _ => {}
            }
        }

        if last_tick.elapsed() >= Duration::from_secs(1) {
            ui.tick += 1;
            last_tick = Instant::now();
        }
    }

    Ok(Some((snap.pid, snap.pulse.mode.to_string())))
}

/// Offline interactive mock TUI (`tend --mock`) for zero-GPU UX debugging and demos.
pub fn run_mock_tui(config: Config, no_color: bool) -> Result<()> {
    let theme = Theme::detect(no_color);
    let mut ui = UiState::new(true);
    let mut sim = MockSimulator::new(config);
    let mut snap = sim.step(1);

    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut last_tick = Instant::now();

    loop {
        let hist_pts = sim.history.query_window(ui.history_window.secs());
        let history = HistoryResponse {
            window_secs: ui.history_window.secs(),
            points: hist_pts,
            cpu_threshold_pct: sim.config.idle_policy.thresholds.cpu_pct,
            mem_threshold_pct: sim.config.idle_policy.thresholds.mem_pct,
            gpu_threshold_pct: sim.config.idle_policy.thresholds.gpu_pct,
        };
        let events = sim.history.recent_events(200);

        terminal.draw(|f| render_app(f, &snap, &history, &events, &ui, &theme))?;

        if event::poll(Duration::from_millis(200))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                break;
            }
            if ui.show_help {
                if matches!(
                    key.code,
                    KeyCode::Char('?') | KeyCode::Esc | KeyCode::Char('q')
                ) {
                    ui.show_help = false;
                }
                continue;
            }

            match key.code {
                KeyCode::Char('q') | KeyCode::Esc => break,
                KeyCode::Char('?') => ui.show_help = true,
                KeyCode::Char('1') => ui.tab = ActiveTab::Overview,
                KeyCode::Char('2') => ui.tab = ActiveTab::Telemetry,
                KeyCode::Char('3') => ui.tab = ActiveTab::Events,
                KeyCode::Tab => {
                    ui.tab = match ui.tab {
                        ActiveTab::Overview => ActiveTab::Telemetry,
                        ActiveTab::Telemetry => ActiveTab::Events,
                        ActiveTab::Events => ActiveTab::Overview,
                    };
                }
                KeyCode::Char('h') => {
                    ui.history_window = ui.history_window.next();
                    ui.tab = ActiveTab::Telemetry;
                    ui.set_toast(format!("Telemetry window: {}", ui.history_window.label()));
                }
                KeyCode::Char('p') => {
                    sim.toggle_pause();
                    snap = sim.step(1);
                    ui.set_toast(format!("State: {}", snap.state.label()));
                }
                KeyCode::Char('m') => {
                    sim.cycle_mode();
                    snap = sim.step(1);
                    ui.set_toast(format!("Guard mode: {}", snap.pulse.mode));
                }
                KeyCode::Char('r') => {
                    sim.trigger_manual_pulse();
                    snap = sim.step(1);
                    ui.set_toast("Triggered mock keep-warm pulse");
                }
                KeyCode::Char('w') => {
                    sim.user_busy = !sim.user_busy;
                    snap = sim.step(1);
                    ui.set_toast(if sim.user_busy {
                        "Simulated external GPU training workload (pulse will yield)"
                    } else {
                        "Simulated workload stopped (returning to idle watch)"
                    });
                }
                KeyCode::Char('f') => {
                    sim.fast_forward_idle();
                    snap = sim.step(1);
                    ui.set_toast("Fast-forwarded idle timer by +1h");
                }
                KeyCode::Char('j') | KeyCode::Down if ui.tab == ActiveTab::Events => {
                    ui.events_scroll = ui.events_scroll.saturating_add(1);
                }
                KeyCode::Char('k') | KeyCode::Up if ui.tab == ActiveTab::Events => {
                    ui.events_scroll = ui.events_scroll.saturating_sub(1);
                }
                KeyCode::Char('g') if ui.tab == ActiveTab::Events => ui.events_scroll = 0,
                KeyCode::Char('G') if ui.tab == ActiveTab::Events => {
                    ui.events_scroll = events.len()
                }
                _ => {}
            }
        }

        if last_tick.elapsed() >= Duration::from_secs(1) {
            ui.tick += 1;
            snap = sim.step(2);
            last_tick = Instant::now();
        }
    }

    Ok(())
}

fn fetch_history(paths: &AppPaths, window_secs: u64) -> Result<HistoryResponse> {
    match client::send_request(paths, &ClientRequest::History { window_secs })? {
        ServerMessage::History(h) => Ok(h),
        ServerMessage::Error { message, .. } => anyhow::bail!("{message}"),
        _ => anyhow::bail!("unexpected history response"),
    }
}

fn fetch_events(paths: &AppPaths, limit: usize) -> Result<Vec<DecisionEvent>> {
    match client::send_request(paths, &ClientRequest::Events { limit })? {
        ServerMessage::Events { events } => Ok(events),
        ServerMessage::Error { message, .. } => anyhow::bail!("{message}"),
        _ => anyhow::bail!("unexpected events response"),
    }
}

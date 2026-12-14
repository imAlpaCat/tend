use crate::config::format_duration_compact;
use crate::protocol::{DaemonSnapshot, DaemonState, DecisionEvent, HistoryResponse};
use crate::tui::theme::Theme;
use crate::tui::widgets::{render_framed_braille_panel, render_idle_ruler, sparkline_string};
use chrono::{Local, TimeZone};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Overview,
    Telemetry,
    Events,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryWindow {
    Min15,
    Hour1,
    Hour6,
    Hour24,
}

impl HistoryWindow {
    pub fn secs(self) -> u64 {
        match self {
            HistoryWindow::Min15 => 15 * 60,
            HistoryWindow::Hour1 => 60 * 60,
            HistoryWindow::Hour6 => 6 * 3600,
            HistoryWindow::Hour24 => 24 * 3600,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            HistoryWindow::Min15 => "15m",
            HistoryWindow::Hour1 => "1h",
            HistoryWindow::Hour6 => "6h",
            HistoryWindow::Hour24 => "24h",
        }
    }

    pub fn next(self) -> Self {
        match self {
            HistoryWindow::Min15 => HistoryWindow::Hour1,
            HistoryWindow::Hour1 => HistoryWindow::Hour6,
            HistoryWindow::Hour6 => HistoryWindow::Hour24,
            HistoryWindow::Hour24 => HistoryWindow::Min15,
        }
    }
}

pub struct UiState {
    pub tab: ActiveTab,
    pub history_window: HistoryWindow,
    pub events_scroll: usize,
    pub show_help: bool,
    pub mock_mode: bool,
    pub tick: u64,
    pub toast: Option<(String, u64)>,
}

impl UiState {
    pub fn new(mock_mode: bool) -> Self {
        Self {
            tab: ActiveTab::Overview,
            history_window: HistoryWindow::Hour1,
            events_scroll: 0,
            show_help: false,
            mock_mode,
            tick: 0,
            toast: None,
        }
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), self.tick + 5));
    }
}

pub fn render_app(
    f: &mut Frame,
    snap: &DaemonSnapshot,
    history: &HistoryResponse,
    events: &[DecisionEvent],
    ui: &UiState,
    theme: &Theme,
) {
    let area = f.area();
    if area.width < 52 || area.height < 14 {
        let msg =
            Paragraph::new("Terminal too small for tend TUI (min 52x14).").style(theme.muted());
        f.render_widget(msg, area);
        return;
    }

    let compact = area.width < 88 || area.height < 23;
    let margin_x = if compact { 1 } else { 2 };
    let inner = Rect {
        x: area.x + margin_x,
        y: area.y,
        width: area.width.saturating_sub(margin_x * 2),
        height: area.height,
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2), // Header + hairline
            Constraint::Min(8),    // Main content
            Constraint::Length(1), // Footer keybind bar
        ])
        .split(inner);

    render_header(f, chunks[0], snap, ui, theme);

    match ui.tab {
        ActiveTab::Overview => {
            if compact {
                render_overview_compact(f, chunks[1], snap, ui, theme);
            } else {
                render_overview_editorial(f, chunks[1], snap, ui, theme);
            }
        }
        ActiveTab::Telemetry => render_telemetry(f, chunks[1], snap, history, ui, theme),
        ActiveTab::Events => render_events(f, chunks[1], events, ui, theme),
    }

    render_footer(f, chunks[2], ui, theme);

    if ui.show_help {
        render_help_overlay(f, area, ui.mock_mode, theme);
    }
}

fn render_header(f: &mut Frame, area: Rect, snap: &DaemonSnapshot, ui: &UiState, theme: &Theme) {
    let left_str = format!("tend {}   {}", snap.version, snap.hostname);
    let tabs = [
        (ActiveTab::Overview, "1", "Overview"),
        (ActiveTab::Telemetry, "2", "Telemetry"),
        (ActiveTab::Events, "3", "Events"),
    ];

    let mut tab_spans: Vec<Span> = Vec::new();
    let mut right_len: usize = 0;
    for (idx, (tab, num, label)) in tabs.iter().enumerate() {
        if idx > 0 {
            tab_spans.push(Span::raw("  "));
            right_len += 2;
        }
        let text = if ui.tab == *tab {
            format!("[{num}] {label}")
        } else {
            format!("{num} {label}")
        };
        right_len += text.len();
        let style = if ui.tab == *tab {
            theme.bold()
        } else {
            theme.muted()
        };
        tab_spans.push(Span::styled(text, style));
    }

    let pad = (area.width as usize).saturating_sub(left_str.len() + right_len);
    let mut spans = vec![
        Span::styled("tend ", theme.bold()),
        Span::styled(format!("{}   ", snap.version), theme.muted()),
        Span::styled(snap.hostname.clone(), theme.muted()),
        Span::raw(" ".repeat(pad)),
    ];
    spans.extend(tab_spans);

    let hairline = "─".repeat(area.width as usize);
    let para = Paragraph::new(vec![
        Line::from(spans),
        Line::from(Span::styled(hairline, theme.rule())),
    ]);
    f.render_widget(para, area);
}

/// Default Borderless Editorial Calm Overview (Scheme 2).
fn render_overview_editorial(
    f: &mut Frame,
    area: Rect,
    snap: &DaemonSnapshot,
    ui: &UiState,
    theme: &Theme,
) {
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::raw(""));

    // 1. Hero status line
    let glyph = theme.state_glyph(snap.state, ui.tick);
    let left_hero = format!("{glyph} {}", snap.state.label());
    let guard_status = if snap.state == DaemonState::Paused {
        format!("Guard paused · mode: {}", snap.pulse.mode)
    } else {
        format!(
            "Guard active · mode: {} · pulses today: {}",
            snap.pulse.mode, snap.pulse.pulses_today
        )
    };
    let hero_pad = (area.width as usize).saturating_sub(left_hero.len() + guard_status.len() + 2);
    lines.push(Line::from(vec![
        Span::styled(left_hero, theme.state_style(snap.state)),
        Span::raw(" ".repeat(hero_pad)),
        Span::styled(guard_status, theme.muted()),
    ]));

    // Explainable reason line(s)
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(snap.idle.reason.clone(), theme.text()),
    ]));

    if !snap.degraded_reasons.is_empty() {
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(
                format!(
                    "▲ Degraded: {} · run 'tend doctor'",
                    snap.degraded_reasons[0]
                ),
                Style::default().fg(theme.warn),
            ),
        ]));
    }

    lines.push(Line::raw(""));

    // 2. Idle window ruler
    let ruler_width = (area.width as usize).saturating_sub(4).clamp(24, 96);
    let fill_style = theme.state_style(snap.state);
    let (scale_line, bar_line) = render_idle_ruler(
        snap.idle.elapsed_secs,
        snap.idle.trigger_at_secs,
        snap.idle.window_secs,
        ruler_width,
        fill_style,
        theme,
    );
    lines.push(indent_line(scale_line, "  "));
    lines.push(indent_line(bar_line, "  "));
    lines.push(Line::raw(""));

    // 3. Resources section (borderless with hairline)
    let res_title = format!(
        "RESOURCES  ({} · rule: CPU<={:.0}% {} MEM<={:.0}% {} GPU<={:.0}%)",
        snap.metrics.cpu_source,
        snap.idle.cpu_threshold_pct,
        snap.idle.combine,
        snap.idle.mem_threshold_pct,
        snap.idle.combine,
        snap.idle.gpu_threshold_pct,
    );
    lines.push(Line::from(Span::styled(res_title, theme.muted())));
    lines.push(Line::from(Span::styled(
        "─".repeat(area.width as usize),
        theme.rule(),
    )));
    lines.push(Line::raw(""));

    let spark_w = (area.width as usize).saturating_sub(54).clamp(12, 34);
    let cpu_vals: Vec<f32> = snap.sparkline_1h.iter().map(|p| p.cpu_pct).collect();
    let mem_vals: Vec<f32> = snap.sparkline_1h.iter().map(|p| p.mem_pct).collect();
    let gpu_vals: Vec<f32> = snap.sparkline_1h.iter().map(|p| p.gpu_pct).collect();

    lines.push(resource_row(
        "CPU",
        snap.metrics.cpu_pct,
        format!(
            "{:4.2} / {:4.1} cores",
            snap.metrics.cpu_used_cores, snap.metrics.cpu_quota_cores
        ),
        sparkline_string(&cpu_vals, spark_w),
        snap.idle.cpu_threshold_pct,
        snap.idle.cpu_idle,
        theme,
    ));

    let mem_used_gib = snap.metrics.mem_used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let mem_lim_gib = snap.metrics.mem_limit_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    lines.push(resource_row(
        "MEM",
        snap.metrics.mem_pct,
        format!("{mem_used_gib:4.1} / {mem_lim_gib:5.1} GiB"),
        sparkline_string(&mem_vals, spark_w),
        snap.idle.mem_threshold_pct,
        snap.idle.mem_idle,
        theme,
    ));

    if snap.metrics.gpus.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("  GPU     ", theme.bold()),
            Span::styled("no NVIDIA GPU detected", theme.muted()),
        ]));
    } else {
        for g in &snap.metrics.gpus {
            let label = format!("GPU {}", g.index);
            let vram_used_g = g.vram_used_mib as f64 / 1024.0;
            let vram_tot_g = g.vram_total_mib as f64 / 1024.0;
            lines.push(resource_row(
                &label,
                g.util_pct,
                format!("{vram_used_g:4.1} / {vram_tot_g:5.1} GiB"),
                sparkline_string(&gpu_vals, spark_w),
                snap.idle.gpu_threshold_pct,
                g.util_pct <= snap.idle.gpu_threshold_pct,
                theme,
            ));
            let power_s = match (g.power_w, g.power_limit_w) {
                (Some(w), Some(lim)) => format!("{w:.0}W / {lim:.0}W"),
                (Some(w), None) => format!("{w:.0}W"),
                _ => "n/a".to_string(),
            };
            lines.push(Line::from(vec![
                Span::raw("                  "),
                Span::styled(
                    format!(
                        "{} · {}°C · {} · {} external proc(s) · {}",
                        g.name, g.temp_c, power_s, g.external_procs, g.backend
                    ),
                    theme.muted(),
                ),
            ]));
        }
    }

    lines.push(Line::raw(""));

    // 4. Activity feed
    lines.push(Line::from(Span::styled("RECENT ACTIVITY", theme.muted())));
    lines.push(Line::from(Span::styled(
        "─".repeat(area.width as usize),
        theme.rule(),
    )));

    let remaining_rows = (area.height as usize)
        .saturating_sub(lines.len())
        .clamp(1, 5);
    for ev in snap.recent_events.iter().take(remaining_rows) {
        lines.push(format_event_line(ev, theme));
    }

    let para = Paragraph::new(lines).wrap(Wrap { trim: false });
    f.render_widget(para, area);
}

/// Compact 80x24 graceful degradation view.
fn render_overview_compact(
    f: &mut Frame,
    area: Rect,
    snap: &DaemonSnapshot,
    ui: &UiState,
    theme: &Theme,
) {
    let glyph = theme.state_glyph(snap.state, ui.tick);
    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                format!("{glyph} {} ", snap.state.label()),
                theme.state_style(snap.state),
            ),
            Span::styled(
                format!(
                    "· idle {}/{} · mode:{}",
                    format_duration_compact(snap.idle.elapsed_secs),
                    format_duration_compact(snap.idle.window_secs),
                    snap.pulse.mode
                ),
                theme.muted(),
            ),
        ]),
        Line::from(Span::styled(snap.idle.reason.clone(), theme.text())),
    ];

    let bar_w = (area.width as usize).saturating_sub(2).max(20);
    let (_lbl, bar) = render_idle_ruler(
        snap.idle.elapsed_secs,
        snap.idle.trigger_at_secs,
        snap.idle.window_secs,
        bar_w,
        theme.state_style(snap.state),
        theme,
    );
    lines.push(bar);
    lines.push(Line::from(Span::styled(
        "─".repeat(area.width as usize),
        theme.rule(),
    )));

    let mem_g = snap.metrics.mem_used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let mem_t = snap.metrics.mem_limit_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    lines.push(Line::from(vec![
        Span::styled("CPU ", theme.bold()),
        Span::styled(
            format!(
                "{:4.1}% ({:.1}c)  ",
                snap.metrics.cpu_pct, snap.metrics.cpu_quota_cores
            ),
            theme.text(),
        ),
        Span::styled("MEM ", theme.bold()),
        Span::styled(
            format!("{:4.1}% ({mem_g:.1}/{mem_t:.0}G)", snap.metrics.mem_pct),
            theme.text(),
        ),
    ]));

    if let Some(g) = snap.metrics.gpus.first() {
        lines.push(Line::from(vec![
            Span::styled("GPU ", theme.bold()),
            Span::styled(
                format!(
                    "{:4.1}%  {}/{} MiB  {}°C  ext:{}",
                    g.util_pct, g.vram_used_mib, g.vram_total_mib, g.temp_c, g.external_procs
                ),
                theme.text(),
            ),
        ]));
    }

    lines.push(Line::from(Span::styled(
        "─".repeat(area.width as usize),
        theme.rule(),
    )));

    for ev in snap.recent_events.iter().take(3) {
        lines.push(format_event_line(ev, theme));
    }

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

/// Tab [2] Telemetry: btop/nvtop-style rounded frames with sub-pixel Braille filled area graphs.
fn render_telemetry(
    f: &mut Frame,
    area: Rect,
    snap: &DaemonSnapshot,
    history: &HistoryResponse,
    ui: &UiState,
    theme: &Theme,
) {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(12)])
        .split(area);

    let win_bar = Line::from(vec![
        Span::styled("WINDOW ", theme.muted()),
        Span::styled(format!("[{}]", ui.history_window.label()), theme.bold()),
        Span::styled(
            format!(
                "  ·  {} samples  ·  press 'h' to cycle 15m / 1h / 6h / 24h  ·  dotted = idle limit",
                history.points.len()
            ),
            theme.muted(),
        ),
    ]);
    f.render_widget(Paragraph::new(vec![Line::raw(""), win_bar]), outer[0]);

    let body = outer[1];
    let win_lbl = ui.history_window.label();

    let cpu_sub = format!(
        "{:.1}% ({:.1}/{:.0}c)",
        snap.metrics.cpu_pct, snap.metrics.cpu_used_cores, snap.metrics.cpu_quota_cores
    );
    let mem_g = snap.metrics.mem_used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let mem_t = snap.metrics.mem_limit_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let mem_sub = format!("{:.1}% ({mem_g:.1}/{mem_t:.0}G)", snap.metrics.mem_pct);
    let gpu_sub = if let Some(g) = snap.metrics.gpus.first() {
        let pwr = match (g.power_w, g.power_limit_w) {
            (Some(w), Some(lim)) => format!(" · {w:.0}/{lim:.0}W"),
            (Some(w), None) => format!(" · {w:.0}W"),
            _ => String::new(),
        };
        format!(
            "{:.1}% · {}/{} MiB · {}°C{pwr} · {}",
            g.util_pct, g.vram_used_mib, g.vram_total_mib, g.temp_c, g.name
        )
    } else {
        "no NVIDIA GPU detected".to_string()
    };

    // Wide layout (>= 96 cols): btop/nvtop split — CPU & MEM side-by-side on top (with 1-col gutter), full-width GPU below.
    // Narrow layout: 3 clean stacked rounded panels.
    if body.width >= 96 && body.height >= 14 {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
            .split(body);
        let top_cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Fill(1),
                Constraint::Length(1),
                Constraint::Fill(1),
            ])
            .split(rows[0]);

        render_framed_braille_panel(
            f,
            top_cols[0],
            "CPU",
            &cpu_sub,
            history.cpu_threshold_pct,
            win_lbl,
            &history.points,
            |p| p.cpu_pct as f64,
            theme.watch,
            theme,
        );
        render_framed_braille_panel(
            f,
            top_cols[2],
            "MEM",
            &mem_sub,
            history.mem_threshold_pct,
            win_lbl,
            &history.points,
            |p| p.mem_pct as f64,
            theme.active,
            theme,
        );
        render_framed_braille_panel(
            f,
            rows[1],
            "GPU 0",
            &gpu_sub,
            history.gpu_threshold_pct,
            win_lbl,
            &history.points,
            |p| p.gpu_pct as f64,
            theme.pulse,
            theme,
        );
    } else {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Ratio(1, 3),
                Constraint::Ratio(1, 3),
                Constraint::Ratio(1, 3),
            ])
            .split(body);

        render_framed_braille_panel(
            f,
            rows[0],
            "CPU",
            &cpu_sub,
            history.cpu_threshold_pct,
            win_lbl,
            &history.points,
            |p| p.cpu_pct as f64,
            theme.watch,
            theme,
        );
        render_framed_braille_panel(
            f,
            rows[1],
            "MEM",
            &mem_sub,
            history.mem_threshold_pct,
            win_lbl,
            &history.points,
            |p| p.mem_pct as f64,
            theme.active,
            theme,
        );
        render_framed_braille_panel(
            f,
            rows[2],
            "GPU 0",
            &gpu_sub,
            history.gpu_threshold_pct,
            win_lbl,
            &history.points,
            |p| p.gpu_pct as f64,
            theme.pulse,
            theme,
        );
    }
}

/// Tab [3] Events: Scrollable explainable decision audit log.
fn render_events(f: &mut Frame, area: Rect, events: &[DecisionEvent], ui: &UiState, theme: &Theme) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(3)])
        .split(area);

    let header = Paragraph::new(vec![
        Line::raw(""),
        Line::from(vec![
            Span::styled("DECISION AUDIT LOG", theme.bold()),
            Span::styled(
                format!(
                    "   ({} recorded · j/k scroll · g/G top/bottom)",
                    events.len()
                ),
                theme.muted(),
            ),
        ]),
        Line::from(Span::styled("─".repeat(area.width as usize), theme.rule())),
    ]);
    f.render_widget(header, chunks[0]);

    let visible_rows = chunks[1].height as usize;
    let max_scroll = events.len().saturating_sub(visible_rows);
    let offset = ui.events_scroll.min(max_scroll);

    let lines: Vec<Line> = if events.is_empty() {
        vec![Line::from(Span::styled(
            "  No events recorded yet.",
            theme.muted(),
        ))]
    } else {
        events
            .iter()
            .skip(offset)
            .take(visible_rows)
            .map(|ev| format_event_line(ev, theme))
            .collect()
    };
    f.render_widget(Paragraph::new(lines), chunks[1]);
}

fn render_footer(f: &mut Frame, area: Rect, ui: &UiState, theme: &Theme) {
    if let Some((msg, until_tick)) = &ui.toast
        && ui.tick <= *until_tick
    {
        let line = Line::from(Span::styled(
            format!("● {msg}"),
            Style::default()
                .fg(theme.pulse)
                .add_modifier(Modifier::BOLD),
        ));
        f.render_widget(Paragraph::new(line), area);
        return;
    }

    let hint = if ui.mock_mode {
        "[MOCK] w workload  f +1h idle  p pause  m mode  r pulse  h window  1-3 views  ? help  q quit"
    } else {
        "p pause  m mode  r pulse  h window  1-3 views  ? help  q detach (keeps daemon running)"
    };
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(hint, theme.muted()))),
        area,
    );
}

fn render_help_overlay(f: &mut Frame, area: Rect, mock_mode: bool, theme: &Theme) {
    let w = 62.min(area.width.saturating_sub(4));
    let h = if mock_mode { 16 } else { 14 }.min(area.height.saturating_sub(2));
    let popup = Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    };

    let mut lines = vec![
        Line::from(Span::styled("Navigation", theme.bold())),
        Line::from("  1 / 2 / 3      Switch Overview / Telemetry / Events"),
        Line::from("  Tab            Cycle views"),
        Line::from("  h              Cycle telemetry window (15m/1h/6h/24h)"),
        Line::from("  j / k / g / G  Scroll Events log"),
        Line::raw(""),
        Line::from(Span::styled("Guard Controls", theme.bold())),
        Line::from("  p              Toggle pause / resume protection"),
        Line::from("  m              Cycle mode (minimal_cpu / gpu_pulse / notify_only)"),
        Line::from("  r              Trigger a safe manual test pulse now"),
        Line::from("  q / Esc        Detach TUI (daemon keeps running in background)"),
    ];
    if mock_mode {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled("Mock Simulation", theme.bold())));
        lines.push(Line::from(
            "  w / f          Toggle external workload / fast-forward +1h idle",
        ));
    }

    f.render_widget(Clear, popup);
    let block = Block::default()
        .title(" tend · shortcuts (? to close) ")
        .borders(Borders::ALL)
        .border_style(theme.rule());
    let para = Paragraph::new(lines).block(block).style(theme.text());
    f.render_widget(para, popup);
}

fn resource_row(
    label: &str,
    pct: f64,
    usage_text: String,
    spark: String,
    threshold: f64,
    is_idle: bool,
    theme: &Theme,
) -> Line<'static> {
    let state_word = if is_idle { "idle" } else { "active" };
    let state_style = if is_idle {
        theme.muted()
    } else {
        Style::default()
            .fg(theme.active)
            .add_modifier(Modifier::BOLD)
    };
    let spark_style = if is_idle {
        theme.muted()
    } else {
        Style::default().fg(theme.watch)
    };

    Line::from(vec![
        Span::styled(format!("  {label:<6} "), theme.bold()),
        Span::styled(format!("{pct:5.1}%  "), theme.text()),
        Span::styled(format!("{usage_text:<17} "), theme.muted()),
        Span::styled(spark, spark_style),
        Span::styled(format!("  <={threshold:>3.0}%  "), theme.muted()),
        Span::styled(state_word.to_string(), state_style),
    ])
}

fn format_event_line(ev: &DecisionEvent, theme: &Theme) -> Line<'static> {
    let ts = Local
        .timestamp_opt(ev.timestamp_unix, 0)
        .single()
        .map(|dt| dt.format("%H:%M:%S").to_string())
        .unwrap_or_else(|| "--:--:--".to_string());
    let tag = format!("{:<12}", ev.state.label());
    Line::from(vec![
        Span::styled(format!("  {ts}  "), theme.muted()),
        Span::styled(tag, theme.state_style(ev.state)),
        Span::raw(" "),
        Span::styled(ev.summary.clone(), theme.text()),
    ])
}

fn indent_line(mut line: Line<'static>, prefix: &'static str) -> Line<'static> {
    let mut spans = Vec::with_capacity(line.spans.len() + 1);
    spans.push(Span::raw(prefix));
    spans.append(&mut line.spans);
    Line::from(spans)
}

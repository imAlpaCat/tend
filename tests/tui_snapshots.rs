use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tend::collector::mock::MockSimulator;
use tend::config::Config;
use tend::protocol::HistoryResponse;
use tend::tui::theme::Theme;
use tend::tui::views::{ActiveTab, UiState, render_app};

fn buffer_to_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn editorial_calm_overview_renders_cleanly_at_120x35_and_80x24_with_no_lease_or_tasks() {
    let mut sim = MockSimulator::new(Config::default());
    let snap = sim.step(1);
    let history = HistoryResponse {
        window_secs: 3600,
        points: sim.history.query_window(3600),
        cpu_threshold_pct: 5.0,
        mem_threshold_pct: 10.0,
        gpu_threshold_pct: 10.0,
    };
    let events = sim.history.recent_events(20);
    let theme = Theme::monochrome();
    let mut ui = UiState::new(true);

    // Standard 120x35 Overview
    let mut term = Terminal::new(TestBackend::new(120, 35)).unwrap();
    term.draw(|f| render_app(f, &snap, &history, &events, &ui, &theme))
        .unwrap();
    let text = buffer_to_text(&term);
    assert!(text.contains("IDLE WATCH"));
    assert!(text.contains("RESOURCES"));
    assert!(text.contains("RECENT ACTIVITY"));
    assert!(text.contains("minimal_cpu"));
    // Strictly verify removed features never leak into the UI.
    assert!(!text.to_lowercase().contains("lease"));
    assert!(!text.to_lowercase().contains("tasks"));

    // Compact 80x24 Overview
    let mut small = Terminal::new(TestBackend::new(80, 24)).unwrap();
    small
        .draw(|f| render_app(f, &snap, &history, &events, &ui, &theme))
        .unwrap();
    let small_text = buffer_to_text(&small);
    assert!(small_text.contains("IDLE WATCH"));
    assert!(small_text.contains("CPU"));
    assert!(small_text.contains("GPU"));

    // Telemetry Tab (btop/nvtop-style framed Braille area charts)
    ui.tab = ActiveTab::Telemetry;
    term.draw(|f| render_app(f, &snap, &history, &events, &ui, &theme))
        .unwrap();
    let tel_text = buffer_to_text(&term);
    assert!(tel_text.contains("WINDOW [1h]"));
    assert!(tel_text.contains("╭"));
    assert!(tel_text.contains("╰"));
    assert!(tel_text.contains("100%│"));
    assert!(tel_text.contains("-60m"));
    assert!(tel_text.contains("now"));
    if std::env::var_os("PRINT_TUI_SNAPSHOT").is_some() {
        eprintln!("\n=== TELEMETRY 120x35 ===\n{tel_text}");
    }

    // Events Tab
    ui.tab = ActiveTab::Events;
    term.draw(|f| render_app(f, &snap, &history, &events, &ui, &theme))
        .unwrap();
    let ev_text = buffer_to_text(&term);
    assert!(ev_text.contains("DECISION AUDIT LOG"));
}

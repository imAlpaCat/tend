use crate::protocol::MetricPoint;
use crate::tui::theme::Theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::widgets::canvas::{Canvas, Line as CanvasLine};

const SPARK_BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Render a clean fixed-width inline Unicode sparkline for values in 0..=100.
pub fn sparkline_string(values: &[f32], width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if values.is_empty() {
        return "·".repeat(width);
    }

    let mut out = String::with_capacity(width * 3);
    if values.len() <= width {
        let pad = width - values.len();
        for _ in 0..pad {
            out.push('▁');
        }
        for &v in values {
            out.push(value_to_block(v));
        }
    } else {
        let step = values.len() as f64 / width as f64;
        for i in 0..width {
            let s = (i as f64 * step).floor() as usize;
            let e = (((i + 1) as f64 * step).ceil() as usize).min(values.len());
            let slice = &values[s..e.max(s + 1)];
            let avg = slice.iter().sum::<f32>() / slice.len() as f32;
            out.push(value_to_block(avg));
        }
    }
    out
}

fn value_to_block(v: f32) -> char {
    let clamped = v.clamp(0.0, 100.0);
    let idx = ((clamped / 100.0) * 7.0).round() as usize;
    SPARK_BLOCKS[idx.min(7)]
}

/// Build the borderless Editorial Calm horizontal idle timeline bar with current and pulse markers.
pub fn render_idle_ruler(
    elapsed_secs: u64,
    trigger_secs: u64,
    window_secs: u64,
    width: usize,
    fill_style: Style,
    theme: &Theme,
) -> (Line<'static>, Line<'static>) {
    let bar_w = width.max(20);
    let win = window_secs.max(1) as f64;
    let cur_pos = ((elapsed_secs as f64 / win) * (bar_w - 1) as f64)
        .round()
        .clamp(0.0, (bar_w - 1) as f64) as usize;
    let trig_pos = ((trigger_secs as f64 / win) * (bar_w - 1) as f64)
        .round()
        .clamp(0.0, (bar_w - 1) as f64) as usize;

    // Scale label line
    let mut labels = vec![' '; bar_w];
    place_label(&mut labels, 0, "0m");
    let trig_lbl = format!("{}m (pulse)", trigger_secs / 60);
    if trig_pos + trig_lbl.len() < bar_w.saturating_sub(8) {
        place_label(&mut labels, trig_pos.saturating_sub(2), &trig_lbl);
    }
    let end_lbl = format!("{}m", window_secs / 60);
    place_label(&mut labels, bar_w.saturating_sub(end_lbl.len()), &end_lbl);
    let label_line = Line::from(Span::styled(
        labels.into_iter().collect::<String>(),
        theme.muted(),
    ));

    // Bar line
    let mut spans = Vec::with_capacity(bar_w);
    for i in 0..bar_w {
        if i == cur_pos {
            spans.push(Span::styled("●", fill_style));
        } else if i == bar_w - 1 {
            spans.push(Span::styled("▏", theme.rule()));
        } else if i == trig_pos {
            spans.push(Span::styled("◈", Style::default().fg(theme.pulse)));
        } else if i < cur_pos {
            spans.push(Span::styled("━", fill_style));
        } else {
            spans.push(Span::styled("─", theme.rule()));
        }
    }
    (label_line, Line::from(spans))
}

fn place_label(buf: &mut [char], start: usize, text: &str) {
    for (idx, ch) in text.chars().enumerate() {
        if let Some(slot) = buf.get_mut(start + idx) {
            *slot = ch;
        }
    }
}

/// High-resolution borderless Braille chart with dashed idle threshold line.
#[allow(clippy::too_many_arguments)]
pub fn render_braille_chart(
    f: &mut Frame,
    area: Rect,
    title: &str,
    current_label: &str,
    threshold_pct: f64,
    points: &[MetricPoint],
    extract: impl Fn(&MetricPoint) -> f64,
    line_color: ratatui::style::Color,
    theme: &Theme,
) {
    if area.height < 3 || area.width < 20 {
        return;
    }

    let values: Vec<f64> = points.iter().map(&extract).collect();
    let avg = if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    };
    let peak = values.iter().copied().fold(0.0_f64, f64::max);

    let header_area = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: 1,
    };
    let chart_area = Rect {
        x: area.x,
        y: area.y + 1,
        width: area.width,
        height: area.height.saturating_sub(1),
    };

    let stats_text = format!(
        "avg {avg:4.1}%  peak {peak:4.1}%  limit <= {threshold_pct:.0}%"
    );
    let left_text = format!("{title:<6} {current_label}");
    let pad = (area.width as usize).saturating_sub(left_text.len() + stats_text.len());
    let header = Line::from(vec![
        Span::styled(format!("{title:<6} "), theme.bold()),
        Span::styled(current_label.to_string(), theme.text()),
        Span::raw(" ".repeat(pad)),
        Span::styled(stats_text, theme.muted()),
    ]);
    f.render_widget(Paragraph::new(header), header_area);

    let y_max = peak.max(threshold_pct * 2.0).clamp(20.0, 100.0);
    let n = values.len().max(2) as f64;
    let thresh_color = theme.warn;
    let pulse_color = theme.pulse;

    let canvas = Canvas::default()
        .marker(Marker::Braille)
        .x_bounds([0.0, n - 1.0])
        .y_bounds([0.0, y_max])
        .paint(move |ctx| {
            // Dashed threshold reference line.
            let segments = 24;
            let seg_len = (n - 1.0) / segments as f64;
            for i in (0..segments).step_by(2) {
                let x1 = i as f64 * seg_len;
                let x2 = ((i + 1) as f64 * seg_len).min(n - 1.0);
                ctx.draw(&CanvasLine {
                    x1,
                    y1: threshold_pct,
                    x2,
                    y2: threshold_pct,
                    color: thresh_color,
                });
            }

            // Metric polyline.
            for idx in 1..values.len() {
                let x1 = (idx - 1) as f64;
                let y1 = values[idx - 1].clamp(0.0, y_max);
                let x2 = idx as f64;
                let y2 = values[idx].clamp(0.0, y_max);
                let c = if points.get(idx).map(|p| p.pulsed).unwrap_or(false) {
                    pulse_color
                } else {
                    line_color
                };
                ctx.draw(&CanvasLine {
                    x1,
                    y1,
                    x2,
                    y2,
                    color: c,
                });
            }
        });

    f.render_widget(canvas, chart_area);
}

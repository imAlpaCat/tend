use crate::protocol::MetricPoint;
use crate::tui::theme::Theme;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Widget};

const SPARK_BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Braille dot bitmask lookup: [col (0=left, 1=right)][row (0=top .. 3=bottom)].
const BRAILLE_BITS: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];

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

/// btop / nvtop inspired framed box with sub-pixel filled Braille area graph,
/// Y-axis labels, dashed idle-threshold reference line, and embedded time-axis footer.
#[allow(clippy::too_many_arguments)]
pub fn render_framed_braille_panel(
    f: &mut Frame,
    area: Rect,
    title: &str,
    subtitle: &str,
    threshold_pct: f64,
    window_label: &str,
    points: &[MetricPoint],
    extract: impl Fn(&MetricPoint) -> f64,
    graph_color: Color,
    theme: &Theme,
) {
    if area.height < 5 || area.width < 28 {
        return;
    }

    let values: Vec<f64> = points.iter().map(&extract).collect();
    let pulsed: Vec<bool> = points.iter().map(|p| p.pulsed).collect();
    let avg = if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    };
    let peak = values.iter().copied().fold(0.0_f64, f64::max);

    // Top-left title: " CPU · 1.8% (0.25/14.0c) "
    let title_left = Line::from(vec![
        Span::raw(" "),
        Span::styled(title.to_string(), theme.bold()),
        Span::styled(format!(" · {subtitle} "), theme.text()),
    ]);

    // Top-right stats: adapt verbosity to panel width so borders always retain breathing room.
    let stats_right = if area.width >= 68 {
        Line::from(vec![
            Span::styled(
                format!(" avg {avg:.1}% · peak {peak:.1}% · "),
                theme.muted(),
            ),
            Span::styled(
                format!("<={threshold_pct:.0}% "),
                Style::default().fg(theme.warn),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(format!(" avg {avg:.1}% · "), theme.muted()),
            Span::styled(
                format!("<={threshold_pct:.0}% "),
                Style::default().fg(theme.warn),
            ),
        ])
    };

    // Bottom embedded time axis matching btop/nvtop feel.
    let (t_start, t_mid) = match window_label {
        "15m" => ("-15m", "-7.5m"),
        "1h" => ("-60m", "-30m"),
        "6h" => ("-6h", "-3h"),
        "24h" => ("-24h", "-12h"),
        _ => ("-60m", "-30m"),
    };
    let time_left = Line::from(Span::styled(format!(" {t_start} "), theme.muted()));
    let time_mid = Line::from(Span::styled(format!(" {t_mid} "), theme.muted()));
    let time_right = Line::from(Span::styled(" now ", theme.muted()));

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme.rule())
        .title_top(title_left)
        .title_top(stats_right.right_aligned())
        .title_bottom(time_left)
        .title_bottom(time_mid.centered())
        .title_bottom(time_right.right_aligned());

    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.height < 2 || inner.width < 12 {
        return;
    }

    let widget = BrailleAreaWidget {
        values,
        pulsed,
        y_max: 100.0,
        threshold_pct,
        graph_color,
        pulse_color: theme.pulse,
        threshold_color: theme.warn,
        axis_style: theme.muted(),
        no_color: theme.no_color,
    };
    f.render_widget(widget, inner);
}

struct BrailleAreaWidget {
    values: Vec<f64>,
    pulsed: Vec<bool>,
    y_max: f64,
    threshold_pct: f64,
    graph_color: Color,
    pulse_color: Color,
    threshold_color: Color,
    axis_style: Style,
    no_color: bool,
}

impl Widget for BrailleAreaWidget {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.height < 2 || area.width < 10 {
            return;
        }

        // Left 5 columns reserved for crisp Y-axis ticks ("100%│", " 50%│", "  0%│").
        let axis_w: u16 = 5;
        let plot_x = area.x + axis_w;
        let plot_w = area.width.saturating_sub(axis_w) as usize;
        let plot_h = area.height as usize;
        if plot_w < 4 || plot_h < 2 {
            return;
        }

        // Render Y-axis labels and subtle vertical separator.
        let mid_row = plot_h / 2;
        for r in 0..plot_h {
            let y = area.y + r as u16;
            let label = if r == 0 {
                "100%"
            } else if r == plot_h - 1 {
                "  0%"
            } else if r == mid_row && plot_h >= 4 {
                " 50%"
            } else {
                "    "
            };
            buf.set_string(area.x, y, label, self.axis_style);
            buf.set_string(area.x + 4, y, "│", self.axis_style);
        }

        // Resample series to 2 sub-pixel columns per terminal character cell.
        let sub_cols = plot_w * 2;
        let total_sub_rows = plot_h * 4;
        let sampled = resample_series(&self.values, &self.pulsed, sub_cols);

        // Compute threshold sub-pixel row (measured from top: 0 = y_max, total_sub_rows-1 = 0).
        let thresh_from_bottom = ((self.threshold_pct / self.y_max).clamp(0.0, 1.0)
            * (total_sub_rows.saturating_sub(1)) as f64)
            .round() as usize;
        let thresh_sub_y = total_sub_rows
            .saturating_sub(1)
            .saturating_sub(thresh_from_bottom);

        for cx in 0..plot_w {
            let s0 = sampled[cx * 2];
            let s1 = sampled[cx * 2 + 1];

            let h0 = value_to_sub_height(s0.0, self.y_max, total_sub_rows);
            let h1 = value_to_sub_height(s1.0, self.y_max, total_sub_rows);
            let cell_pulsed = s0.1 || s1.1;

            for cy in 0..plot_h {
                let mut mask: u8 = 0;
                let mut has_data_dot = false;
                let mut has_thresh_dot = false;

                for sub_r in 0..4 {
                    let global_sub_y = cy * 4 + sub_r;
                    let from_bottom = total_sub_rows
                        .saturating_sub(1)
                        .saturating_sub(global_sub_y);

                    // Left sub-column (col 0)
                    if h0 > 0 && from_bottom < h0 {
                        mask |= BRAILLE_BITS[0][sub_r];
                        has_data_dot = true;
                    } else if global_sub_y == thresh_sub_y && cx.is_multiple_of(2) {
                        mask |= BRAILLE_BITS[0][sub_r];
                        has_thresh_dot = true;
                    }

                    // Right sub-column (col 1)
                    if h1 > 0 && from_bottom < h1 {
                        mask |= BRAILLE_BITS[1][sub_r];
                        has_data_dot = true;
                    } else if global_sub_y == thresh_sub_y && cx.is_multiple_of(2) {
                        mask |= BRAILLE_BITS[1][sub_r];
                        has_thresh_dot = true;
                    }
                }

                if mask != 0 {
                    let ch = char::from_u32(0x2800 | mask as u32).unwrap_or(' ');
                    let style = if has_data_dot {
                        if self.no_color {
                            if cell_pulsed {
                                Style::default().add_modifier(Modifier::BOLD)
                            } else {
                                Style::default()
                            }
                        } else if cell_pulsed {
                            Style::default().fg(self.pulse_color)
                        } else {
                            Style::default().fg(self.graph_color)
                        }
                    } else if has_thresh_dot {
                        if self.no_color {
                            Style::default().add_modifier(Modifier::DIM)
                        } else {
                            Style::default().fg(self.threshold_color)
                        }
                    } else {
                        Style::default()
                    };

                    let cell = &mut buf[(plot_x + cx as u16, area.y + cy as u16)];
                    cell.set_char(ch);
                    cell.set_style(style);
                }
            }
        }
    }
}

fn value_to_sub_height(val: f64, y_max: f64, total_sub_rows: usize) -> usize {
    if val <= 0.05 {
        return 0;
    }
    let ratio = (val / y_max).clamp(0.0, 1.0);
    // Guarantee any non-zero activity shows at least 1 crisp bottom sub-pixel dot.
    ((ratio * total_sub_rows as f64).round() as usize).clamp(1, total_sub_rows)
}

/// Linearly resample arbitrary history length into exact `target_len` sub-columns,
/// right-aligning recent samples so live curves flow smoothly from right to left like btop.
fn resample_series(values: &[f64], pulsed: &[bool], target_len: usize) -> Vec<(f64, bool)> {
    if target_len == 0 {
        return Vec::new();
    }
    if values.is_empty() {
        return vec![(0.0, false); target_len];
    }
    if values.len() == 1 {
        let mut out = vec![(0.0, false); target_len];
        out[target_len - 1] = (values[0], pulsed.first().copied().unwrap_or(false));
        return out;
    }

    let mut out = Vec::with_capacity(target_len);
    let src_max = (values.len() - 1) as f64;
    let dst_max = (target_len - 1).max(1) as f64;
    for i in 0..target_len {
        let pos = (i as f64 / dst_max) * src_max;
        let lo = pos.floor() as usize;
        let hi = (lo + 1).min(values.len() - 1);
        let frac = pos - lo as f64;
        let v = values[lo] * (1.0 - frac) + values[hi] * frac;
        let p =
            pulsed.get(lo).copied().unwrap_or(false) || pulsed.get(hi).copied().unwrap_or(false);
        out.push((v, p));
    }
    out
}

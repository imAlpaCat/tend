use crate::protocol::DaemonState;
use ratatui::style::{Color, Modifier, Style};
use std::env;

/// Editorial Calm color palette with automatic TrueColor / ANSI-16 / NO_COLOR degradation.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub no_color: bool,
    pub text: Color,
    pub muted: Color,
    pub rule: Color,
    pub active: Color,
    pub watch: Color,
    pub warn: Color,
    pub danger: Color,
    pub pulse: Color,
    pub paused: Color,
}

impl Theme {
    pub fn detect(force_no_color: bool) -> Self {
        let no_color = force_no_color
            || env::var_os("NO_COLOR").is_some()
            || matches!(env::var("TERM").as_deref(), Ok("dumb"));
        if no_color {
            return Self::monochrome();
        }
        let truecolor = matches!(
            env::var("COLORTERM").as_deref(),
            Ok("truecolor") | Ok("24bit")
        );
        if truecolor {
            Self::editorial_truecolor()
        } else {
            Self::editorial_ansi16()
        }
    }

    pub fn editorial_truecolor() -> Self {
        Self {
            no_color: false,
            text: Color::Rgb(244, 244, 245),   // #F4F4F5
            muted: Color::Rgb(156, 163, 175),  // #9CA3AF
            rule: Color::Rgb(63, 63, 70),      // #3F3F46
            active: Color::Rgb(110, 231, 183), // #6EE7B7 sage green
            watch: Color::Rgb(147, 197, 253),  // #93C5FD calm ice blue
            warn: Color::Rgb(229, 169, 60),    // #E5A93C warm amber
            danger: Color::Rgb(248, 113, 113), // #F87171 soft coral red
            pulse: Color::Rgb(56, 189, 248),   // #38BDF8 pulse sky
            paused: Color::Rgb(161, 161, 170), // #A1A1AA neutral zinc
        }
    }

    pub fn editorial_ansi16() -> Self {
        Self {
            no_color: false,
            text: Color::Reset,
            muted: Color::DarkGray,
            rule: Color::DarkGray,
            active: Color::Green,
            watch: Color::Blue,
            warn: Color::Yellow,
            danger: Color::Red,
            pulse: Color::Cyan,
            paused: Color::Gray,
        }
    }

    pub fn monochrome() -> Self {
        Self {
            no_color: true,
            text: Color::Reset,
            muted: Color::Reset,
            rule: Color::Reset,
            active: Color::Reset,
            watch: Color::Reset,
            warn: Color::Reset,
            danger: Color::Reset,
            pulse: Color::Reset,
            paused: Color::Reset,
        }
    }

    pub fn text(&self) -> Style {
        Style::default().fg(self.text)
    }

    pub fn bold(&self) -> Style {
        Style::default().fg(self.text).add_modifier(Modifier::BOLD)
    }

    pub fn muted(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.muted)
        }
    }

    pub fn rule(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.rule)
        }
    }

    pub fn state_style(&self, state: DaemonState) -> Style {
        let color = match state {
            DaemonState::Active => self.active,
            DaemonState::IdleWatch => self.watch,
            DaemonState::AtRisk => self.warn,
            DaemonState::KeepingWarm => self.pulse,
            DaemonState::Yielding => self.active,
            DaemonState::Paused => self.paused,
        };
        Style::default().fg(color).add_modifier(Modifier::BOLD)
    }

    pub fn state_glyph(&self, state: DaemonState, tick: u64) -> &'static str {
        match state {
            DaemonState::Active => "●",
            DaemonState::IdleWatch => "●",
            DaemonState::AtRisk => "▲",
            DaemonState::KeepingWarm => {
                if tick.is_multiple_of(2) {
                    "●"
                } else {
                    "◐"
                }
            }
            DaemonState::Yielding => "◈",
            DaemonState::Paused => "◇",
        }
    }
}

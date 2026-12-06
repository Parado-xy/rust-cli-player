//! Adaptive Light / Dark color theme aligned with the desktop system preference.

use crate::config::ThemeMode;
use ratatui::style::Color;
use std::process::Command;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub bg_base: Color,
    pub bg_surface: Color,
    pub bg_highlight: Color,
    pub border_muted: Color,
    pub border_dim: Color,
    pub text_primary: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub teal: Color,
    pub emerald: Color,
    pub amber: Color,
}

impl Theme {
    pub const DARK: Self = Self {
        bg_base: Color::Rgb(14, 18, 27),
        bg_surface: Color::Rgb(21, 27, 40),
        bg_highlight: Color::Rgb(34, 44, 68),
        border_muted: Color::Rgb(46, 58, 84),
        border_dim: Color::Rgb(34, 42, 62),
        text_primary: Color::Rgb(236, 241, 250),
        text_muted: Color::Rgb(138, 150, 178),
        accent: Color::Rgb(124, 92, 255),
        teal: Color::Rgb(34, 211, 238),
        emerald: Color::Rgb(34, 197, 94),
        amber: Color::Rgb(245, 158, 11),
    };

    pub const LIGHT: Self = Self {
        bg_base: Color::Rgb(244, 246, 251),
        bg_surface: Color::Rgb(255, 255, 255),
        bg_highlight: Color::Rgb(230, 236, 248),
        border_muted: Color::Rgb(203, 213, 229),
        border_dim: Color::Rgb(220, 227, 238),
        text_primary: Color::Rgb(20, 26, 40),
        text_muted: Color::Rgb(100, 114, 140),
        accent: Color::Rgb(109, 74, 255),
        teal: Color::Rgb(8, 145, 178),
        emerald: Color::Rgb(22, 163, 74),
        amber: Color::Rgb(217, 119, 6),
    };

    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self::DARK,
            ThemeMode::Light => Self::LIGHT,
            ThemeMode::Auto => {
                if detect_system_dark() {
                    Self::DARK
                } else {
                    Self::LIGHT
                }
            }
        }
    }
}

/// Detect whether the host desktop prefers a dark color scheme.
/// Checks GNOME `color-scheme`, `GTK_THEME`, then `COLORFGBG`; defaults to dark.
pub fn detect_system_dark() -> bool {
    if let Ok(out) = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
            if s.contains("prefer-dark") {
                return true;
            }
            if s.contains("prefer-light") || s.contains("default") {
                return false;
            }
        }
    }
    if let Ok(gtk) = std::env::var("GTK_THEME") {
        let lower = gtk.to_ascii_lowercase();
        if lower.contains("dark") {
            return true;
        }
        if lower.contains("light") {
            return false;
        }
    }
    if let Ok(cfg) = std::env::var("COLORFGBG") {
        if let Some(bg) = cfg.rsplit(';').next().and_then(|v| v.parse::<u8>().ok()) {
            return bg < 7;
        }
    }
    true
}

use std::env;
use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use serde::Deserialize;

use crate::locale::Locale;

const DEFAULT_TOML: &str = include_str!("../config.example.toml");

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct Config {
    pub general: General,
    pub palette: Palette,
    pub fonts: Fonts,
    pub window: Window,
    pub layout: Layout,
    pub history: History,
    #[serde(default)]
    pub dev: Dev,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct General {
    pub language: Locale,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Palette {
    pub background: Color,
    pub surface: Color,
    pub text: Color,
    pub muted: Color,
    pub border: Color,
    pub selected: Color,
    pub accent: Color,
    pub icon: Color,
    pub pin_active: Color,
    pub pin_needle: Color,
    pub image_background: Color,
    pub overlay: Color,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(try_from = "String")]
pub struct Color(pub slint::Color);

impl TryFrom<String> for Color {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        const ERROR: &str = "expected a color in #RRGGBB or #RRGGBBAA format";
        let hex = value.strip_prefix('#').ok_or(ERROR)?;
        if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ERROR);
        }
        let parsed = u32::from_str_radix(hex, 16).map_err(|_| ERROR)?;
        let argb = if hex.len() == 6 {
            0xff00_0000 | parsed
        } else {
            parsed.rotate_right(8)
        };
        Ok(Self(slint::Color::from_argb_encoded(argb)))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fonts {
    pub mono: String,
    pub label_size: u16,
    pub caption_size: u16,
    pub preview_size: u16,
    pub preview_line_height: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub width: i32,
    pub height: i32,
    pub history_share: u8,
    pub min_width: i32,
    pub max_width: i32,
    pub min_height: i32,
    pub max_height: i32,
    pub stacked_at_width: u16,
    pub hide_time_at_width: u16,
    pub stacked_history_share: u8,
    pub min_history_share: u8,
    pub max_history_share: u8,
    pub panel_resize_step: u8,
    pub window_resize_step: u16,
    pub zoom_wheel_step: u16,
    pub zoom_step_factor: f32,
    pub zoom_max_steps: u8,
    pub zoom_out_limit: f32,
    pub zoom_in_limit: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub panel_padding: u16,
    pub panel_padding_right: u16,
    pub panel_padding_bottom: u16,
    pub panel_gap: u16,
    pub toolbar_height: u16,
    pub toolbar_gap: u16,
    pub content_gap: u16,
    pub search_padding: u16,
    pub search_icon_size: u16,
    pub search_icon_gap: u16,
    pub recent_padding: u16,
    pub pin_size: u16,
    pub item_height: u16,
    pub row_gap: u16,
    pub grip_width: u16,
    pub scrollbar_gutter: u16,
    pub scrollbar_vertical_padding: u16,
    pub scrollbar_thumb_vertical_padding: u16,
    pub drag_threshold: u16,
    pub drag_edge: u16,
    pub drag_scroll_step: u16,
    pub corner: u16,
    pub row_corner: u16,
    pub icon_corner: u16,
    pub recent_height: u16,
    pub resize_border_width: u16,
    pub stacked_gap: u16,
    pub preview_padding: u16,
    pub preview_compact_at_width: u16,
    pub confirmation_width: u16,
    pub resize_handle_length: u16,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct History {
    pub max_entries: usize,
    pub max_mib: u32,
    pub max_age_days: u32,
    pub age_from: AgeFrom,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgeFrom {
    Added,
    LastCopy,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Dev {
    pub read_timeout_ms: u32,
    pub max_pending_reads: usize,
    pub max_text_mib: u16,
    pub max_png_mib: u16,
    pub max_decode_mib: u16,
    pub ipc_startup_timeout_ms: u32,
    pub ipc_io_timeout_ms: u32,
    pub ipc_retry_delay_ms: u32,
    pub niri_ipc_timeout_ms: u32,
    pub niri_reply_limit_kib: u32,
    pub paste_focus_timeout_ms: u32,
    pub paste_retry_delay_ms: u32,
    pub sqlite_busy_timeout_ms: u32,
    pub storage_poll_interval_ms: u32,
    pub history_cleanup_interval_ms: u32,
    pub thumbnail_size: u16,
    pub thumbnail_cache_entries: usize,
    pub file_thumbnail_width: u16,
    pub file_thumbnail_height: u16,
    pub preview_block_bytes: usize,
    pub summary_chars: u16,
    pub drag_interval_ms: u16,
}

impl Default for Dev {
    fn default() -> Self {
        Self {
            read_timeout_ms: 3000,
            max_pending_reads: 16,
            max_text_mib: 10,
            max_png_mib: 100,
            max_decode_mib: 256,
            ipc_startup_timeout_ms: 5000,
            ipc_io_timeout_ms: 2000,
            ipc_retry_delay_ms: 25,
            niri_ipc_timeout_ms: 40,
            niri_reply_limit_kib: 1024,
            paste_focus_timeout_ms: 250,
            paste_retry_delay_ms: 8,
            sqlite_busy_timeout_ms: 3000,
            storage_poll_interval_ms: 1000,
            history_cleanup_interval_ms: 60_000,
            thumbnail_size: 64,
            thumbnail_cache_entries: 64,
            file_thumbnail_width: 320,
            file_thumbnail_height: 180,
            preview_block_bytes: 2048,
            summary_chars: 240,
            drag_interval_ms: 16,
        }
    }
}

impl Dev {
    pub fn max_text_bytes(self) -> usize {
        usize::from(self.max_text_mib) * 1024 * 1024
    }

    pub fn max_png_bytes(self) -> usize {
        usize::from(self.max_png_mib) * 1024 * 1024
    }

    pub fn max_decode_bytes(self) -> u64 {
        u64::from(self.max_decode_mib) * 1024 * 1024
    }

    fn validate(self) -> Result<(), String> {
        let positive = [
            ("read_timeout_ms", u64::from(self.read_timeout_ms)),
            ("max_pending_reads", self.max_pending_reads as u64),
            ("max_text_mib", u64::from(self.max_text_mib)),
            ("max_png_mib", u64::from(self.max_png_mib)),
            ("max_decode_mib", u64::from(self.max_decode_mib)),
            (
                "ipc_startup_timeout_ms",
                u64::from(self.ipc_startup_timeout_ms),
            ),
            ("ipc_io_timeout_ms", u64::from(self.ipc_io_timeout_ms)),
            ("ipc_retry_delay_ms", u64::from(self.ipc_retry_delay_ms)),
            ("niri_ipc_timeout_ms", u64::from(self.niri_ipc_timeout_ms)),
            ("niri_reply_limit_kib", u64::from(self.niri_reply_limit_kib)),
            (
                "paste_focus_timeout_ms",
                u64::from(self.paste_focus_timeout_ms),
            ),
            ("paste_retry_delay_ms", u64::from(self.paste_retry_delay_ms)),
            (
                "storage_poll_interval_ms",
                u64::from(self.storage_poll_interval_ms),
            ),
            (
                "history_cleanup_interval_ms",
                u64::from(self.history_cleanup_interval_ms),
            ),
            ("thumbnail_size", u64::from(self.thumbnail_size)),
            (
                "thumbnail_cache_entries",
                self.thumbnail_cache_entries as u64,
            ),
            ("file_thumbnail_width", u64::from(self.file_thumbnail_width)),
            (
                "file_thumbnail_height",
                u64::from(self.file_thumbnail_height),
            ),
            ("summary_chars", u64::from(self.summary_chars)),
            ("drag_interval_ms", u64::from(self.drag_interval_ms)),
        ];
        if let Some((name, _)) = positive.iter().find(|(_, value)| *value == 0) {
            return Err(format!("Dev.{name} must be positive"));
        }
        if self.preview_block_bytes < 4 {
            return Err("Dev.preview_block_bytes must be at least 4".into());
        }
        if i32::try_from(self.sqlite_busy_timeout_ms).is_err() {
            return Err("Dev.sqlite_busy_timeout_ms exceeds the SQLite timeout range".into());
        }
        let largest_input = self.max_text_mib.max(self.max_png_mib);
        if u64::from(largest_input) * 1024 * 1024 >= isize::MAX as u64 {
            return Err("Dev input limits exceed the platform's allocation range".into());
        }
        Ok(())
    }
}

impl Config {
    pub fn load() -> Self {
        Self::load_from(config_path().as_deref())
    }

    fn load_from(path: Option<&Path>) -> Self {
        let invalid = if let Some(path) = path {
            match fs::read_to_string(path) {
                Ok(contents) => match Self::parse(&contents) {
                    Ok(config) => return config,
                    Err(error) => {
                        eprintln!(
                            "clipboard-manager: Invalid configuration {}: {error}",
                            path.display()
                        );
                        true
                    }
                },
                Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                Err(error) => {
                    eprintln!(
                        "clipboard-manager: Failed to read configuration {}: {error}",
                        path.display()
                    );
                    true
                }
            }
        } else {
            false
        };
        let mut defaults = Self::parse("").expect("the bundled configuration is valid");
        if invalid {
            // Falling back to tighter limits could delete entries kept by the user's policy.
            defaults.history.max_entries = 0;
            defaults.history.max_mib = 0;
            defaults.history.max_age_days = 0;
        }
        defaults
    }

    fn parse(contents: &str) -> Result<Self, Box<dyn Error>> {
        let mut settings = toml::Table::from_str(DEFAULT_TOML)?;
        for (name, value) in toml::Table::from_str(contents)? {
            match (settings.get_mut(&name), value) {
                (Some(toml::Value::Table(defaults)), toml::Value::Table(overrides)) => {
                    defaults.extend(overrides);
                }
                (_, value) => {
                    settings.insert(name, value);
                }
            }
        }

        let config: Self = settings.try_into()?;
        if config.window.width <= 0 || config.window.height <= 0 {
            return Err("Window.width and Window.height must be positive".into());
        }
        let window = &config.window;
        if window.min_width <= 0
            || window.min_height <= 0
            || (window.max_width != 0 && window.max_width < window.min_width)
            || (window.max_height != 0 && window.max_height < window.min_height)
        {
            return Err("Window limits must be positive and ordered, or 0 for no maximum".into());
        }
        if !(1..100).contains(&window.min_history_share)
            || !(window.min_history_share..100).contains(&window.max_history_share)
            || !(window.min_history_share..=window.max_history_share)
                .contains(&window.history_share)
            || !(1..100).contains(&window.stacked_history_share)
            || !(1..100).contains(&window.panel_resize_step)
            || window.window_resize_step == 0
        {
            return Err("Window history shares and resize steps are out of range".into());
        }
        if window.zoom_wheel_step == 0
            || window.zoom_max_steps == 0
            || [
                window.zoom_step_factor,
                window.zoom_in_limit,
                window.zoom_out_limit,
            ]
            .iter()
            .any(|factor| !factor.is_finite() || *factor < 1.0)
        {
            return Err(
                "Window zoom steps must be positive and zoom factors must be finite and at least 1"
                    .into(),
            );
        }
        if [
            config.fonts.label_size,
            config.fonts.caption_size,
            config.fonts.preview_size,
        ]
        .contains(&0)
        {
            return Err("Font sizes must be positive".into());
        }
        if !config.fonts.preview_line_height.is_finite() || config.fonts.preview_line_height <= 0.0
        {
            return Err("Fonts.preview_line_height must be positive and finite".into());
        }
        if config.layout.item_height <= config.layout.row_gap {
            return Err("Layout.item_height must exceed Layout.row_gap".into());
        }
        config.dev.validate()?;
        Ok(config)
    }
}

pub fn millis(value: u32) -> Duration {
    Duration::from_millis(value.into())
}

fn config_path() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".config"))
        })
        .map(|home| home.join("clipboard-manager/config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_configuration_uses_bundled_defaults() {
        let config = Config::parse(
            "[Palette]\naccent = '#ff800080'\n[Fonts]\nmono = 'JetBrains Mono'\n[Window]\nwidth = 840",
        )
        .unwrap();
        assert_eq!(
            config.palette.accent.0,
            slint::Color::from_argb_encoded(0x80ff_8000)
        );
        assert_eq!(
            config.palette.background.0,
            slint::Color::from_argb_encoded(0xff00_0000)
        );
        assert_eq!(
            config.palette.surface.0,
            slint::Color::from_argb_encoded(0xff04_100f)
        );
        assert_eq!(config.fonts.mono, "JetBrains Mono");
        assert_eq!(config.window.width, 840);
        assert_eq!(config.window.height, 440);
        assert_eq!(config.general.language, Locale::English);
        assert_eq!(millis(config.dev.read_timeout_ms), Duration::from_secs(3));
    }

    #[test]
    fn interface_language_can_be_overridden_without_changing_other_settings() {
        let config = Config::parse("[General]\nlanguage = 'ru-RU'").unwrap();
        assert_eq!(config.general.language, Locale::Russian);
        assert_eq!(
            config.general.language.get_string("app-title"),
            "Менеджер буфера обмена"
        );

        let config =
            Config::parse("[General]\nlanguage = 'unknown'\n[History]\nmax_entries = 7").unwrap();
        assert_eq!(config.general.language, Locale::English);
        assert_eq!(config.history.max_entries, 7);
    }

    #[test]
    fn clipboard_timeout_can_be_overridden() {
        let config = Config::parse("[Dev]\nread_timeout_ms = 1500").unwrap();
        assert_eq!(
            millis(config.dev.read_timeout_ms),
            Duration::from_millis(1500)
        );
        assert_eq!(config.dev.max_pending_reads, 16);
    }

    #[test]
    fn history_limits_can_be_overridden_independently() {
        let config =
            Config::parse("[History]\nmax_mib = 0\nmax_age_days = 7\nage_from = 'last_copy'")
                .unwrap();
        assert_eq!(config.history.max_entries, 1000);
        assert_eq!(config.history.max_mib, 0);
        assert_eq!(config.history.max_age_days, 7);
        assert!(matches!(config.history.age_from, AgeFrom::LastCopy));
    }

    #[test]
    fn unreadable_settings_do_not_trigger_history_cleanup() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        assert_eq!(Config::load_from(Some(&path)).history.max_entries, 1000);

        fs::write(&path, "[History]\nmax_entries = -1").unwrap();
        let config = Config::load_from(Some(&path));
        assert_eq!(config.history.max_entries, 0);
        assert_eq!(config.history.max_mib, 0);
        assert_eq!(config.history.max_age_days, 0);
    }

    #[test]
    fn invalid_overrides_are_rejected() {
        for contents in [
            "[Palette]\naccent = '#+12345'",
            "[Fonts]\npreview_size = 0",
            "[Window]\nwidth = -1",
            "[Window]\nhistory_share = 80",
            "[Dev]\nread_timeout_ms = 0",
            "[Dev]\nread_timeout = 1000",
        ] {
            assert!(Config::parse(contents).is_err(), "{contents}");
        }
    }
}

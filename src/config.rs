mod dev;
mod history;
pub(crate) mod ui;

use std::env;
use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::Deserialize;

pub use self::dev::{Dev, millis};
pub(crate) use self::history::HistoryLimits;
pub use self::history::{AgeFrom, History};
use self::ui::{Fonts, General, Layout, Palette, Window};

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
            defaults.history.disable_cleanup();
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
        ui::validate(&config)?;
        config.dev.validate()?;
        Ok(config)
    }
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
    use std::time::Duration;

    use crate::locale::Locale;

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

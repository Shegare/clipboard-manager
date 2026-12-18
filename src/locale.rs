use std::borrow::Cow;
use std::collections::HashMap;

use fluent_templates::fluent_bundle::FluentValue;
use fluent_templates::{LanguageIdentifier, Loader, langid, static_loader};
use serde::{Deserialize, Deserializer};

const DEFAULT_LANGUAGE: &str = "en-US";
const ENGLISH: LanguageIdentifier = langid!("en-US");
const RUSSIAN: LanguageIdentifier = langid!("ru-RU");

static_loader! {
    static LOCALES = {
        locales: "assets/locale",
        fallback_language: "en-US",
        customise: |bundle| bundle.set_use_isolating(false),
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Locale {
    #[default]
    English,
    Russian,
}

impl<'de> Deserialize<'de> for Locale {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let language = String::deserialize(deserializer)?;
        let locale = match language.as_str() {
            DEFAULT_LANGUAGE => Self::English,
            "ru-RU" => Self::Russian,
            _ => {
                eprintln!(
                    "clipboard-manager: Unsupported language {language:?}. Using {DEFAULT_LANGUAGE}."
                );
                Self::default()
            }
        };
        Ok(locale)
    }
}

impl Locale {
    pub fn get_string(self, key: &str) -> String {
        self.lookup(key, None)
    }

    pub fn get_string_with_args<'a, K: Into<Cow<'static, str>>>(
        self,
        key: &str,
        values: impl IntoIterator<Item = (K, FluentValue<'a>)>,
    ) -> String {
        let args = values
            .into_iter()
            .map(|(name, value)| (name.into(), value))
            .collect();
        self.lookup(key, Some(&args))
    }

    fn lookup(
        self,
        key: &str,
        args: Option<&HashMap<Cow<'static, str>, FluentValue<'_>>>,
    ) -> String {
        let language = match self {
            Self::English => &ENGLISH,
            Self::Russian => &RUSSIAN,
        };
        LOCALES
            .try_lookup_complete(language, key, args)
            .unwrap_or_else(|| {
                eprintln!("clipboard-manager: Missing translation for {key:?}.");
                key.to_owned()
            })
    }
}

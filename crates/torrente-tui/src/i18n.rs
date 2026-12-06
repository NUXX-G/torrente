//! Translations from embedded TOML files (`i18n/<lang>.toml`).

use std::collections::HashMap;

use torrente_core::config::Language;

const EN: &str = include_str!("../i18n/en.toml");
const ES: &str = include_str!("../i18n/es.toml");

#[derive(Debug, Clone)]
pub struct I18n {
    lang: &'static str,
    strings: HashMap<String, String>,
    fallback: HashMap<String, String>,
}

fn parse(src: &str) -> HashMap<String, String> {
    toml::from_str(src).expect("embedded translation file is valid TOML")
}

/// Language from the configuration, or from the system locale when set to auto.
pub fn resolve(lang: Language) -> &'static str {
    match lang {
        Language::Es => "es",
        Language::En => "en",
        Language::Auto => {
            let loc = sys_locale::get_locale().unwrap_or_default().to_lowercase();
            if loc.starts_with("es") {
                "es"
            } else {
                "en"
            }
        }
    }
}

impl I18n {
    pub fn new(lang: &'static str) -> Self {
        let fallback = parse(EN);
        let strings = match lang {
            "es" => parse(ES),
            _ => fallback.clone(),
        };
        I18n {
            lang,
            strings,
            fallback,
        }
    }

    pub fn lang(&self) -> &'static str {
        self.lang
    }

    /// Translated text for `key`; the English text, or the key itself, when missing.
    pub fn t<'a>(&'a self, key: &'a str) -> &'a str {
        self.strings
            .get(key)
            .or_else(|| self.fallback.get(key))
            .map(String::as_str)
            .unwrap_or(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_languages_have_the_same_keys() {
        let en = parse(EN);
        let es = parse(ES);
        let mut missing: Vec<_> = en.keys().filter(|k| !es.contains_key(*k)).collect();
        missing.extend(es.keys().filter(|k| !en.contains_key(*k)));
        assert!(missing.is_empty(), "keys not in both files: {missing:?}");
    }

    #[test]
    fn lookup_and_fallback() {
        let i = I18n::new("es");
        assert_eq!(i.t("screen.settings"), "Ajustes");
        assert_eq!(i.t("no.such.key"), "no.such.key");
        assert_eq!(I18n::new("en").t("screen.settings"), "Settings");
    }
}

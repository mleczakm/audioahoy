//! Shared with Android. Only presentation changes when the language is switched.
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{LazyLock, atomic::{AtomicUsize, Ordering}};

#[derive(Deserialize)]
pub struct Language {
    pub code: String,
    pub name: String,
    strings: HashMap<String, String>,
}

static CATALOG: LazyLock<Vec<Language>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../i18n/catalog.json")).expect("invalid language catalog")
});
static SELECTED: AtomicUsize = AtomicUsize::new(0);

pub fn languages() -> &'static [Language] {
    CATALOG.as_slice()
}

pub fn select(code: &str) -> &'static str {
    let index = |code: &str| languages().iter().position(|l| l.code == code);
    let i = index(code).or_else(|| index(env!("BRAND_LOCALE"))).unwrap_or(0);
    SELECTED.store(i, Ordering::Relaxed);
    &languages()[i].code
}

pub fn tr(key: &str) -> &str {
    let all = languages();
    all[SELECTED.load(Ordering::Relaxed)].strings.get(key)
        .or_else(|| all[0].strings.get(key))
        .map_or(key, String::as_str)
}

// Preset labels and errors originate in the shared engine. Leave unknown
// third-party diagnostics intact and never send translated strings on the wire.
pub fn translate(original: &str) -> &str {
    languages()[0].strings.iter().find(|(_, value)| value.as_str() == original)
        .map_or(original, |(key, _)| tr(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_language_and_recover_from_unknown_preference() {
        for language in languages() {
            select(&language.code);
            assert_eq!(tr("connect"), language.strings["connect"]);
            assert_eq!(translate("Wrong code"), language.strings["wrong_code"]);
            assert_eq!(translate("custom"), "custom");
        }
        assert_eq!(select("invalid"), env!("BRAND_LOCALE"));
    }
}

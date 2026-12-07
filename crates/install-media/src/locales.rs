//! The language, region and keyboard tags the answer file may use. A tag outside this table is
//! refused, so nothing typed by the UI ever reaches the XML as a locale.

/// One selectable locale.
pub(crate) struct Locale {
    pub tag: &'static str,
    pub name: &'static str,
    /// Usable as the Windows display language.
    pub display_language: bool,
}

const fn l(tag: &'static str, name: &'static str, display_language: bool) -> Locale {
    Locale { tag, name, display_language }
}

pub(crate) const LOCALES: &[Locale] = &[
    l("en-US", "English (United States)", true),
    l("en-GB", "English (United Kingdom)", true),
    l("en-CA", "English (Canada)", false),
    l("en-AU", "English (Australia)", false),
    l("fr-FR", "French (France)", true),
    l("fr-CA", "French (Canada)", true),
    l("de-DE", "German (Germany)", true),
    l("es-ES", "Spanish (Spain)", true),
    l("es-MX", "Spanish (Mexico)", true),
    l("it-IT", "Italian (Italy)", true),
    l("pt-BR", "Portuguese (Brazil)", true),
    l("pt-PT", "Portuguese (Portugal)", true),
    l("nl-NL", "Dutch (Netherlands)", true),
    l("pl-PL", "Polish (Poland)", true),
    l("sv-SE", "Swedish (Sweden)", true),
    l("da-DK", "Danish (Denmark)", true),
    l("nb-NO", "Norwegian (Norway)", true),
    l("fi-FI", "Finnish (Finland)", true),
    l("cs-CZ", "Czech (Czechia)", true),
    l("hu-HU", "Hungarian (Hungary)", true),
    l("tr-TR", "Turkish (Türkiye)", true),
    l("ru-RU", "Russian (Russia)", true),
    l("uk-UA", "Ukrainian (Ukraine)", true),
    l("ja-JP", "Japanese (Japan)", true),
    l("ko-KR", "Korean (Korea)", true),
    l("zh-CN", "Chinese (Simplified, China)", true),
    l("zh-TW", "Chinese (Traditional, Taiwan)", true),
];

/// Finds a locale by tag, ignoring ASCII case. Callers use the table's canonical tag.
pub(crate) fn find(tag: &str) -> Option<&'static Locale> {
    LOCALES.iter().find(|l| l.tag.eq_ignore_ascii_case(tag))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_ignores_case_and_returns_the_canonical_tag() {
        assert_eq!(find("EN-us").unwrap().tag, "en-US");
        assert!(find("xx-XX").is_none());
        assert!(find("").is_none());
    }

    #[test]
    fn tags_are_unique_and_plain() {
        for (i, a) in LOCALES.iter().enumerate() {
            assert!(a.tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
            assert!(LOCALES[i + 1..].iter().all(|b| !b.tag.eq_ignore_ascii_case(a.tag)), "{}", a.tag);
        }
        assert!(!find("en-CA").unwrap().display_language);
    }
}

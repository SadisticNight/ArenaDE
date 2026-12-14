#![forbid(unsafe_code)]

//! Supported UI languages for ArenaDE and its applets.

/// UI language shared across ArenaDE applications.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum Language {
    #[default]
    Es,
    En,
    Ia,
    Eo,
}

impl Language {
    /// All supported languages in display/cycle order.
    pub const ALL: [Self; 4] = [Self::Es, Self::En, Self::Ia, Self::Eo];

    /// Short ISO 639-1 code (`"es"`, `"en"`, `"ia"`, `"eo"`).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Es => "es",
            Self::En => "en",
            Self::Ia => "ia",
            Self::Eo => "eo",
        }
    }

    /// Endonym for display in menus and status notices.
    #[must_use]
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::Es => "Español",
            Self::En => "English",
            Self::Ia => "Interlingua",
            Self::Eo => "Esperanto",
        }
    }

    /// Advances to the next supported language (`Es -> En -> Ia -> Eo -> Es`).
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Es => Self::En,
            Self::En => Self::Ia,
            Self::Ia => Self::Eo,
            Self::Eo => Self::Es,
        }
    }

    /// Parses an ISO code, native/English/Spanish name, or POSIX/BCP-47 locale prefix.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_lowercase();
        match lower.as_str() {
            "es" | "español" | "espanol" | "espaniol" | "spanish" => Some(Self::Es),
            "en" | "english" | "inglés" | "ingles" => Some(Self::En),
            "ia" | "interlingua" => Some(Self::Ia),
            "eo" | "esperanto" => Some(Self::Eo),
            _ => match lower.split(['_', '-', '.', '@']).next() {
                Some("es") => Some(Self::Es),
                Some("en") => Some(Self::En),
                Some("ia") => Some(Self::Ia),
                Some("eo") => Some(Self::Eo),
                _ => None,
            },
        }
    }

    /// Selects the string corresponding to `self` from the 4 supported translations.
    #[must_use]
    pub const fn pick(
        self,
        es: &'static str,
        en: &'static str,
        ia: &'static str,
        eo: &'static str,
    ) -> &'static str {
        match self {
            Self::Es => es,
            Self::En => en,
            Self::Ia => ia,
            Self::Eo => eo,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Language;

    #[test]
    fn default_codes_names_cycle_and_pick_work() {
        assert_eq!(Language::default(), Language::Es);
        assert_eq!(Language::Es.code(), "es");
        assert_eq!(Language::En.code(), "en");
        assert_eq!(Language::Ia.code(), "ia");
        assert_eq!(Language::Eo.code(), "eo");

        assert_eq!(Language::Es.native_name(), "Español");
        assert_eq!(Language::En.native_name(), "English");
        assert_eq!(Language::Ia.native_name(), "Interlingua");
        assert_eq!(Language::Eo.native_name(), "Esperanto");

        let mut cur = Language::Es;
        cur = cur.next();
        assert_eq!(cur, Language::En);
        cur = cur.next();
        assert_eq!(cur, Language::Ia);
        cur = cur.next();
        assert_eq!(cur, Language::Eo);
        cur = cur.next();
        assert_eq!(cur, Language::Es);

        assert_eq!(Language::Es.pick("a", "b", "c", "d"), "a");
        assert_eq!(Language::En.pick("a", "b", "c", "d"), "b");
        assert_eq!(Language::Ia.pick("a", "b", "c", "d"), "c");
        assert_eq!(Language::Eo.pick("a", "b", "c", "d"), "d");
    }

    #[test]
    fn parses_codes_names_locales_and_rejects_unknown() {
        for raw in [
            "es",
            "ES",
            "español",
            "Español",
            "espanol",
            "Spanish",
            "es_PY.UTF-8",
            "es-AR",
        ] {
            assert_eq!(Language::parse(raw), Some(Language::Es), "{raw}");
        }
        for raw in [
            "en",
            "EN",
            "english",
            "English",
            "inglés",
            "INGLÉS",
            "en-US",
            "en_GB.UTF-8",
        ] {
            assert_eq!(Language::parse(raw), Some(Language::En), "{raw}");
        }
        for raw in ["ia", "IA", "Interlingua", "ia_001", "ia-FR"] {
            assert_eq!(Language::parse(raw), Some(Language::Ia), "{raw}");
        }
        for raw in ["eo", "EO", "Esperanto", "eo.UTF-8", "eo_XX"] {
            assert_eq!(Language::parse(raw), Some(Language::Eo), "{raw}");
        }
        for bad in ["", "   ", "fr", "pt_BR", "de-DE", "invalid"] {
            assert_eq!(Language::parse(bad), None, "{bad}");
        }
    }
}

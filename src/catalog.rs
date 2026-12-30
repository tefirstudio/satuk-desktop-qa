#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Turkish,
    English,
}

pub struct Catalog {
    language: Language,
}

impl Catalog {
    pub fn detect() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let mut language = Language::English;
        for name in ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"] {
            if let Some(value) = lookup(name)
                && let Some(tag) = usable_tag(&value)
            {
                language = language_for(&tag);
                break;
            }
        }
        Self { language }
    }

    pub fn language(&self) -> Language {
        self.language
    }

    pub fn usage(&self) -> &'static str {
        match self.language {
            Language::Turkish => {
                "Kullanım: satuk-qa <run|measure|classify|verify|version> [seçenekler]"
            }
            Language::English => "Usage: satuk-qa <run|measure|classify|verify|version> [options]",
        }
    }

    pub fn unknown_command(&self, name: &str) -> String {
        match self.language {
            Language::Turkish => format!("Bilinmeyen komut: {name}"),
            Language::English => format!("Unknown command: {name}"),
        }
    }

    pub fn missing_argument(&self, name: &str) -> String {
        match self.language {
            Language::Turkish => format!("Eksik argüman: {name}"),
            Language::English => format!("Missing argument: {name}"),
        }
    }

    pub fn invalid_resolution(&self, value: &str) -> String {
        match self.language {
            Language::Turkish => format!("Geçersiz çözünürlük: {value} (beklenen WxH)"),
            Language::English => format!("Invalid resolution: {value} (expected WxH)"),
        }
    }

    pub fn missing_command(&self) -> &'static str {
        match self.language {
            Language::Turkish => "Komut belirtilmedi",
            Language::English => "No command was given",
        }
    }

    pub fn error_prefix(&self, message: &str) -> String {
        match self.language {
            Language::Turkish => format!("Hata: {message}"),
            Language::English => format!("Error: {message}"),
        }
    }

    pub fn run_finished(&self, passed: usize, total: usize) -> String {
        match self.language {
            Language::Turkish => format!("Çalıştırma tamamlandı: {passed}/{total} sonuç başarılı"),
            Language::English => format!("Run finished: {passed}/{total} results passed"),
        }
    }

    pub fn evidence_written(&self, path: &str) -> String {
        match self.language {
            Language::Turkish => format!("Kanıt dosyası yazıldı: {path}"),
            Language::English => format!("Evidence written: {path}"),
        }
    }

    pub fn measure_written(&self, path: &str) -> String {
        match self.language {
            Language::Turkish => format!("Ölçüm dosyası yazıldı: {path}"),
            Language::English => format!("Measurements written: {path}"),
        }
    }

    pub fn session_kind(&self) -> &'static str {
        match self.language {
            Language::Turkish => "Oturum türü",
            Language::English => "Session type",
        }
    }

    pub fn reasons_header(&self) -> &'static str {
        match self.language {
            Language::Turkish => "Gerekçeler",
            Language::English => "Reasons",
        }
    }

    pub fn verify_ok(&self) -> &'static str {
        match self.language {
            Language::Turkish => "Doğrulama başarılı",
            Language::English => "Verification passed",
        }
    }

    pub fn verify_findings(&self, count: usize) -> String {
        match self.language {
            Language::Turkish => format!("Doğrulama başarısız: {count} bulgu"),
            Language::English => format!("Verification failed: {count} finding(s)"),
        }
    }

    pub fn verify_schema_invalid(&self) -> &'static str {
        match self.language {
            Language::Turkish => "Şema doğrulaması başarısız",
            Language::English => "Schema validation failed",
        }
    }
}

pub fn active_locale() -> String {
    active_locale_with(|name| std::env::var(name).ok())
}

pub fn active_locale_with(lookup: impl Fn(&str) -> Option<String>) -> String {
    for name in ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"] {
        if let Some(value) = lookup(name) {
            let trimmed = value.trim().to_string();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    "unspecified".to_string()
}

fn usable_tag(value: &str) -> Option<String> {
    let first = value.split(':').next()?.trim().to_string();
    if first.is_empty() || first == "C" || first == "POSIX" {
        None
    } else {
        Some(first)
    }
}

fn language_for(tag: &str) -> Language {
    let primary = tag.split(['.', '_', '@']).next().unwrap_or("");
    if primary.eq_ignore_ascii_case("tr") {
        Language::Turkish
    } else {
        Language::English
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn lookup_with(table: BTreeMap<&str, &str>) -> impl Fn(&str) -> Option<String> {
        move |name: &str| table.get(name).map(|value| value.to_string())
    }

    #[test]
    fn turkish_locale_selects_turkish() {
        let table = BTreeMap::from([("LC_ALL", "tr_TR.UTF-8")]);
        let catalog = Catalog::from_lookup(lookup_with(table));
        assert_eq!(catalog.language(), Language::Turkish);
    }

    #[test]
    fn messages_locale_beats_lang() {
        let table = BTreeMap::from([("LC_MESSAGES", "tr_TR.UTF-8"), ("LANG", "en_US.UTF-8")]);
        let catalog = Catalog::from_lookup(lookup_with(table));
        assert_eq!(catalog.language(), Language::Turkish);
    }

    #[test]
    fn c_locale_falls_through_to_language() {
        let table = BTreeMap::from([("LC_ALL", "C"), ("LANG", "tr_TR.UTF-8")]);
        let catalog = Catalog::from_lookup(lookup_with(table));
        assert_eq!(catalog.language(), Language::Turkish);
    }

    #[test]
    fn language_list_takes_first_entry() {
        let table = BTreeMap::from([("LANGUAGE", "en:tr")]);
        let catalog = Catalog::from_lookup(lookup_with(table));
        assert_eq!(catalog.language(), Language::English);
        let table = BTreeMap::from([("LANGUAGE", "tr:en")]);
        let catalog = Catalog::from_lookup(lookup_with(table));
        assert_eq!(catalog.language(), Language::Turkish);
    }

    #[test]
    fn missing_or_c_locales_fall_back_to_english() {
        let catalog = Catalog::from_lookup(lookup_with(BTreeMap::new()));
        assert_eq!(catalog.language(), Language::English);
        let table = BTreeMap::from([("LC_ALL", "C"), ("LANG", "C")]);
        let catalog = Catalog::from_lookup(lookup_with(table));
        assert_eq!(catalog.language(), Language::English);
    }

    #[test]
    fn turkish_strings_use_correct_i_forms() {
        let table = BTreeMap::from([("LC_ALL", "tr_TR.UTF-8")]);
        let catalog = Catalog::from_lookup(lookup_with(table));
        assert_eq!(catalog.verify_ok(), "Doğrulama başarılı");
        assert_eq!(catalog.verify_findings(2), "Doğrulama başarısız: 2 bulgu");
        assert_eq!(catalog.session_kind(), "Oturum türü");
        assert_eq!(catalog.missing_command(), "Komut belirtilmedi");
        assert_eq!(
            catalog.invalid_resolution("bad"),
            "Geçersiz çözünürlük: bad (beklenen WxH)"
        );
        assert_eq!(
            catalog.run_finished(1, 2),
            "Çalıştırma tamamlandı: 1/2 sonuç başarılı"
        );
    }

    #[test]
    fn english_strings_fall_back() {
        let catalog = Catalog::from_lookup(lookup_with(BTreeMap::new()));
        assert_eq!(catalog.verify_ok(), "Verification passed");
        assert_eq!(
            catalog.verify_findings(1),
            "Verification failed: 1 finding(s)"
        );
        assert_eq!(catalog.session_kind(), "Session type");
        assert_eq!(catalog.missing_command(), "No command was given");
    }

    #[test]
    fn active_locale_prefers_first_set_value() {
        let table = BTreeMap::from([("LC_MESSAGES", "C.UTF-8"), ("LANG", "tr_TR.UTF-8")]);
        assert_eq!(active_locale_with(lookup_with(table)), "C.UTF-8");
        assert_eq!(
            active_locale_with(lookup_with(BTreeMap::new())),
            "unspecified"
        );
    }
}

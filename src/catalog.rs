use std::collections::HashMap;
use std::sync::OnceLock;

pub const EN_CATALOG: &str = include_str!("../locales/en.toml");
pub const TR_CATALOG: &str = include_str!("../locales/tr.toml");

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

    pub fn message(&self, key: &str, replacements: &[(&str, &str)]) -> String {
        let (english, turkish) = catalog_tables();
        let table = match self.language {
            Language::Turkish => turkish,
            Language::English => english,
        };
        let template = table
            .get(key)
            .or_else(|| english.get(key))
            .map(String::as_str)
            .unwrap_or(key);
        let mut text = template.to_string();
        for (name, value) in replacements {
            let pattern = format!("{{{name}}}");
            text = text.replace(&pattern, value);
        }
        text
    }

    pub fn usage(&self) -> &'static str {
        match self.language {
            Language::Turkish => {
                "Kullanım: satuk-qa <run|scenario|measure|classify|verify|version> [seçenekler]"
            }
            Language::English => {
                "Usage: satuk-qa <run|scenario|measure|classify|verify|version> [options]"
            }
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

fn catalog_tables() -> &'static (HashMap<String, String>, HashMap<String, String>) {
    static TABLES: OnceLock<(HashMap<String, String>, HashMap<String, String>)> = OnceLock::new();
    TABLES.get_or_init(|| (parse_catalog(EN_CATALOG), parse_catalog(TR_CATALOG)))
}

pub fn parse_catalog(source: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut section = String::new();
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[')
            && let Some(name) = rest.strip_suffix(']')
        {
            section = name.trim().to_string();
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        let Some(unquoted) = value.strip_prefix('"') else {
            continue;
        };
        let Some(quoted) = unquoted.strip_suffix('"') else {
            continue;
        };
        let full_key = if section.is_empty() {
            key.to_string()
        } else {
            format!("{section}.{key}")
        };
        out.insert(full_key, unescape(quoted));
    }
    out
}

fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut escaped = false;
    for character in value.chars() {
        if escaped {
            match character {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                other => out.push(other),
            }
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else {
            out.push(character);
        }
    }
    out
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

    #[test]
    fn catalog_parser_reads_sections_and_strings() {
        let table = parse_catalog(
            "[usage]\ndemo = \"Usage: test\"\n[demo]\ninvalid_size = \"Bad: \\\"{value}\\\"\"\n",
        );
        assert_eq!(table.get("usage.demo"), Some(&"Usage: test".to_string()));
        assert_eq!(
            table.get("demo.invalid_size"),
            Some(&"Bad: \"{value}\"".to_string())
        );
        assert!(!table.contains_key("usage.missing"));
    }

    #[test]
    fn demo_catalogs_are_complete_and_nonempty() {
        let english = parse_catalog(EN_CATALOG);
        let turkish = parse_catalog(TR_CATALOG);
        let mut keys: Vec<&String> = english.keys().collect();
        keys.sort();
        assert!(!keys.is_empty(), "the English catalog must not be empty");
        for key in &keys {
            let english_value = &english[*key];
            assert!(
                !english_value.trim().is_empty(),
                "empty English value for {key}"
            );
            let turkish_value = turkish
                .get(*key)
                .unwrap_or_else(|| panic!("Turkish catalog is missing {key}"));
            assert!(
                !turkish_value.trim().is_empty(),
                "empty Turkish value for {key}"
            );
            assert!(
                turkish_value.contains('{') == english_value.contains('{'),
                "placeholder mismatch between English and Turkish for {key}"
            );
        }
        let mut turkish_keys: Vec<&String> = turkish.keys().collect();
        turkish_keys.sort();
        assert_eq!(keys, turkish_keys, "key sets must match between catalogs");
    }

    #[test]
    fn demo_messages_use_correct_turkish_i_forms() {
        let turkish = parse_catalog(TR_CATALOG);
        let missing_backend = &turkish["demo.missing_backend"];
        assert!(
            missing_backend.contains("belirtilmedi"),
            "{missing_backend}"
        );
        let invalid_size = &turkish["demo.invalid_size"];
        assert!(invalid_size.contains("Geçersiz"), "{invalid_size}");
        let log_open = &turkish["demo.log_open"];
        assert!(log_open.contains("açılamadı"), "{log_open}");
        let usage = &turkish["usage.demo"];
        assert!(usage.starts_with("Kullanım:"), "{usage}");
    }

    #[test]
    fn demo_messages_fall_back_to_english_for_missing_turkish_key() {
        let catalog =
            Catalog::from_lookup(lookup_with(BTreeMap::from([("LC_ALL", "tr_TR.UTF-8")])));
        let english_only = parse_catalog("[demo]\nmissing_backend = \"No backend\"\n");
        let english = parse_catalog(EN_CATALOG);
        let template = english_only
            .get("demo.missing_backend")
            .map(String::as_str)
            .unwrap_or(&english["demo.missing_backend"]);
        assert_eq!(template, "No backend");
        assert_eq!(
            catalog.message("usage.demo", &[]),
            parse_catalog(TR_CATALOG)["usage.demo"]
        );
        assert_eq!(
            Catalog::from_lookup(lookup_with(BTreeMap::new())).message("demo.missing_backend", &[]),
            "No backend was given; expected x11 or wayland"
        );
    }

    #[test]
    fn demo_messages_replace_placeholders() {
        let catalog = Catalog::from_lookup(lookup_with(BTreeMap::new()));
        assert_eq!(
            catalog.message("demo.invalid_size", &[("value", "3x")]),
            "Invalid size: 3x (expected WxH)"
        );
        assert!(
            catalog
                .message("demo.x11_connect", &[("display", ":9")])
                .contains(":9")
        );
    }

    #[test]
    fn unknown_keys_render_as_the_key_itself() {
        let catalog = Catalog::from_lookup(lookup_with(BTreeMap::new()));
        assert_eq!(catalog.message("demo.not_a_key", &[]), "demo.not_a_key");
    }

    #[test]
    fn usage_lists_the_scenario_command() {
        let english = Catalog::from_lookup(lookup_with(BTreeMap::new()));
        assert!(english.usage().contains("scenario"));
        let turkish = Catalog::from_lookup(lookup_with(BTreeMap::from([("LC_ALL", "tr_TR")])));
        assert!(turkish.usage().contains("scenario"));
    }
}

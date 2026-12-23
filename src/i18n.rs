//! Interface localization (English source strings + embedded JSON catalogs).
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::{Display, Write};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub enum AppLanguage {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "vi")]
    Vietnamese,
}

impl AppLanguage {
    pub const OPTIONS: &[(Self, &str)] = &[
        (Self::English, "English"),
        (Self::Vietnamese, "Tiếng Việt"),
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Vietnamese => "vi",
        }
    }

    fn catalog(self) -> Option<&'static Catalog> {
        static VI: Catalog = Catalog::new(include_str!("i18n/locales/vi.json"));

        match self {
            Self::English => None,
            Self::Vietnamese => Some(&VI),
        }
    }

    fn translate(self, source: &str) -> &str {
        self.catalog()
            .and_then(|catalog| catalog.messages().get(source))
            .map(String::as_str)
            .unwrap_or(source)
    }
}

struct Catalog {
    source: &'static str,
    messages: OnceLock<HashMap<String, String>>,
}

impl Catalog {
    const fn new(source: &'static str) -> Self {
        Self {
            source,
            messages: OnceLock::new(),
        }
    }

    fn messages(&self) -> &HashMap<String, String> {
        self.messages.get_or_init(|| {
            serde_json::from_str(self.source).expect("valid embedded interface catalog")
        })
    }
}

pub fn language() -> AppLanguage {
    crate::store::settings_snapshot().app_language
}

pub fn t(source: &str) -> &str {
    language().translate(source)
}

pub fn apply_component_locale() {
    gpui_kit::component::set_locale(language().code());
}

pub fn format(source: &str, args: &[&dyn Display]) -> String {
    format_template(t(source), args)
}

fn format_template(template: &str, args: &[&dyn Display]) -> String {
    let mut message = String::with_capacity(template.len());
    let mut rest = template;
    while let Some((prefix, field_and_tail)) = rest.split_once('{') {
        let Some((field, tail)) = field_and_tail.split_once('}') else {
            break;
        };
        message.push_str(prefix);
        if let Some(value) = field
            .parse::<usize>()
            .ok()
            .and_then(|index| args.get(index))
        {
            write!(message, "{value}").expect("writing to a string");
        } else {
            message.push('{');
            message.push_str(field);
            message.push('}');
        }
        rest = tail;
    }
    message.push_str(rest);
    message
}

macro_rules! tf {
    ($source:expr $(, $arg:expr)* $(,)?) => {
        $crate::i18n::format($source, &[$(&($arg) as &dyn std::fmt::Display),*])
    };
}

pub(crate) use tf;

#[cfg(test)]
mod tests {
    use super::{AppLanguage, format_template};

    #[test]
    fn catalogs_parse_and_preserve_placeholders() {
        let placeholders = |text: &str| {
            let mut slots: Vec<_> = text
                .split('{')
                .skip(1)
                .filter_map(|part| part.split_once('}'))
                .filter_map(|(field, _)| field.parse::<usize>().ok())
                .collect();
            slots.sort_unstable();
            slots
        };
        for &(language, _) in AppLanguage::OPTIONS {
            let saved = serde_json::to_value(language).unwrap();
            assert_eq!(saved, language.code());
            assert_eq!(
                serde_json::from_value::<AppLanguage>(saved).unwrap(),
                language
            );
            let Some(catalog) = language.catalog() else {
                continue;
            };
            for (source, translated) in catalog.messages() {
                assert!(!translated.trim().is_empty(), "{}: {source}", language.code());
                assert_eq!(
                    placeholders(translated),
                    placeholders(source),
                    "{}: {source}",
                    language.code()
                );
            }
        }
    }

    #[test]
    fn falls_back_to_source_text() {
        assert_eq!(AppLanguage::English.translate("Settings"), "Settings");
        assert_eq!(AppLanguage::Vietnamese.translate("Settings"), "Cài đặt");
        assert_eq!(
            AppLanguage::Vietnamese.translate("Untranslated string"),
            "Untranslated string"
        );
    }

    #[test]
    fn formats_reordered_arguments() {
        assert_eq!(format_template("{1} / {0}", &[&"a", &42]), "42 / a");
    }
}


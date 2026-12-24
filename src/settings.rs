use std::{
    fs,
    net::{IpAddr, Ipv4Addr},
    path::PathBuf,
};

use anyhow::Result;
use gtk::glib;

/// Supported interface languages, with English as the fallback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Language {
    #[default]
    English,
    German,
    French,
    Italian,
    Spanish,
}

impl Language {
    /// Lists the desktop default and explicit language overrides in menu order.
    pub(crate) const CHOICES: [Option<Self>; 6] = [
        None,
        Some(Self::English),
        Some(Self::German),
        Some(Self::French),
        Some(Self::Italian),
        Some(Self::Spanish),
    ];

    /// Returns the ISO language code stored in the preferences file.
    fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::German => "de",
            Self::French => "fr",
            Self::Italian => "it",
            Self::Spanish => "es",
        }
    }

    /// Selects the first supported language from ordered locale names.
    fn preferred<'a>(locales: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        locales.into_iter().find_map(|locale| {
            match locale.trim().split(['_', '-', '.', '@']).next() {
                Some("de") => Some(Self::German),
                Some("fr") => Some(Self::French),
                Some("it") => Some(Self::Italian),
                Some("es") => Some(Self::Spanish),
                Some("en" | "C" | "POSIX") => Some(Self::English),
                _ => None,
            }
        })
    }

    /// Reads Plasma's ordered language preferences, falling back to the session locale.
    pub(crate) fn system() -> Self {
        let plasma = glib::KeyFile::new();
        let _ = plasma.load_from_file(
            glib::user_config_dir().join("plasma-localerc"),
            glib::KeyFileFlags::NONE,
        );
        if let Ok(languages) = plasma.string("Translations", "LANGUAGE") {
            return Self::preferred(languages.split(':')).unwrap_or_default();
        }
        if let Ok(lang) = plasma.string("Formats", "LANG") {
            return Self::preferred([lang.as_str()]).unwrap_or_default();
        }
        Self::preferred(glib::language_names().iter().map(|name| name.as_str())).unwrap_or_default()
    }
}

/// Local UI preferences. A missing language override follows the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Settings {
    pub(crate) language: Option<Language>,
    pub(crate) ip: IpAddr,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: None,
            ip: IpAddr::V4(Ipv4Addr::new(192, 168, 123, 149)),
        }
    }
}

impl Settings {
    fn path() -> PathBuf {
        glib::user_config_dir().join("bambustatus/settings.ini")
    }

    /// Reads saved user preferences, using defaults for missing or invalid values.
    pub(crate) fn load() -> Self {
        let file = glib::KeyFile::new();
        if file
            .load_from_file(Self::path(), glib::KeyFileFlags::NONE)
            .is_err()
        {
            return Self::default();
        }
        Self::from_file(&file)
    }

    fn from_file(file: &glib::KeyFile) -> Self {
        let language = file
            .string("General", "Language")
            .ok()
            .and_then(|code| Language::preferred([code.as_str()]));
        let ip = file
            .string("General", "PrinterIP")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| Self::default().ip);
        Self { language, ip }
    }

    fn to_file(self) -> glib::KeyFile {
        let file = glib::KeyFile::new();
        file.set_string(
            "General",
            "Language",
            self.language.map_or("auto", Language::code),
        );
        file.set_string("General", "PrinterIP", &self.ip.to_string());
        file
    }

    /// Persists language and IP under XDG_CONFIG_HOME, returning directory or write errors.
    pub(crate) fn save(self) -> Result<()> {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        self.to_file().save_to_file(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_order_and_fallback() {
        for (locales, expected) in [
            ("de_DE.UTF-8:en", Language::German),
            ("de-AT", Language::German),
            ("fr:de_CH", Language::French),
            ("fr_CH.UTF-8", Language::French),
            ("es:it_IT:en", Language::Spanish),
            ("es_MX.UTF-8", Language::Spanish),
            ("es-ES", Language::Spanish),
            ("pt:it_IT:en", Language::Italian),
            ("it-CH", Language::Italian),
            ("en_GB:de", Language::English),
            ("C.UTF-8", Language::English),
            ("ja", Language::English),
        ] {
            assert_eq!(
                Language::preferred(locales.split(':')).unwrap_or_default(),
                expected
            );
        }
    }

    #[test]
    fn settings_round_trip_and_invalid_values() {
        for language in Language::CHOICES {
            let settings = Settings {
                language,
                ip: "192.168.1.50".parse().expect("address"),
            };
            assert_eq!(Settings::from_file(&settings.to_file()), settings);
        }
        let invalid = glib::KeyFile::new();
        invalid.set_string("General", "Language", "xx");
        invalid.set_string("General", "PrinterIP", "printer:8883");
        assert_eq!(Settings::from_file(&invalid), Settings::default());
        assert_eq!(Settings::default().ip.to_string(), "192.168.123.149");
    }
}

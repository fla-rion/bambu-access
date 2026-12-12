//! Two languages, written side by side at the place of use: `tr("Modelle", "Models")`.
//! That way a text can never exist in one language only.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Lang {
    De,
    En,
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set_lang(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
    // the dialogs of the updater are translated with gettext (patois), from locale/de
    patois::set_default_domain(env!("CARGO_PKG_NAME"));
    patois::set_locale(match lang {
        Lang::De => "de",
        Lang::En => "en",
    });
}

pub fn lang() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == Lang::De as u8 { Lang::De } else { Lang::En }
}

pub fn tr<'a>(de: &'a str, en: &'a str) -> &'a str {
    match lang() {
        Lang::De => de,
        Lang::En => en,
    }
}

/// `trf!("{} Modelle", "{} models", n)`
#[macro_export]
macro_rules! trf {
    ($de:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        match $crate::engine::i18n::lang() {
            $crate::engine::i18n::Lang::De => format!($de $(, $arg)*),
            $crate::engine::i18n::Lang::En => format!($en $(, $arg)*),
        }
    };
}

/// Number for display: at most `digits` decimals, no trailing zeros, decimal comma in German.
pub fn num(v: f64, digits: usize) -> String {
    let mut s = format!("{v:.digits$}");
    if s.contains('.') {
        s.truncate(s.trim_end_matches('0').trim_end_matches('.').len());
    }
    if s == "-0" {
        s = "0".into();
    }
    localize(&s)
}

/// Replaces the decimal point of a plain number by the local separator.
pub fn localize(number: &str) -> String {
    if lang() == Lang::De { number.replace('.', ",") } else { number.to_string() }
}

/// Reads a number typed with a decimal point or a decimal comma.
pub fn parse_num(text: &str) -> Option<f64> {
    let t = text.trim().replace(',', ".");
    // "inf" and "nan" are valid for Rust but never for a setting
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+')) {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Seconds as "1 Stunde 5 Minuten", spelled out so a screen reader speaks it properly.
pub fn duration(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    let unit = |n: u64, de1: &str, den: &str, en1: &str, enn: &str| {
        format!("{n} {}", if n == 1 { tr(de1, en1) } else { tr(den, enn) })
    };
    let mut parts = Vec::new();
    if h > 0 {
        parts.push(unit(h, "Stunde", "Stunden", "hour", "hours"));
    }
    if m > 0 {
        parts.push(unit(m, "Minute", "Minuten", "minute", "minutes"));
    }
    if h == 0 && (s > 0 || m == 0) {
        parts.push(unit(s, "Sekunde", "Sekunden", "second", "seconds"));
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_accept_comma_and_point() {
        assert_eq!(parse_num("0,2"), Some(0.2));
        assert_eq!(parse_num(" 0.2 "), Some(0.2));
        for bad in ["", "abc", "inf", "nan", "1,2,3", "1 2"] {
            assert_eq!(parse_num(bad), None, "{bad}");
        }
    }
}

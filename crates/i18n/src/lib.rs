//! Process-global locale for display-ready payload texts.

use std::sync::RwLock;

static LOCALE: RwLock<String> = RwLock::new(String::new());

pub fn locale() -> String {
    match LOCALE.read() {
        Ok(s) if !s.is_empty() => s.clone(),
        _ => "en".into(),
    }
}

pub fn set_locale(locale: &str) {
    if let Ok(mut s) = LOCALE.write() {
        *s = locale.into();
    }
}

pub fn reset_locale() {
    set_locale("");
}

pub fn tr(en: &'static str, pl: &'static str) -> &'static str {
    if locale() == "pl" {
        pl
    } else {
        en
    }
}

#[macro_export]
macro_rules! trf {
    ($en:literal, $pl:literal $(, $($arg:tt)*)?) => {
        if $crate::locale() == "pl" { format!($pl $(, $($arg)*)?) } else { format!($en $(, $($arg)*)?) }
    };
}

pub fn media_idle_title() -> &'static str {
    tr("Media", "Multimedia")
}
pub fn media_idle() -> &'static str {
    tr("Nothing is playing", "Nic nie jest odtwarzane")
}
pub fn spotify_idle() -> &'static str {
    media_idle()
}
pub fn spotify_login_hint() -> &'static str {
    tr(
        "Log in via Pulpit settings",
        "Zaloguj się w ustawieniach Pulpita",
    )
}

pub fn season_countdown(days: i64) -> String {
    match (days, locale() == "pl") {
        (0, true) => "Wigilia!".into(),
        (0, false) => "Christmas Eve!".into(),
        (1, true) => "1 dzień".into(),
        (1, false) => "1 day".into(),
        (n, true) => format!("{n} dni"),
        (n, false) => format!("{n} days"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    static GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn locales_and_translations() {
        let _g = GUARD.lock().unwrap_or_else(|e| e.into_inner());
        let en = ("Media", "Nothing is playing", "Log in via Pulpit settings");
        let pl = (
            "Multimedia",
            "Nic nie jest odtwarzane",
            "Zaloguj się w ustawieniach Pulpita",
        );
        for (set, loc, exp, cd) in [
            ("", "en", en, ["Christmas Eve!", "1 day", "46 days"]),
            ("pl", "pl", pl, ["Wigilia!", "1 dzień", "46 dni"]),
            ("de", "de", en, ["Christmas Eve!", "1 day", "46 days"]),
        ] {
            set_locale(set);
            assert_eq!(locale(), loc);
            assert_eq!(
                (media_idle_title(), media_idle(), spotify_login_hint()),
                exp
            );
            assert_eq!(spotify_idle(), exp.1);
            assert_eq!(
                [
                    season_countdown(0),
                    season_countdown(1),
                    season_countdown(46)
                ],
                cd
            );
        }
        let code = "ABCD";
        reset_locale();
        assert_eq!(tr("No", "Nie"), "No");
        assert_eq!(trf!("Pair {code}", "Sparuj {code}"), "Pair ABCD");
        assert_eq!(trf!("{} ok", "{} ok2", "b"), "b ok");
        set_locale("pl");
        assert_eq!(tr("No", "Nie"), "Nie");
        assert_eq!(trf!("Pair {code}", "Sparuj {code}"), "Sparuj ABCD");
        assert_eq!(trf!("{} ok", "{} ok2", "b"), "b ok2");
        reset_locale();
    }
}

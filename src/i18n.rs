//! Interface language (P51).
//!
//! The source language is Italian and the Italian text itself is the key:
//! `t("Cerca pacchetti")` returns the string unchanged for `it` and the entry
//! of `i18n/en.json` for `en`; a missing entry falls back to the Italian text,
//! so a page is never blank, and `tests/i18n.rs` makes sure no entry is
//! missing. Placeholders are `{0}`, `{1}` … filled by [`tf`].
//!
//! The language of a request is chosen by [`layer`]: `?lang=` (which also
//! sets the `lang` cookie), then the cookie, then `Accept-Language`, then
//! Italian. It is kept in a tokio task-local so templates can call
//! `crate::i18n::t(..)` without every page struct carrying a language.

use std::collections::HashMap;
use std::sync::OnceLock;

use axum::{
    extract::Request,
    http::{HeaderValue, header},
    middleware::Next,
    response::Response,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    It,
    En,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::It => "it",
            Lang::En => "en",
        }
    }

    pub fn parse(s: &str) -> Option<Lang> {
        match s.trim().to_ascii_lowercase().as_str() {
            "it" => Some(Lang::It),
            "en" => Some(Lang::En),
            _ => None,
        }
    }
}

tokio::task_local! {
    static LANG: Lang;
}

/// Language of the request being served (Italian outside a request).
pub fn current() -> Lang {
    LANG.try_with(|l| *l).unwrap_or_default()
}

/// Runs `f` with `lang` as the current language (used by tests and by code
/// that renders outside a request).
pub async fn with_lang<F: std::future::Future>(lang: Lang, f: F) -> F::Output {
    LANG.scope(lang, f).await
}

const EN_JSON: &str = include_str!("../i18n/en.json");

pub fn en_catalog() -> &'static HashMap<String, String> {
    static CAT: OnceLock<HashMap<String, String>> = OnceLock::new();
    CAT.get_or_init(|| serde_json::from_str(EN_JSON).expect("i18n/en.json is not valid JSON"))
}

/// Raw JSON of the English catalogue (served to the scripts).
pub fn en_json() -> &'static str {
    EN_JSON
}

/// Translates the Italian text `it` into the current language.
pub fn t(it: &str) -> String {
    match current() {
        Lang::It => it.to_string(),
        Lang::En => en_catalog()
            .get(it)
            .cloned()
            .unwrap_or_else(|| it.to_string()),
    }
}

/// [`t`] then replaces `{0}`, `{1}` … with `args`.
pub fn tf(it: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut s = t(it);
    for (i, a) in args.iter().enumerate() {
        s = s.replace(&format!("{{{i}}}"), &a.to_string());
    }
    s
}

/// `Accept-Language` → the first supported language by order of appearance
/// (q-values are ignored: two languages, browsers list them by preference).
pub fn from_accept_language(h: &str) -> Option<Lang> {
    h.split(',')
        .filter_map(|part| {
            let tag = part.split(';').next()?.trim();
            Lang::parse(tag.split('-').next()?)
        })
        .next()
}

fn cookie_lang(h: &str) -> Option<Lang> {
    h.split(';').find_map(|kv| {
        let (k, v) = kv.trim().split_once('=')?;
        (k == "lang").then(|| Lang::parse(v)).flatten()
    })
}

fn query_lang(q: &str) -> Option<Lang> {
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == "lang").then(|| Lang::parse(v)).flatten()
    })
}

/// Middleware: picks the language, runs the request inside it and, when
/// `?lang=` was given, remembers it in a cookie.
pub async fn layer(req: Request, next: Next) -> Response {
    let headers = req.headers();
    let asked = req.uri().query().and_then(query_lang);
    let lang = asked
        .or_else(|| {
            headers
                .get(header::COOKIE)
                .and_then(|v| v.to_str().ok())
                .and_then(cookie_lang)
        })
        .or_else(|| {
            headers
                .get(header::ACCEPT_LANGUAGE)
                .and_then(|v| v.to_str().ok())
                .and_then(from_accept_language)
        })
        .unwrap_or_default();
    let mut resp = LANG.scope(lang, next.run(req)).await;
    if let Some(l) = asked
        && let Ok(v) = HeaderValue::from_str(&format!(
            "lang={}; Path=/; Max-Age=31536000; SameSite=Lax",
            l.code()
        ))
    {
        resp.headers_mut().append(header::SET_COOKIE, v);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_language_picks_first_supported() {
        assert_eq!(
            from_accept_language("en-GB,en;q=0.9,it;q=0.8"),
            Some(Lang::En)
        );
        assert_eq!(from_accept_language("fr,it;q=0.5"), Some(Lang::It));
        assert_eq!(from_accept_language("fr,de"), None);
    }

    #[test]
    fn cookie_and_query() {
        assert_eq!(cookie_lang("a=b; lang=en; c=d"), Some(Lang::En));
        assert_eq!(cookie_lang("a=b"), None);
        assert_eq!(query_lang("x=1&lang=it"), Some(Lang::It));
        assert_eq!(query_lang("lang=xx"), None);
    }

    #[tokio::test]
    async fn t_and_tf_fall_back_to_italian() {
        assert_eq!(t("qualcosa"), "qualcosa");
        with_lang(Lang::En, async {
            assert_eq!(t("non tradotto"), "non tradotto");
            assert_eq!(tf("{1} e {0}", &[&"a", &2]), "2 e a");
        })
        .await;
    }
}

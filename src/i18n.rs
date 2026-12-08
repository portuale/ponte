//! Interface language (P51), on top of Fluent.
//!
//! The source language is Italian and the Italian text is the key: code and
//! templates call `t("Cerca pacchetti")`; the Fluent message id is derived
//! from that text ([`msg_id`], FNV-1a 64) so there is nothing to keep in
//! step by hand. Italian is rendered straight from the source text; every
//! other language is an `i18n/<code>.ftl` file listed in [`CATALOGUES`]
//! (one line to add a language). A missing message falls back to Italian,
//! so a page is never blank, and `tests/i18n.rs` checks that no message is
//! missing or stale. Placeholders are `{0}`, `{1}` … in the source text and
//! `$a0`, `$a1` … in the `.ftl`; plurals use [`tn`] and a Fluent `select`.
//!
//! The language of a request is chosen by [`layer`]: `?lang=` (which also
//! sets the `lang` cookie), then the cookie, then `Accept-Language`, then
//! Italian. It lives in a tokio task-local so templates can call
//! `crate::i18n::t(..)` without every page struct carrying a language.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;

use axum::{
    extract::Request,
    http::{HeaderValue, header},
    middleware::Next,
    response::Response,
};
use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::{FluentArgs, FluentResource, FluentValue};

/// Translated languages: code, native name and catalogue. To add one, create
/// `i18n/<code>.ftl` (start from a copy of `en.ftl`)
/// and add a line here.
pub const CATALOGUES: &[(&str, &str, &str)] = &[("en", "English", include_str!("../i18n/en.ftl"))];

/// A supported interface language (`it` or one of [`CATALOGUES`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lang(&'static str);

impl Default for Lang {
    fn default() -> Self {
        Lang::IT
    }
}

impl Lang {
    pub const IT: Lang = Lang("it");

    pub fn code(self) -> &'static str {
        self.0
    }

    /// Case-insensitive code (`en`, `EN`); region subtags are ignored.
    pub fn parse(s: &str) -> Option<Lang> {
        let primary = s.trim().split(['-', '_']).next()?.to_ascii_lowercase();
        if primary == "it" {
            return Some(Lang::IT);
        }
        CATALOGUES
            .iter()
            .find(|(c, _, _)| *c == primary)
            .map(|(c, _, _)| Lang(c))
    }

    /// Every language the interface offers, Italian first: (code, name).
    pub fn all() -> Vec<(&'static str, &'static str)> {
        std::iter::once(("it", "Italiano"))
            .chain(CATALOGUES.iter().map(|(c, n, _)| (*c, *n)))
            .collect()
    }
}

/// Fluent id of an Italian source text: `m` + FNV-1a 64 in hex. The same
/// function exists in `LLM/tools/i18n_lib.py` and `static/i18n.js`.
pub fn msg_id(it: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in it.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("m{h:016x}")
}

type Bundle = FluentBundle<FluentResource>;

fn bundles() -> &'static HashMap<&'static str, Bundle> {
    static B: OnceLock<HashMap<&'static str, Bundle>> = OnceLock::new();
    B.get_or_init(|| {
        CATALOGUES
            .iter()
            .map(|(code, _, ftl)| {
                let res =
                    FluentResource::try_new((*ftl).to_string()).unwrap_or_else(|(res, _)| res); // keep what parsed
                let id: unic_langid::LanguageIdentifier =
                    code.parse().expect("catalogue code is a language tag");
                let mut b = FluentBundle::new_concurrent(vec![id]);
                b.set_use_isolating(false);
                let _ = b.add_resource(res);
                (*code, b)
            })
            .collect()
    })
}

/// Ids of the messages of catalogue `code` (empty when unknown).
pub fn catalogue_ids(code: &str) -> Vec<String> {
    let Some((_, _, ftl)) = CATALOGUES.iter().find(|(c, _, _)| *c == code) else {
        return Vec::new();
    };
    let res = FluentResource::try_new((*ftl).to_string()).unwrap_or_else(|(r, _)| r);
    res.entries()
        .filter_map(|e| match e {
            fluent_syntax::ast::Entry::Message(m) => Some(m.id.name.to_string()),
            _ => None,
        })
        .collect()
}

tokio::task_local! {
    static LANG: Lang;
}

/// Language of the request being served (Italian outside a request).
pub fn current() -> Lang {
    LANG.try_with(|l| *l).unwrap_or_default()
}

/// Is `code` the language of the request being served?
pub fn is_current(code: &str) -> bool {
    current().code() == code
}

/// Runs `f` with `lang` as the current language (tests, and code that
/// renders outside a request).
pub async fn with_lang<F: std::future::Future>(lang: Lang, f: F) -> F::Output {
    LANG.scope(lang, f).await
}

fn fill(mut s: String, args: &[&dyn Display]) -> String {
    for (i, a) in args.iter().enumerate() {
        s = s.replace(&format!("{{{i}}}"), &a.to_string());
    }
    s
}

fn lookup(lang: Lang, it: &str, args: FluentArgs) -> Option<String> {
    let b = bundles().get(lang.code())?;
    let msg = b.get_message(&msg_id(it))?;
    let mut errs = Vec::new();
    Some(
        b.format_pattern(msg.value()?, Some(&args), &mut errs)
            .into_owned(),
    )
}

/// Translates the Italian text `it` into the current language.
pub fn t(it: &str) -> String {
    tf(it, &[])
}

/// [`t`] with `{0}`, `{1}` … replaced by `args`.
pub fn tf(it: &str, args: &[&dyn Display]) -> String {
    let lang = current();
    if lang != Lang::IT {
        let mut fa = FluentArgs::new();
        for (i, a) in args.iter().enumerate() {
            fa.set(format!("a{i}"), FluentValue::from(a.to_string()));
        }
        if let Some(s) = lookup(lang, it, fa) {
            return s;
        }
    }
    fill(it.to_string(), args)
}

/// Plural: `one` is the Italian text for 1 (and the message key), `other`
/// the Italian text otherwise; both use `{0}` for the number. Other
/// languages get the plural rules of their catalogue (a Fluent `select` on
/// `$a0`); Italian uses 1 / not 1.
pub fn tn(one: &str, other: &str, n: i64) -> String {
    let lang = current();
    if lang != Lang::IT {
        let mut fa = FluentArgs::new();
        fa.set("a0", FluentValue::from(n));
        if let Some(s) = lookup(lang, one, fa) {
            return s;
        }
    }
    fill((if n == 1 { one } else { other }).to_string(), &[&n])
}

/// The catalogue of `lang` as `{ id: text }` for the scripts: placeholders
/// stay `{0}`, `{1}` …; a plural message is rendered for "many".
pub fn script_catalogue(lang: Lang) -> HashMap<String, String> {
    let Some(b) = bundles().get(lang.code()) else {
        return HashMap::new();
    };
    let mut args = FluentArgs::new();
    for i in 0..4 {
        args.set(format!("a{i}"), FluentValue::from(format!("{{{i}}}")));
    }
    catalogue_ids(lang.code())
        .into_iter()
        .filter_map(|id| {
            let msg = b.get_message(&id)?;
            let mut errs = Vec::new();
            let text = b.format_pattern(msg.value()?, Some(&args), &mut errs);
            Some((id, text.into_owned()))
        })
        .collect()
}

/// `Accept-Language` → the supported language with the best `q` (ties by
/// order of appearance).
pub fn from_accept_language(h: &str) -> Option<Lang> {
    let mut found: Vec<(f32, usize, Lang)> = Vec::new();
    for (i, part) in h.split(',').enumerate() {
        let mut it = part.split(';');
        let Some(lang) = it.next().and_then(Lang::parse) else {
            continue;
        };
        let q = it
            .find_map(|p| p.trim().strip_prefix("q="))
            .and_then(|q| q.trim().parse::<f32>().ok())
            .unwrap_or(1.0);
        if q > 0.0 {
            found.push((q, i, lang));
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    found.first().map(|f| f.2)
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
            Lang::parse("en")
        );
        assert_eq!(from_accept_language("fr,it;q=0.5"), Some(Lang::IT));
        assert_eq!(from_accept_language("fr,de"), None);
    }

    #[test]
    fn cookie_and_query() {
        assert_eq!(cookie_lang("a=b; lang=en; c=d"), Lang::parse("en"));
        assert_eq!(cookie_lang("a=b"), None);
        assert_eq!(query_lang("x=1&lang=it"), Some(Lang::IT));
        assert_eq!(query_lang("lang=xx"), None);
    }

    #[test]
    fn ids_match_the_python_tool() {
        // Same vector as LLM/tools/i18n_lib.py (checked by tests/i18n.rs).
        assert_eq!(msg_id(""), "mcbf29ce484222325");
        assert_eq!(msg_id("Scopri").len(), 17);
    }

    #[tokio::test]
    async fn t_tf_tn_fall_back_to_italian() {
        assert_eq!(t("qualcosa"), "qualcosa");
        assert_eq!(tf("{1} e {0}", &[&"a", &2]), "2 e a");
        assert_eq!(tn("{0} pacco", "{0} pacchi", 1), "1 pacco");
        assert_eq!(tn("{0} pacco", "{0} pacchi", 3), "3 pacchi");
        let en = Lang::parse("en").unwrap();
        with_lang(en, async {
            assert_eq!(t("non tradotto"), "non tradotto");
            assert_eq!(tf("{1} e {0}", &[&"a", &2]), "2 e a");
        })
        .await;
    }
}

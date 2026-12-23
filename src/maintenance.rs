//! Applet di sestante che scrivono (P41): `eix-update`, `eclean-dist` /
//! `eclean-pkg` ed `euse`. Girano solo sull'agent, e gli argomenti stanno
//! nella grammatica che la sua allowlist ammette.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use askama::Template;
use axum::{
    Form, Router,
    extract::State,
    http::StatusCode,
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde_json::Value;

use crate::{AppState, jobs::Status, templates::render_html, validate};

/// How long a finished preview may be turned into a deletion.
const PREVIEW_MAX_AGE_SECS: u64 = 3600;

const ECLEAN: [&str; 2] = ["eclean-dist", "eclean-pkg"];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/maintenance/eix-update", post(eix_update))
        .route("/maintenance/eclean", get(eclean_page))
        .route("/maintenance/eclean/preview", post(eclean_preview))
        .route("/maintenance/eclean/delete", post(eclean_delete))
        .route("/maintenance/euse", post(euse))
        .route("/maintenance/revdep", get(revdep_page))
        .route("/maintenance/revdep/scan", post(revdep_scan))
        .route("/maintenance/revdep/rebuild", post(revdep_rebuild))
}

/// Whether the default agent takes the write jobs.
pub(crate) fn has_agent(state: &AppState) -> bool {
    matches!(state.agent.route(), Ok(Some(_)))
}

fn refusal(status: StatusCode, message: &str) -> Response {
    (
        status,
        Html(format!("<p>{}</p>", crate::ansi::escape_html(message))),
    )
        .into_response()
}

/// Without the agent ponte would run the applet itself, and it is not root.
fn needs_agent() -> Response {
    refusal(
        StatusCode::CONFLICT,
        &crate::i18n::t("serve portuale-agent"),
    )
}

fn sestante_argv(state: &AppState, words: &[&str]) -> Vec<String> {
    std::iter::once(state.config.sestante_bin.clone())
        .chain(words.iter().map(|w| (*w).to_owned()))
        .collect()
}

fn to_queue(id: &str) -> Response {
    Redirect::to(&format!("/queue?job={id}")).into_response()
}

async fn eix_update(State(state): State<AppState>) -> Response {
    if !has_agent(&state) {
        return needs_agent();
    }
    let argv = sestante_argv(&state, &["eix-update", "-q"]);
    to_queue(&state.jobs.create("index", argv))
}

/// A finished preview that can still be carried out.
struct PreviewRow {
    id: String,
    command: String,
    age: String,
}

#[derive(Template)]
#[template(path = "maintenance_eclean.html")]
struct EcleanPage {
    title: String,
    active: &'static str,
    has_agent: bool,
    previews: Vec<PreviewRow>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Whether `argv` is `<sestante> eclean-* -p [-d]`, as [`eclean_preview`]
/// builds it.
fn is_preview_argv(argv: &[String]) -> bool {
    argv.len() >= 3
        && ECLEAN.contains(&argv[1].as_str())
        && argv[2] == "-p"
        && argv[3..].iter().all(|a| a == "-d")
}

fn usable_previews(state: &AppState) -> Vec<PreviewRow> {
    let now = now_secs();
    state
        .jobs
        .list()
        .into_iter()
        .rev()
        .filter(|j| {
            j.kind == "eclean"
                && j.status == Status::Done
                && now.saturating_sub(j.created_at) <= PREVIEW_MAX_AGE_SECS
                && is_preview_argv(&j.argv)
        })
        .map(|j| PreviewRow {
            command: j.argv[1..].join(" "),
            age: crate::cache::format_age(now.saturating_sub(j.created_at)),
            id: j.id,
        })
        .collect()
}

async fn eclean_page(State(state): State<AppState>) -> Html<String> {
    Html(render_html(EcleanPage {
        title: "eclean".to_owned(),
        active: "tools",
        has_agent: has_agent(&state),
        previews: usable_previews(&state),
    }))
}

async fn eclean_preview(
    State(state): State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    if !has_agent(&state) {
        return needs_agent();
    }
    let applet = form.get("applet").map_or("", String::as_str);
    let Some(applet) = ECLEAN.iter().find(|a| **a == applet) else {
        return refusal(StatusCode::NOT_FOUND, &crate::i18n::t("applet sconosciuto"));
    };
    let mut words = vec![*applet, "-p"];
    if form.contains_key("deep") {
        words.push("-d");
    }
    let argv = sestante_argv(&state, &words);
    to_queue(&state.jobs.create("eclean", argv))
}

/// Delete what a preview listed: the same words without `-p`, only for a
/// recent, successful preview and with the box ticked.
async fn eclean_delete(
    State(state): State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    if !has_agent(&state) {
        return needs_agent();
    }
    let id = form.get("preview").map_or("", String::as_str);
    if !usable_previews(&state).iter().any(|p| p.id == id) {
        return refusal(
            StatusCode::CONFLICT,
            &crate::i18n::t("serve un'anteprima riuscita e recente"),
        );
    }
    let Some(mut argv) = state.jobs.get(id).map(|j| j.argv) else {
        return refusal(StatusCode::NOT_FOUND, &crate::i18n::t("applet sconosciuto"));
    };
    if !form.contains_key("confirm") {
        return refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            &crate::i18n::t("spunta la casella di conferma"),
        );
    }
    argv.remove(2);
    to_queue(&state.jobs.create("eclean", argv))
}

/// `euse -E|-D -p <cp> <flags>` for the flags of `use`; one job per mode.
fn euse_jobs(cp: &str, input: &str) -> Option<Vec<Vec<String>>> {
    let flag_ok = |f: &str| {
        f.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
            && f.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+_@-".contains(&b))
    };
    let (mut on, mut off) = (Vec::new(), Vec::new());
    for word in input.split_whitespace() {
        let (list, flag) = match word.strip_prefix('-') {
            Some(flag) => (&mut off, flag),
            None => (&mut on, word),
        };
        if !flag_ok(flag) {
            return None;
        }
        list.push(flag.to_owned());
    }
    let jobs: Vec<Vec<String>> = [("-E", on), ("-D", off)]
        .into_iter()
        .filter(|(_, flags)| !flags.is_empty())
        .map(|(mode, flags)| {
            ["euse", mode, "-p", cp]
                .into_iter()
                .map(str::to_owned)
                .chain(flags)
                .collect()
        })
        .collect();
    (!jobs.is_empty()).then_some(jobs)
}

async fn euse(
    State(state): State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    if !has_agent(&state) {
        return needs_agent();
    }
    let cp = form.get("atom").map_or("", String::as_str);
    let cp = match validate::validate_atom(cp) {
        Ok(cp) => cp,
        Err(e) => return refusal(StatusCode::UNPROCESSABLE_ENTITY, &e),
    };
    let Some(jobs) = euse_jobs(&cp, form.get("value").map_or("", String::as_str)) else {
        return refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            &crate::i18n::t("flag non valida"),
        );
    };
    let mut first = None;
    for words in jobs {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let id = state.jobs.create("euse", sestante_argv(&state, &words));
        first.get_or_insert(id);
    }
    to_queue(&first.unwrap_or_default())
}

/// What `revdep-rebuild -p --json` found.
#[derive(Debug, Default, PartialEq, Eq)]
struct Broken {
    /// `(file, package, missing libraries)`.
    files: Vec<(String, String, String)>,
    /// `cat/pn:slot` of the packages to rebuild.
    rebuild: Vec<String>,
}

/// `cat/pn` or `cat/pn:slot`, what `revdep-rebuild` names.
fn is_slot_atom(atom: &str) -> bool {
    let (cp, slot) = match atom.split_once(':') {
        Some((cp, slot)) => (cp, Some(slot)),
        None => (atom, None),
    };
    let slot_ok = slot.is_none_or(|s| {
        s.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+_.-/".contains(&b))
    });
    slot_ok && validate::validate_atom(cp).is_ok()
}

/// One JSON object per line; `None` without the closing `rebuild` line.
/// A package that is not a plain atom is left out.
fn parse_revdep(log: &str) -> Option<Broken> {
    let mut found = Broken::default();
    let mut complete = false;
    for line in log.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let words = |v: &Value| -> Vec<String> {
            v.as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        };
        if let Some(path) = value.get("path").and_then(Value::as_str) {
            let package = value.get("package").and_then(Value::as_str).unwrap_or("");
            found.files.push((
                path.to_owned(),
                package.to_owned(),
                words(&value["missing"]).join(" "),
            ));
        } else if let Some(rebuild) = value.get("rebuild") {
            complete = true;
            found.rebuild = words(rebuild)
                .iter()
                .filter(|a| is_slot_atom(a))
                .cloned()
                .collect();
        }
    }
    complete.then_some(found)
}

#[derive(Template)]
#[template(path = "maintenance_revdep.html")]
struct RevdepPage {
    title: String,
    active: &'static str,
    has_agent: bool,
    /// The newest analysis: its job id and, once finished, what it found.
    job: String,
    running: bool,
    failed: bool,
    age: String,
    found: Broken,
}

/// The newest analysis job, if any.
fn last_scan(state: &AppState) -> Option<crate::jobs::Job> {
    state
        .jobs
        .list()
        .into_iter()
        .rev()
        .find(|j| j.kind == "revdep")
}

fn scan_result(state: &AppState, job: &crate::jobs::Job) -> Option<Broken> {
    let bytes = std::fs::read(state.jobs.log_path(&job.id)?).ok()?;
    parse_revdep(&String::from_utf8_lossy(&bytes).replace('\r', ""))
}

async fn revdep_page(State(state): State<AppState>) -> Html<String> {
    let mut page = RevdepPage {
        title: "revdep-rebuild".to_owned(),
        active: "tools",
        has_agent: has_agent(&state),
        job: String::new(),
        running: false,
        failed: false,
        age: String::new(),
        found: Broken::default(),
    };
    if let Some(job) = last_scan(&state) {
        page.running = !job.status.is_terminal();
        page.age = crate::cache::format_age(now_secs().saturating_sub(job.created_at));
        if !page.running {
            match scan_result(&state, &job).filter(|_| job.status == Status::Done) {
                Some(found) => page.found = found,
                None => page.failed = true,
            }
        }
        page.job = job.id;
    }
    Html(render_html(page))
}

async fn revdep_scan(State(state): State<AppState>) -> Response {
    if !has_agent(&state) {
        return needs_agent();
    }
    let argv = sestante_argv(&state, &["revdep-rebuild", "-p", "--json"]);
    state.jobs.create("revdep", argv);
    Redirect::to("/maintenance/revdep").into_response()
}

/// `emerge --oneshot` of the packages the newest analysis named: the list
/// comes from its log, never from the browser.
async fn revdep_rebuild(
    State(state): State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    if !has_agent(&state) {
        return needs_agent();
    }
    let id = form.get("scan").map_or("", String::as_str);
    let atoms = last_scan(&state)
        .filter(|j| j.id == id && j.status == Status::Done)
        .and_then(|j| scan_result(&state, &j))
        .map(|f| f.rebuild)
        .unwrap_or_default();
    if atoms.is_empty() {
        return refusal(
            StatusCode::CONFLICT,
            &crate::i18n::t("serve un'anteprima riuscita e recente"),
        );
    }
    let argv = rebuild_argv(&state.config.portuale_bin, atoms);
    to_queue(&state.jobs.create("update", argv))
}

fn rebuild_argv(portuale: &str, atoms: Vec<String>) -> Vec<String> {
    [portuale, "emerge", "--oneshot"]
        .into_iter()
        .map(str::to_owned)
        .chain(atoms)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepted(words: &[String]) {
        if let Err(refused) = portuale_agent_proto::validate_argv(&words[0], &words[1..], &[]) {
            panic!("{words:?}: {refused:?}");
        }
    }

    #[test]
    fn every_command_passes_the_agent_allowlist() {
        let s = |w: &[&str]| w.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        accepted(&s(&["eix-update", "-q"]));
        for applet in ECLEAN {
            accepted(&s(&[applet, "-p"]));
            accepted(&s(&[applet, "-p", "-d"]));
            accepted(&s(&[applet]));
            accepted(&s(&[applet, "-d"]));
        }
        let jobs = euse_jobs("dev-lang/python", "sqlite -tk l10n_pt-BR").expect("jobs");
        assert_eq!(jobs.len(), 2);
        jobs.iter().for_each(|j| accepted(j));
    }

    #[test]
    fn revdep_output_gives_the_packages_to_rebuild() {
        let log = "{\"path\":\"/usr/lib64/x.so\",\"package\":\"dev-libs/x-1\",\"missing\":[\"libfoo.so.1\"]}\n\
                   {\"rebuild\":[\"dev-libs/x:0\",\"--nodeps\"]}\n";
        let found = parse_revdep(log).expect("complete");
        assert_eq!(found.files.len(), 1);
        assert_eq!(found.rebuild, ["dev-libs/x:0"]);
        assert_eq!(parse_revdep("{\"path\":\"/a\"}\n"), None);
        accepted(&["revdep-rebuild", "-p", "--json"].map(str::to_owned));
        let argv = rebuild_argv("/usr/bin/portuale", found.rebuild);
        if let Err(refused) = portuale_agent_proto::validate_argv("emerge", &argv[2..], &[]) {
            panic!("{argv:?}: {refused:?}");
        }
    }

    #[test]
    fn euse_refuses_what_is_not_a_flag() {
        for bad in ["", "--pretend", "-", "a;b", "-p x/y", "a.b"] {
            assert_eq!(euse_jobs("a/b", bad), None, "{bad}");
        }
    }

    #[test]
    fn only_previews_can_be_carried_out() {
        let argv = |w: &[&str]| w.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        assert!(is_preview_argv(&argv(&["s", "eclean-dist", "-p", "-d"])));
        assert!(!is_preview_argv(&argv(&["s", "eclean-dist", "-d"])));
        assert!(!is_preview_argv(&argv(&["s", "eix-update", "-p"])));
        assert!(!is_preview_argv(&argv(&["s", "eclean-pkg", "-p", "-e"])));
    }
}

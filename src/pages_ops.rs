//! Operations pages: Aggiornamenti (`/updates`), Coda (`/queue`) and
//! Configurazione (`/config`) with their plain-form actions and polled
//! fragments.
//!
//! Every state-changing control is a plain `<form method="post">` that
//! answers with a redirect or a re-rendered page (no JS needed); htmx only
//! polls the job fragments. Features that need `portuale-agent` (progress
//! from events, `--ask` prompt buttons, attach, writing under `/etc`)
//! render as disabled controls labelled "richiede portuale-agent".

use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};
use std::time::Duration;

use askama::Template;
use axum::{
    Form, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::Value;

use crate::{
    AppState,
    ansi::escape_html,
    api::{self, JsonOrForm},
    cache, cli,
    jobs::{Job, Status},
    pretend,
    update_plan::UpdateOpts,
    validate::{self, InvalidArg},
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/updates", get(updates_page).post(updates_start))
        .route("/updates/sync", post(updates_sync))
        .route("/fragments/updates-plan", get(fragment_updates_plan))
        .route("/fragments/client-preview", get(fragment_client_preview))
        .route("/queue", get(queue_page))
        .route("/queue/{id}/cancel", post(queue_cancel))
        .route("/queue/{id}/answer", post(queue_answer))
        .route("/queue/{id}/retry", post(queue_retry))
        .route("/queue/{id}/log", get(queue_log))
        .route("/fragments/queue-list", get(fragment_queue_list))
        .route("/fragments/queue-job", get(fragment_queue_job))
        .route("/fragments/queue-packages", get(fragment_queue_packages))
        .route("/fragments/queue-elog", get(fragment_queue_elog))
        .route("/config", get(config_page))
        .route(
            "/fragments/config-effective",
            get(fragment_config_effective),
        )
        .route(
            "/config/profile",
            get(profile_confirm_page).post(profile_set),
        )
        .route("/config/world", post(config_world_post))
        .route("/config/use", post(config_use_post))
}

fn render_html(t: impl Template) -> String {
    t.render().unwrap_or_default()
}

/// Program name without its directory, for display (`portuale emerge …`).
fn display_argv(argv: &[String]) -> String {
    let mut parts: Vec<String> = argv.to_vec();
    if let Some(first) = parts.first_mut()
        && let Some(name) = FsPath::new(first.as_str()).file_name()
    {
        *first = name.to_string_lossy().into_owned();
    }
    parts.join(" ")
}

/// Display tokens of a job command: program name without directory, each
/// flagged when it came from the free-text "Argomenti extra" field.
fn argv_parts(job: &Job) -> Vec<(String, bool)> {
    let extra = job.user_extra.as_deref().unwrap_or(&[]);
    let mut parts: Vec<String> = job.argv.clone();
    if let Some(first) = parts.first_mut()
        && let Some(name) = FsPath::new(first.as_str()).file_name()
    {
        *first = name.to_string_lossy().into_owned();
    }
    parts
        .into_iter()
        .enumerate()
        .map(|(i, t)| (t, extra.contains(&i)))
        .collect()
}

/// `2026-12-02 14:02 UTC` from epoch seconds (civil-from-days, no deps).
pub(crate) fn fmt_ts(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60
    )
}

// ---------------------------------------------------------------------
// Aggiornamenti
// ---------------------------------------------------------------------

struct OptsView {
    deep: bool,
    newuse: bool,
    with_bdeps: bool,
    usepkg: bool,
    keep_going: bool,
    extra: String,
    /// Solo per un client: `--oneshot`.
    oneshot: bool,
}

impl From<&UpdateOpts> for OptsView {
    fn from(o: &UpdateOpts) -> Self {
        Self {
            deep: o.deep,
            newuse: o.newuse,
            with_bdeps: o.with_bdeps,
            usepkg: o.usepkg,
            keep_going: o.keep_going,
            extra: o.extra_text.clone(),
            oneshot: false,
        }
    }
}

struct ArgErrView {
    number: usize,
    token: String,
    reason: String,
}

impl From<&InvalidArg> for ArgErrView {
    fn from(e: &InvalidArg) -> Self {
        Self {
            number: e.index + 1,
            token: e.token.clone(),
            reason: e.reason.clone(),
        }
    }
}

struct PlanRow {
    n: usize,
    code: &'static str,
    title: String,
    cp: String,
    from: String,
    to: String,
    use_add: String,
    use_del: String,
    why: String,
}

#[derive(Default)]
struct PlanSummary {
    upgrades: usize,
    news: usize,
    new_slots: usize,
    rebuilds: usize,
    binaries: usize,
    total: usize,
}

fn outcome_code(e: &pretend::Entry) -> (&'static str, String) {
    match e.outcome.as_str() {
        "upgrade" => ("U", crate::i18n::t("aggiornamento")),
        "new" if e.new_slot => ("NS", crate::i18n::t("nuovo slot")),
        "new" => ("N", crate::i18n::t("nuovo")),
        "reinstall" => ("R", crate::i18n::t("ricompilazione")),
        "downgrade" => ("D", crate::i18n::t("downgrade")),
        "already_installed" => ("=", crate::i18n::t("già installato")),
        "no_visible_candidate" => ("?", crate::i18n::t("nessun candidato visibile")),
        _ => ("?", crate::i18n::t("esito sconosciuto")),
    }
}

fn plan_rows(entries: Vec<pretend::Entry>) -> (Vec<PlanRow>, PlanSummary) {
    let mut summary = PlanSummary::default();
    let mut rows = Vec::with_capacity(entries.len());
    for e in entries {
        let (code, title) = outcome_code(&e);
        match code {
            "U" => summary.upgrades += 1,
            "N" => summary.news += 1,
            "NS" => summary.new_slots += 1,
            "R" => summary.rebuilds += 1,
            _ => {}
        }
        if !matches!(code, "=" | "?") {
            summary.total += 1;
            if e.source.as_deref() == Some("binary") {
                summary.binaries += 1;
            }
        }
        let why = if e.requested {
            "@world".to_owned()
        } else if let Some(first) = e.required_by.first() {
            match e.required_by.len() {
                1 => crate::i18n::tf("dipendenza di {0}", &[first]),
                n => crate::i18n::tf(
                    "dipendenza di {0} {1}",
                    &[
                        first,
                        &crate::i18n::tn("e {0} altro", "e {0} altri", (n - 1) as i64),
                    ],
                ),
            }
        } else {
            "—".to_owned()
        };
        let (minus, plus): (Vec<&String>, Vec<&String>) =
            e.changed_use.iter().partition(|f| f.starts_with('-'));
        rows.push(PlanRow {
            n: e.merge_order + 1,
            code,
            title,
            cp: format!("{}/{}", e.category, e.package),
            from: e.from_version.clone().unwrap_or_else(|| {
                if code == "R" {
                    e.version.clone()
                } else {
                    "—".to_owned()
                }
            }),
            to: if e.version.is_empty() {
                "—".to_owned()
            } else {
                e.version.clone()
            },
            use_add: plus.into_iter().cloned().collect::<Vec<_>>().join(" "),
            use_del: minus.into_iter().cloned().collect::<Vec<_>>().join(" "),
            why,
        });
    }
    (rows, summary)
}

struct ConflictView {
    cp: String,
    slot: String,
    version: String,
    atom: String,
}

impl From<pretend::SlotConflict> for ConflictView {
    fn from(c: pretend::SlotConflict) -> Self {
        Self {
            cp: c.cp,
            slot: c.slot,
            version: c.resolved_version,
            atom: c.conflicting_atom,
        }
    }
}

/// Plan-dependent part of the page: tiles, table, conflicts and the state
/// of the list (fresh / obsolete / computing). Also rendered alone by
/// `/fragments/updates-plan` (htmx polling and checkbox changes).
struct PlanView {
    has_plan: bool,
    /// First computation still running: nothing to show yet (not an error).
    pending: bool,
    plan_error: String,
    conflicts: Vec<ConflictView>,
    rows: Vec<PlanRow>,
    summary: PlanSummary,
    /// The list is not the current one: the system changed, the options
    /// differ, or a recomputation is running. Greys the list out, disables
    /// "Aggiorna tutto" and makes the wrapper poll the fragment.
    stale: bool,
    /// Line above the list saying how old / how obsolete it is.
    status: String,
    /// The fragment also carries the "Aggiorna tutto" block out of band.
    oob: bool,
    /// The resolver gave up (JSON `aborted`): no usable plan, the list is
    /// partial and "Aggiorna tutto" stays disabled. Empty when it finished,
    /// also with slot conflicts.
    aborted: String,
    /// While computing: "1.240 pacchetti analizzati · …" from the latest
    /// `progress` event, or just the elapsed time (backlog P3).
    progress: String,
    /// Latest stderr line of the running computation (backlog P22).
    stderr_line: String,
    /// Backtrack budget used, in percent; only when portuale knows a maximum.
    progress_bar: Option<u32>,
    /// Atoms the plan excludes (`--exclude`), shown with "Riammetti" and
    /// echoed in a hidden field so every submit carries them.
    exclude: Vec<String>,
}

#[derive(Template)]
#[template(path = "updates.html")]
struct UpdatesPage {
    title: String,
    active: &'static str,
    opts: OptsView,
    arg_error: Option<ArgErrView>,
    plan_cmd: String,
    plan: PlanView,
    news_known: bool,
    news_count: usize,
    notice: String,
    /// `content` of the no-JS `<meta http-equiv="refresh">`, or empty.
    refresh: String,
    /// Remote destination (`?dest=<client>`): the client's preview, no
    /// local resolver.
    dest: Option<String>,
    remote: RemoteView,
}

/// The preview block of a client's update page (P62): the outcome of the
/// `client-preview` job named by `?preview=`.
#[derive(Default)]
struct RemoteView {
    dest: String,
    /// The packages field: what the shown preview was asked for.
    packages: String,
    /// `none`, `gone`, `running`, `failed` or `done`.
    state: &'static str,
    job: String,
    age: String,
    rows: Vec<crate::client_preview::Row>,
    units: Option<u32>,
    diag_message: String,
    diag_remedy: String,
    log: String,
}

impl RemoteView {
    fn running(&self) -> bool {
        self.state == "running"
    }
}

/// Most bytes of a preview log shown in the page.
const PREVIEW_LOG_BYTES: usize = 64 * 1024;

fn remote_view(state: &AppState, dest: &str, preview: Option<&str>) -> RemoteView {
    let mut view = RemoteView {
        dest: dest.to_owned(),
        state: "none",
        ..RemoteView::default()
    };
    let Some(id) = preview.filter(|s| !s.is_empty()) else {
        return view;
    };
    // Only a preview of this client: any other id shows nothing of its job.
    let Some(job) = state
        .jobs
        .get(id)
        .filter(|j| j.kind == "client-preview" && j.target_host.as_deref() == Some(dest))
    else {
        view.state = "gone";
        return view;
    };
    view.job = job.id.clone();
    // `<bin> mrg <options> <atoms>`; every option is one `--x=y` word.
    view.packages = job
        .argv
        .iter()
        .skip(2)
        .filter(|a| !a.starts_with('-'))
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    if !job.status.is_terminal() {
        view.state = "running";
        return view;
    }
    let bytes = state
        .jobs
        .log_path(&job.id)
        .and_then(|p| std::fs::read(p).ok())
        .unwrap_or_default();
    let log = String::from_utf8_lossy(&bytes);
    let preview = crate::client_preview::parse(&log);
    view.rows = preview.rows;
    view.units = preview.units;
    view.age = cache::format_age(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
            .saturating_sub(job.created_at),
    );
    let from = bytes.len().saturating_sub(PREVIEW_LOG_BYTES);
    view.log = crate::ansi::strip_ansi(&String::from_utf8_lossy(&bytes[from..])).replace('\r', "");
    if job.status == Status::Done {
        view.state = "done";
    } else {
        view.state = "failed";
        if let Some(d) = crate::remote_diag::diagnose_run(job.remote.as_ref(), &log, job.exit_code)
        {
            view.diag_message = d.message;
            view.diag_remedy = d.remedy;
        }
        if view.log.is_empty() {
            view.log = job.error.unwrap_or_default();
        }
    }
    view
}

#[derive(Template)]
#[template(path = "updates_remote_result.html")]
struct ClientPreviewFragment {
    remote: RemoteView,
}

async fn fragment_client_preview(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let dest = params.get("dest").map_or("", |s| s.trim());
    if state.clients.get(dest).is_none() {
        return unknown_dest(dest);
    }
    let remote = remote_view(&state, dest, params.get("preview").map(String::as_str));
    Html(render_html(ClientPreviewFragment { remote })).into_response()
}

#[derive(Template)]
#[template(path = "updates_plan_fragment.html")]
struct UpdatesPlanFragment {
    plan: PlanView,
}

async fn news_count(state: &AppState) -> Option<usize> {
    let (status, body) = api::news(state).await;
    if status != StatusCode::OK {
        return None;
    }
    body.0
        .get("count")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
}

type Plan = (Vec<pretend::Entry>, Vec<pretend::SlotConflict>);

/// Cache namespace of the update plan.
pub(crate) const PLAN_NS: &str = "updates-plan";
/// How long a request waits for a never-computed plan before answering
/// with "calcolo in corso" and letting the page poll.
pub(crate) const PLAN_WAIT: Duration = Duration::from_millis(1500);

/// `emerge -puDN [options] [extra] @world` (the pinned plan argv).
fn plan_tail(opts: &UpdateOpts) -> Vec<String> {
    let mut tail = vec!["emerge".to_owned()];
    tail.extend(opts.argv_tail(true));
    tail.push("@world".to_owned());
    tail
}

fn plan_argv(state: &AppState, tail: &[String]) -> Vec<String> {
    let mut argv = vec![state.config.portuale_bin.clone()];
    argv.extend(tail.iter().cloned());
    argv.push("--json".to_owned());
    state.for_agent_parity(argv)
}

fn plan_from_result(result: &cache::ReadResult) -> Result<Plan, String> {
    match result {
        Err(e) => Err(crate::i18n::tf("backend non disponibile: {0}", &[e])),
        Ok(out) => match pretend::parse_entries(&out.stdout) {
            Ok(entries) => Ok((entries, pretend::slot_conflict_list(&out.stdout))),
            Err(_) if out.exit != 0 => {
                Err(crate::i18n::tf("pretend fallito (exit {0})", &[&out.exit]))
            }
            Err(e) => Err(crate::i18n::tf("output pretend illeggibile: {0}", &[&e])),
        },
    }
}

/// Index of the *fresh* default plan for the catalog badges (backlog P25),
/// or `None` when the cache is cold, obsolete, being recomputed or failed:
/// never starts a computation.
/// The index is built once per cached value (backlog P28).
pub(crate) fn fresh_plan_index(state: &AppState) -> Option<std::sync::Arc<pretend::PlanIndex>> {
    let argv = plan_argv(state, &plan_tail(&UpdateOpts::default()));
    state.cache.peek_fresh(PLAN_NS, &argv)?.plan_index()
}

/// Compute the first plan in the background at startup so the first visit
/// of `/updates` already finds a value.
pub fn warm_default_plan(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        let argv = plan_argv(&state, &plan_tail(&UpdateOpts::default()));
        // The default plan is recomputed after every change (backlog P23).
        state.cache.pin(PLAN_NS, &argv, api::READ_TIMEOUT_MS);
        state
            .cache
            .lookup(PLAN_NS, &argv, api::READ_TIMEOUT_MS, Duration::ZERO, false)
            .await;
    });
}

fn plan_view_error(message: String, oob: bool) -> PlanView {
    PlanView {
        has_plan: false,
        pending: false,
        plan_error: message,
        conflicts: Vec::new(),
        rows: Vec::new(),
        summary: PlanSummary::default(),
        stale: false,
        status: String::new(),
        oob,
        aborted: String::new(),
        progress: String::new(),
        stderr_line: String::new(),
        progress_bar: None,
        exclude: Vec::new(),
    }
}

/// Text and bar for a running computation (empty when nothing runs).
pub(crate) fn progress_parts(view: &cache::View) -> (String, Option<u32>) {
    if !view.computing {
        return (String::new(), None);
    }
    match (&view.progress, view.running_secs) {
        (Some(p), _) => (
            p.summary(),
            p.restart_fraction().map(|f| (f * 100.0).round() as u32),
        ),
        (None, Some(secs)) => (crate::i18n::tf("In corso da {0} s", &[&secs]), None),
        (None, None) => (String::new(), None),
    }
}

/// Last stderr line of a running computation (empty when nothing runs).
pub(crate) fn stderr_line_of(view: &cache::View) -> String {
    if view.computing {
        view.stderr_line.clone().unwrap_or_default()
    } else {
        String::new()
    }
}

/// Plan for `opts` from the read cache: the cached list is shown at once,
/// flagged obsolete when it no longer matches (see `LLM/backlog-P2.md`).
async fn plan_view(state: &AppState, opts: &UpdateOpts, force: bool, oob: bool) -> PlanView {
    let tail = plan_tail(opts);
    let argv = plan_argv(state, &tail);
    let view = state
        .cache
        .lookup(PLAN_NS, &argv, api::READ_TIMEOUT_MS, PLAN_WAIT, force)
        .await;
    let (progress, progress_bar) = progress_parts(&view);
    let Some(value) = view.value.clone() else {
        return PlanView {
            pending: true,
            stale: true,
            progress,
            progress_bar,
            stderr_line: stderr_line_of(&view),
            exclude: opts.exclude.clone(),
            status: crate::i18n::t("Calcolo del piano in corso…"),
            ..plan_view_error(
                crate::i18n::t("Il primo calcolo del piano può richiedere diversi secondi."),
                oob,
            )
        };
    };
    let age = cache::format_age(value.age_secs());
    let status = if view.fresh {
        crate::i18n::tf("Piano calcolato {0} fa.", &[&age])
    } else if view.other_argv {
        crate::i18n::tf(
            "Elenco calcolato {0} fa con altre opzioni (`{1}`): obsoleto, ricalcolo in corso…",
            &[&age, &display_argv(&value.argv)],
        )
    } else if force {
        crate::i18n::tf(
            "Ricalcolo richiesto: elenco di {0} fa, ricalcolo in corso…",
            &[&age],
        )
    } else {
        crate::i18n::tf(
            "Elenco di {0} fa: il sistema è cambiato dopo il calcolo, obsoleto. Ricalcolo in corso…",
            &[&age],
        )
    };
    let (has_plan, plan_error, entries, conflicts) = match plan_from_result(&value.result) {
        Ok((entries, conflicts)) => (true, String::new(), entries, conflicts),
        Err(e) => (false, e, Vec::new(), Vec::new()),
    };
    let aborted = match &value.result {
        Ok(out) => pretend::abort_reason(&out.stdout).unwrap_or_default(),
        Err(_) => String::new(),
    };
    let conflicts: Vec<ConflictView> = conflicts.into_iter().map(ConflictView::from).collect();
    let (rows, summary) = plan_rows(entries);
    PlanView {
        has_plan,
        pending: false,
        plan_error,
        conflicts,
        rows,
        summary,
        stale: !view.fresh,
        status,
        oob,
        aborted,
        progress,
        stderr_line: stderr_line_of(&view),
        progress_bar,
        exclude: opts.exclude.clone(),
    }
}

async fn render_updates(
    state: &AppState,
    opts: Result<UpdateOpts, (InvalidArg, UpdateOpts)>,
    notice: String,
    force: bool,
    page_params: Option<&HashMap<String, String>>,
    dest: Option<String>,
) -> String {
    let (opts, arg_error) = match opts {
        Ok(o) => (o, None),
        Err((e, o)) => (o, Some(ArgErrView::from(&e))),
    };
    let plan_cmd = format!("portuale {}", plan_tail(&opts).join(" "));
    // A remote destination shows the client's preview: the local resolver
    // never runs.
    if let Some(name) = dest.as_deref() {
        let preview = page_params
            .and_then(|p| p.get("preview"))
            .map(String::as_str);
        let mut remote = remote_view(state, name, preview);
        // Coming from the installed list: the field is prefilled.
        if remote.packages.is_empty()
            && let Some(wanted) = page_params.and_then(|p| p.get("packages"))
        {
            remote.packages = wanted.clone();
        }
        let refresh = page_params.map_or_else(String::new, |p| {
            crate::templates::refresh_content("/updates", p, remote.running())
        });
        let news = news_count(state).await;
        return render_html(UpdatesPage {
            title: crate::i18n::t("Aggiornamenti"),
            active: "updates",
            opts: OptsView {
                oneshot: page_params.is_some_and(|p| p.contains_key("oneshot")),
                ..OptsView::from(&opts)
            },
            arg_error,
            plan_cmd,
            plan: PlanView {
                exclude: opts.exclude.clone(),
                ..plan_view_error(String::new(), false)
            },
            news_known: news.is_some(),
            news_count: news.unwrap_or(0),
            notice,
            refresh,
            dest,
            remote,
        });
    }
    let (plan, news) = if arg_error.is_none() {
        tokio::join!(plan_view(state, &opts, force, false), news_count(state))
    } else {
        (
            PlanView {
                exclude: opts.exclude.clone(),
                ..plan_view_error(
                    crate::i18n::t("Piano non ricalcolato: correggi gli argomenti extra."),
                    false,
                )
            },
            news_count(state).await,
        )
    };
    // The no-JS reload only for a plain GET; never forces a recompute.
    let refresh = page_params.map_or_else(String::new, |p| {
        let mut p = p.clone();
        p.remove("refresh");
        crate::templates::refresh_content("/updates", &p, plan.pending || plan.stale)
    });
    render_html(UpdatesPage {
        title: crate::i18n::t("Aggiornamenti"),
        active: "updates",
        opts: OptsView::from(&opts),
        arg_error,
        plan_cmd,
        plan,
        news_known: news.is_some(),
        news_count: news.unwrap_or(0),
        notice,
        refresh,
        dest,
        remote: RemoteView::default(),
    })
}

/// `GET /fragments/updates-plan`: the plan block for the form's current
/// options (htmx: checkbox change after a debounce, and polling while the
/// shown list is obsolete). Invalid extra text answers 200 with the message
/// in place of the list, so htmx swaps it.
async fn fragment_updates_plan(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let plan = match opts_from_map(&params) {
        Ok(opts) => plan_view(&state, &opts, false, true).await,
        Err(OptsError::Arg(b)) => {
            let (e, o) = *b;
            PlanView {
                exclude: o.exclude,
                ..plan_view_error(
                    crate::i18n::tf(
                        "Argomento {0}: {1} — {2}",
                        &[&(e.index + 1), &e.token, &e.reason],
                    ),
                    true,
                )
            }
        }
        Err(OptsError::Exclude(msg)) => plan_view_error(msg, true),
    };
    Html(render_html(UpdatesPlanFragment { plan })).into_response()
}

/// Why the options of a request were rejected.
enum OptsError {
    /// Invalid "Argomenti extra"; carries the options to refill the form.
    Arg(Box<(InvalidArg, UpdateOpts)>),
    /// Invalid atom in the exclusions (only from a crafted request).
    Exclude(String),
}

/// Options from a string map; on invalid extra text keep the checkbox
/// state so the form refills, with the error.
fn opts_from_map(map: &HashMap<String, String>) -> Result<UpdateOpts, OptsError> {
    let lookup = |k: &str| map.get(k).map(|v| Value::String(v.clone()));
    let exclude = |o: &mut UpdateOpts| o.apply_exclude(lookup);
    match UpdateOpts::from_lookup(lookup) {
        Ok(mut o) => {
            exclude(&mut o).map_err(OptsError::Exclude)?;
            Ok(o)
        }
        Err(e) => {
            // Same switches, no extra: rebuild without the free text.
            let mut m = map.clone();
            let text = m.remove("extra").unwrap_or_default();
            let mut o = UpdateOpts::from_lookup(|k| m.get(k).map(|v| Value::String(v.clone())))
                .unwrap_or_default();
            o.extra_text = text;
            let _ = exclude(&mut o);
            Err(OptsError::Arg(Box::new((e, o))))
        }
    }
}

/// 422 page for an invalid exclusion atom; nothing is started.
async fn exclude_rejected(state: &AppState, msg: String) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Html(render_updates(state, Ok(UpdateOpts::default()), msg, false, None, None).await),
    )
        .into_response()
}

/// 404 page for an unknown remote destination.
fn unknown_dest(name: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Html(format!(
            "<p>{}</p>",
            crate::ansi::escape_html(&crate::i18n::tf("client sconosciuto: {0}", &[&name]))
        )),
    )
        .into_response()
}

async fn updates_page(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(dest) = params
        .get("dest")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        if state.clients.get(&dest).is_none() {
            return unknown_dest(&dest);
        }
        let no_marker = !params.contains_key("opts");
        let mut opts = match opts_from_map(&params) {
            Ok(o) => Ok(o),
            Err(OptsError::Arg(b)) => Err(*b),
            Err(OptsError::Exclude(msg)) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Html(
                        render_updates(
                            &state,
                            Ok(UpdateOpts::default()),
                            msg,
                            false,
                            None,
                            Some(dest),
                        )
                        .await,
                    ),
                )
                    .into_response();
            }
        };
        // `--keep-going` acceso di default sulla pagina di un client.
        if no_marker && !params.contains_key("keep_going") {
            match &mut opts {
                Ok(o) => o.keep_going = true,
                Err((_, o)) => o.keep_going = true,
            }
        }
        let status = if opts.is_err() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::OK
        };
        return (
            status,
            Html(
                render_updates(
                    &state,
                    opts,
                    String::new(),
                    false,
                    Some(&params),
                    Some(dest),
                )
                .await,
            ),
        )
            .into_response();
    }
    let opts = match opts_from_map(&params) {
        Ok(o) => Ok(o),
        Err(OptsError::Arg(b)) => Err(*b),
        Err(OptsError::Exclude(msg)) => return exclude_rejected(&state, msg).await,
    };
    let force = params.contains_key("refresh");
    let status = if opts.is_err() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    (
        status,
        Html(render_updates(&state, opts, String::new(), force, Some(&params), None).await),
    )
        .into_response()
}

/// `POST /updates`: validate the options (and the free field) and start
/// the update job, then go to its queue page; invalid input re-renders the
/// page with the message under the field (422), nothing is started.
///
/// With `dest=<client>` the update runs on that client: the `packages`
/// field carries atoms (empty is a 422); sets like `@world` and invalid
/// atoms are 422 in Italian (see the `@world` note in `LLM/backlog-P56.md`).
/// A one-item batch (S12) is created with `install_argv`.
async fn updates_start(
    State(state): State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    if let Some(dest) = form
        .get("dest")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        let Some(client) = state.clients.get(&dest) else {
            return unknown_dest(&dest);
        };
        let opts = match opts_from_map(&form) {
            Ok(o) => o,
            Err(OptsError::Arg(b)) => {
                let (e, o) = *b;
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Html(
                        render_updates(&state, Err((e, o)), String::new(), false, None, Some(dest))
                            .await,
                    ),
                )
                    .into_response();
            }
            Err(OptsError::Exclude(msg)) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Html(
                        render_updates(
                            &state,
                            Ok(UpdateOpts::default()),
                            msg,
                            false,
                            None,
                            Some(dest),
                        )
                        .await,
                    ),
                )
                    .into_response();
            }
        };
        let atoms: Vec<String> = form
            .get("packages")
            .map(|s| s.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default();
        if atoms.is_empty() {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Html(
                    render_updates(
                        &state,
                        Ok(opts),
                        crate::i18n::t("indica i pacchetti o `@world`"),
                        false,
                        None,
                        Some(dest),
                    )
                    .await,
                ),
            )
                .into_response();
        }
        // Dei set un client accetta solo `@world`, da solo (portuale #1168);
        // il resto torna 422 in italiano qui, senza mostrare il messaggio
        // inglese del validatore.
        let world = atoms.len() == 1 && atoms[0] == crate::remote::WORLD;
        if !world && let Some(set) = atoms.iter().find(|a| a.starts_with('@')).cloned() {
            // `notice` fuori dall'espressione con `.await`: il temporaneo
            // `&[&dyn Display]` di `tf` non deve finire nello stato del future
            // (`&dyn Display` non è `Send` e l'handler lo richiede).
            let notice = crate::i18n::tf(
                "il set {0} non si può usare su un client: indica solo `@world` oppure gli atomi categoria/pacchetto",
                &[&set],
            );
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Html(render_updates(&state, Ok(opts), notice, false, None, Some(dest)).await),
            )
                .into_response();
        }
        if !world
            && let Some(bad) = atoms
                .iter()
                .find(|a| validate::validate_atom(a).is_err())
                .cloned()
        {
            // Come sopra: `notice` fuori dall'espressione con `.await`.
            let notice = crate::i18n::tf("atomo non valido: {0}", &[&bad]);
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Html(render_updates(&state, Ok(opts), notice, false, None, Some(dest)).await),
            )
                .into_response();
        }
        let flags = crate::remote::RunFlags {
            keep_going: opts.keep_going,
            oneshot: form.contains_key("oneshot"),
        };
        let program = crate::api::remote_program(&state);
        if form.contains_key("preview") {
            return match crate::remote::preview_argv(&program, &client, &atoms, flags) {
                Ok(argv) => {
                    let agent = (client.agent != "default").then(|| client.agent.clone());
                    let id = state.jobs.create_remote_with_agent(
                        "client-preview",
                        argv,
                        Some(dest.clone()),
                        None,
                        agent,
                    );
                    let mut keep = String::new();
                    if flags.keep_going {
                        keep.push_str("&keep_going=on");
                    }
                    if flags.oneshot {
                        keep.push_str("&oneshot=on");
                    }
                    Redirect::to(&format!("/updates?dest={dest}&opts=1{keep}&preview={id}"))
                        .into_response()
                }
                Err(e) => (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Html(render_updates(&state, Ok(opts), e, false, None, Some(dest)).await),
                )
                    .into_response(),
            };
        }
        return match state.batches.start(
            "update",
            &program,
            std::slice::from_ref(&client),
            &atoms,
            flags,
            false,
        ) {
            Ok(batch) => Redirect::to(&format!("/batches/{}", batch.id)).into_response(),
            Err(e) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Html(render_updates(&state, Ok(opts), e, false, None, Some(dest)).await),
            )
                .into_response(),
        };
    }
    let opts = match opts_from_map(&form) {
        Ok(o) => o,
        Err(OptsError::Arg(b)) => {
            let (e, o) = *b;
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Html(render_updates(&state, Err((e, o)), String::new(), false, None, None).await),
            )
                .into_response();
        }
        Err(OptsError::Exclude(msg)) => return exclude_rejected(&state, msg).await,
    };
    let target = match form.get("target").map(String::as_str).unwrap_or("world") {
        "system" => "@system".to_owned(),
        "world" | "" => "@world".to_owned(),
        atom => match validate::validate_atom(atom) {
            Ok(atom) => atom,
            Err(e) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Html(render_updates(&state, Ok(opts), e, false, None, None).await),
                )
                    .into_response();
            }
        },
    };
    let (argv, user_extra) = opts.job_argv(&state.config.portuale_bin, target);
    let id = state.jobs.create_with_extra("update", argv, user_extra);
    Redirect::to(&format!("/queue?job={id}")).into_response()
}

async fn updates_sync(State(state): State<AppState>) -> Response {
    let id = state.jobs.create(
        "sync",
        vec![
            state.config.portuale_bin.clone(),
            "emerge".to_owned(),
            "--sync".to_owned(),
        ],
    );
    Redirect::to(&format!("/queue?job={id}")).into_response()
}

// ---------------------------------------------------------------------
// Coda
// ---------------------------------------------------------------------

fn status_view(s: Status) -> (String, &'static str) {
    match s {
        Status::Queued => (crate::i18n::t("in attesa"), "ops-st ops-st-q"),
        Status::Running => (crate::i18n::t("in esecuzione"), "ops-st ops-st-run"),
        Status::Done => (crate::i18n::t("completato"), "ops-st ops-st-ok"),
        Status::Failed => (crate::i18n::t("fallito"), "ops-st ops-st-ko"),
        Status::Cancelled => (crate::i18n::t("annullato"), "ops-st ops-st-q"),
    }
}

/// «da 12 s» / «da 3 min» / «da 2 h»: how long ago the cancel was asked.
pub(crate) fn since_label(since: u64, now: u64) -> String {
    let d = now.saturating_sub(since);
    if d < 60 {
        crate::i18n::tf("da {0} s", &[&d])
    } else if d < 3600 {
        crate::i18n::tf("da {0} min", &[&(d / 60)])
    } else {
        crate::i18n::tf("da {0} h", &[&(d / 3600)])
    }
}

/// Status badge of a job: a running job being cancelled is shown as such,
/// not as plain «in esecuzione» (the status itself stays `running`).
fn job_status_view(job: &Job) -> (String, &'static str) {
    if job.status == Status::Running && job.cancelling {
        (
            crate::i18n::t("annullamento in corso"),
            "ops-st ops-st-warn",
        )
    } else {
        status_view(job.status)
    }
}

struct JobItem {
    id: String,
    label: String,
    status_label: String,
    status_cls: &'static str,
    meta: String,
    selected: bool,
    agent: String,
    /// Remote client this job runs against (`target_host`), or empty for
    /// local jobs (P54: badge with the same style as the agent name).
    dest: String,
}

fn job_item(job: &Job, selected: &str, show_agent: bool, show_default: bool) -> JobItem {
    let (status_label, status_cls) = job_status_view(job);
    let meta = match (job.status, job.exit_code) {
        (Status::Running, _) if job.cancelling => job
            .cancel_requested_at
            .map(|at| since_label(at, crate::jobs::JobManager::now_secs()))
            .unwrap_or_default(),
        (Status::Failed, Some(code)) => {
            crate::i18n::tf("{0} · exit {1}", &[&fmt_ts(job.created_at), &code])
        }
        _ => fmt_ts(job.created_at),
    };
    JobItem {
        id: job.id.clone(),
        label: display_argv(&job.argv),
        status_label,
        status_cls,
        meta,
        selected: job.id == selected,
        dest: job.target_host.clone().unwrap_or_default(),
        agent: if show_agent {
            // Local jobs carry no agent: show the `default` name only when
            // several agents are configured and the `default` one is among
            // them (`tool` jobs always run here, so they never show it).
            // Only display: `Job.agent` stays `None`, the scheduler lane
            // does not change.
            job.agent.clone().unwrap_or_else(|| {
                if show_default && job.kind != "tool" {
                    "default".to_owned()
                } else {
                    String::new()
                }
            })
        } else {
            String::new()
        },
    }
}

#[derive(Template)]
#[template(path = "queue_list.html")]
struct QueueListTpl {
    active: Vec<JobItem>,
    queued: Vec<JobItem>,
    history: Vec<JobItem>,
    /// Current `dest` filter, echoed in the row links so a click keeps
    /// the selection (empty = no filter, links stay as before).
    dest: String,
}

/// Whether `job` belongs to the `dest` filter (P54): empty shows all,
/// `_local` only jobs without `target_host`, anything else only the jobs
/// whose `target_host` is exactly that name (never a prefix match).
fn job_matches_dest(job: &Job, dest: &str) -> bool {
    if dest.is_empty() {
        true
    } else if dest == "_local" {
        job.target_host.is_none()
    } else {
        job.target_host.as_deref() == Some(dest)
    }
}

fn render_queue_list(state: &AppState, selected: &str, dest: &str) -> String {
    let jobs = state.jobs.list();
    let names = state.agent_names();
    let show_agent = names.len() > 1;
    let show_default = show_agent && names.iter().any(|n| n == "default");
    let mut active = Vec::new();
    let mut queued = Vec::new();
    let mut history = Vec::new();
    for job in jobs.iter().rev() {
        if !job_matches_dest(job, dest) {
            continue;
        }
        let item = job_item(job, selected, show_agent, show_default);
        match job.status {
            Status::Running => active.push(item),
            Status::Queued => queued.push(item),
            _ if history.len() < 30 => history.push(item),
            _ => {}
        }
    }
    // The queue is FIFO: show the next job to run first.
    queued.reverse();
    render_html(QueueListTpl {
        active,
        queued,
        history,
        dest: dest.to_owned(),
    })
}

/// Default selection among the jobs visible under `dest`: the running
/// job, else the next queued one, else the most recent finished one
/// (an unknown `dest` selects nothing).
fn default_job(state: &AppState, dest: &str) -> String {
    let jobs = state.jobs.list();
    let visible: Vec<&Job> = jobs.iter().filter(|j| job_matches_dest(j, dest)).collect();
    visible
        .iter()
        .find(|j| j.status == Status::Running)
        .or_else(|| visible.iter().find(|j| j.status == Status::Queued))
        .or_else(|| visible.last())
        .map(|j| j.id.clone())
        .unwrap_or_default()
}

/// How a job on the agent reports itself, ready for the templates.
#[derive(Default)]
pub(crate) struct ProgressView {
    pub has: bool,
    /// 0..=100, from the packages done over the packages in the run.
    pub pct: u32,
    pub text: String,
    pub question: String,
    pub choices: Vec<String>,
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub(crate) fn progress_view(job: &Job) -> ProgressView {
    let Some(p) = job.progress.as_ref() else {
        return ProgressView::default();
    };
    let of = if p.of > 0 { p.of } else { p.total.unwrap_or(0) };
    let mut text = String::new();
    if p.n > 0 {
        text = crate::i18n::tf("pacchetto {0} di {1}", &[&p.n, &p.of.max(p.n)]);
        if !p.cpv.is_empty() {
            text.push_str(&format!(" · {}", p.cpv));
        }
        if !p.phase.is_empty() {
            text.push_str(&format!(" · {}", p.phase));
        }
        if let Some(f) = &p.fetch {
            let bytes = human_bytes(f.bytes);
            let fetch = match f.total {
                Some(total) => crate::i18n::tf(
                    "scarico {0} {1} di {2}",
                    &[&f.file, &bytes, &human_bytes(total)],
                ),
                None => crate::i18n::tf("scarico {0} {1}", &[&f.file, &bytes]),
            };
            text.push_str(&format!(" · {fetch}"));
        }
        text.push_str(&format!(
            " · {}",
            crate::i18n::tf("{0} completati", &[&p.done])
        ));
    } else if let Some(total) = p.total {
        text = crate::i18n::tn(
            "piano di {0} pacchetto",
            "piano di {0} pacchetti",
            i64::from(total),
        );
    }
    let (question, choices) = p
        .prompt
        .as_ref()
        .map(|q| (q.question.clone(), q.choices.clone()))
        .unwrap_or_default();
    ProgressView {
        has: !text.is_empty() || !question.is_empty(),
        pct: (p.done * 100).checked_div(of).unwrap_or(0).min(100),
        text,
        question,
        choices,
    }
}

/// Diagnosis of a failed remote job from its log file, when the log shows
/// a known cause. Only jobs with `target_host` are diagnosed: a local job
/// never changes. Reads the same file the log download serves.
pub(crate) fn job_diagnosis(state: &AppState, job: &Job) -> Option<crate::remote_diag::Diagnosis> {
    if job.target_host.is_none() || job.status != Status::Failed {
        return None;
    }
    let bytes = state
        .jobs
        .log_path(&job.id)
        .and_then(|path| std::fs::read(path).ok())
        .unwrap_or_default();
    crate::remote_diag::diagnose_run(
        job.remote.as_ref(),
        &String::from_utf8_lossy(&bytes),
        job.exit_code,
    )
}

#[derive(Template)]
#[template(path = "queue_job.html")]
struct QueueJobTpl {
    progress: ProgressView,
    id: String,
    short_id: String,
    argv_parts: Vec<(String, bool)>,
    has_extra: bool,
    kind: String,
    status_label: String,
    status_cls: &'static str,
    created: String,
    exit_code: String,
    error: String,
    running: bool,
    queued: bool,
    done: bool,
    failed: bool,
    cancelled: bool,
    cancelling: bool,
    cancel_since: String,
    active: bool,
    can_retry: bool,
    attachable: bool,
    config_link: bool,
    /// A known remote failure cause: message and remedy above the log.
    has_diag: bool,
    diag_message: String,
    diag_remedy: String,
    /// Counts of a remote run, empty when it sent none.
    remote_summary: String,
}

/// Finished jobs can be repeated, except config edits (they were applied
/// when asked) and a root shell (it must be asked for again, on purpose).
fn can_retry(job: &Job) -> bool {
    job.status.is_terminal()
        && !job.kind.starts_with("config-")
        && job.kind != "shell"
        && !job.argv.is_empty()
}

fn render_queue_job(state: &AppState, job: &Job) -> String {
    let (status_label, status_cls) = job_status_view(job);
    let terminal = job.status.is_terminal();
    let cancelling = job.status == Status::Running && job.cancelling;
    let (has_diag, diag_message, diag_remedy) = match job_diagnosis(state, job) {
        Some(d) => (true, d.message, d.remedy),
        None => (false, String::new(), String::new()),
    };
    render_html(QueueJobTpl {
        progress: progress_view(job),
        id: job.id.clone(),
        short_id: job.id.chars().take(10).collect(),
        argv_parts: argv_parts(job),
        has_extra: job.user_extra.as_ref().is_some_and(|e| !e.is_empty()),
        kind: job.kind.clone(),
        status_label,
        status_cls,
        created: fmt_ts(job.created_at),
        exit_code: job.exit_code.map(|c| c.to_string()).unwrap_or_default(),
        error: job.error.clone().unwrap_or_default(),
        running: job.status == Status::Running,
        queued: job.status == Status::Queued,
        done: job.status == Status::Done,
        failed: job.status == Status::Failed,
        cancelled: job.status == Status::Cancelled,
        cancelling,
        cancel_since: job
            .cancel_requested_at
            .map(|at| since_label(at, crate::jobs::JobManager::now_secs()))
            .unwrap_or_default(),
        active: !terminal,
        can_retry: can_retry(job),
        attachable: job.status == Status::Running && job.agent_job.is_some(),
        config_link: job.status == Status::Done && job.kind == "update",
        has_diag,
        diag_message,
        diag_remedy,
        remote_summary: job
            .remote
            .as_ref()
            .and_then(|r| r.summary)
            .map(|s| {
                crate::i18n::tf(
                    "Sul client: {0} installati, {1} falliti, {2} saltati",
                    &[&s.merged, &s.failed, &s.skipped],
                )
            })
            .unwrap_or_default(),
    })
}

struct PkgView {
    cpv: String,
    outcome: String,
    state: String,
    state_cls: &'static str,
    duration: String,
}

#[derive(Template)]
#[template(path = "queue_packages.html")]
struct QueuePackagesTpl {
    rows: Vec<PkgView>,
    summary: String,
}

fn outcome_label(outcome: &str) -> String {
    match outcome {
        "new" => crate::i18n::t("nuovo"),
        "upgrade" => crate::i18n::t("aggiornamento"),
        "downgrade" => crate::i18n::t("downgrade"),
        "reinstall" => crate::i18n::t("ricompilazione"),
        _ => String::new(),
    }
}

fn render_queue_packages(state: &AppState, id: &str) -> String {
    use crate::jobs::PkgState;
    let detail = state.jobs.detail(id).unwrap_or_default();
    let (mut done, mut failed, mut running) = (0, 0, 0);
    let rows: Vec<PkgView> = detail
        .packages
        .iter()
        .map(|p| {
            let (label, cls) = match &p.state {
                PkgState::Pending => (crate::i18n::t("in attesa"), "ops-st ops-st-q"),
                PkgState::Running(phase) => {
                    running += 1;
                    let label = if phase.is_empty() {
                        crate::i18n::t("in corso")
                    } else {
                        crate::i18n::tf("in corso · {0}", &[phase])
                    };
                    (label, "ops-st ops-st-run")
                }
                PkgState::Done => {
                    done += 1;
                    (crate::i18n::t("completato"), "ops-st ops-st-ok")
                }
                PkgState::Failed => {
                    failed += 1;
                    (crate::i18n::t("fallito"), "ops-st ops-st-ko")
                }
            };
            PkgView {
                cpv: p.cpv.clone(),
                outcome: outcome_label(&p.outcome),
                state: label,
                state_cls: cls,
                duration: p.duration_ms.map(duration_label).unwrap_or_default(),
            }
        })
        .collect();
    let summary = format!(
        "{} · {}",
        crate::i18n::tn("{0} pacchetto", "{0} pacchetti", rows.len() as i64),
        crate::i18n::tf(
            "{0} completati · {1} in corso · {2} falliti",
            &[&done, &running, &failed]
        )
    );
    render_html(QueuePackagesTpl { rows, summary })
}

/// `81234` → `1m 21s`.
pub(crate) fn duration_label(ms: u64) -> String {
    let s = ms / 1000;
    match (s / 3600, s / 60 % 60, s % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s:02}s"),
        (h, m, s) => format!("{h}h {m:02}m {s:02}s"),
    }
}

struct ElogLine {
    level: String,
    cls: &'static str,
    msg: String,
}

struct ElogGroup {
    cpv: String,
    worst_cls: &'static str,
    msgs: Vec<ElogLine>,
}

#[derive(Template)]
#[template(path = "queue_elog.html")]
struct QueueElogTpl {
    groups: Vec<ElogGroup>,
    dropped: usize,
    max: usize,
}

fn elog_class(level: &str) -> &'static str {
    match level {
        "warn" => "lv-warn",
        "error" => "lv-error",
        "qa" => "lv-qa",
        _ => "lv-info",
    }
}

fn render_queue_elog(state: &AppState, id: &str) -> String {
    let detail = state.jobs.detail(id).unwrap_or_default();
    let rank = |cls: &str| match cls {
        "lv-error" => 3,
        "lv-warn" => 2,
        "lv-qa" => 1,
        _ => 0,
    };
    let mut groups: Vec<ElogGroup> = Vec::new();
    for m in &detail.elog {
        let cls = elog_class(&m.level);
        let line = ElogLine {
            level: m.level.to_uppercase(),
            cls,
            msg: m.msg.clone(),
        };
        match groups.iter_mut().find(|g| g.cpv == m.cpv) {
            Some(g) => {
                if rank(cls) > rank(g.worst_cls) {
                    g.worst_cls = cls;
                }
                g.msgs.push(line);
            }
            None => groups.push(ElogGroup {
                cpv: m.cpv.clone(),
                worst_cls: cls,
                msgs: vec![line],
            }),
        }
    }
    render_html(QueueElogTpl {
        groups,
        dropped: detail.elog_dropped,
        max: crate::jobs::MAX_ELOG,
    })
}

async fn fragment_queue_packages(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let id = params.get("job").cloned().unwrap_or_default();
    match state.jobs.get(&id) {
        Some(_) => Html(render_queue_packages(&state, &id)).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p class=\"error\">{}</p>",
                crate::i18n::t("Job non trovato.")
            )),
        )
            .into_response(),
    }
}

async fn fragment_queue_elog(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let id = params.get("job").cloned().unwrap_or_default();
    match state.jobs.get(&id) {
        Some(_) => Html(render_queue_elog(&state, &id)).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p class=\"error\">{}</p>",
                crate::i18n::t("Job non trovato.")
            )),
        )
            .into_response(),
    }
}

#[derive(Template)]
#[template(path = "queue.html")]
struct QueuePage {
    title: String,
    active: &'static str,
    list_html: String,
    job_html: String,
    id: String,
    missing: String,
    /// `log`, `packages` or `elog`.
    tab: &'static str,
    tab_html: String,
    /// The job still runs: the tab refreshes itself.
    live: bool,
    /// Current `dest` filter (`""` = all, `_local` = local only).
    dest: String,
    /// Registered client names for the «Destinazione» selector.
    clients: Vec<String>,
}

async fn queue_page(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let dest = params
        .get("dest")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let requested = params.get("job").map(|s| s.trim().to_owned());
    let (selected, job, missing) = match requested.filter(|s| !s.is_empty()) {
        Some(id) => match state.jobs.get(&id) {
            Some(job) => (id, Some(job), String::new()),
            None => (String::new(), None, id),
        },
        None => {
            let id = default_job(&state, &dest);
            let job = state.jobs.get(&id);
            (id, job, String::new())
        }
    };
    let status = if missing.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    };
    let tab = match params.get("tab").map(String::as_str) {
        Some("packages") => "packages",
        Some("elog") => "elog",
        _ => "log",
    };
    let tab_html = match (tab, job.as_ref()) {
        ("packages", Some(_)) => render_queue_packages(&state, &selected),
        ("elog", Some(_)) => render_queue_elog(&state, &selected),
        _ => String::new(),
    };
    let live = job.as_ref().is_some_and(|j| !j.status.is_terminal());
    let mut clients: Vec<String> = state.clients.list().into_iter().map(|c| c.name).collect();
    clients.sort();
    let page = QueuePage {
        tab,
        tab_html,
        live,
        title: crate::i18n::t("Coda"),
        active: "queue",
        list_html: render_queue_list(&state, &selected, &dest),
        job_html: job
            .as_ref()
            .map(|job| render_queue_job(&state, job))
            .unwrap_or_default(),
        id: if job.is_some() {
            selected
        } else {
            String::new()
        },
        missing,
        dest,
        clients,
    };
    (status, Html(render_html(page))).into_response()
}

async fn fragment_queue_list(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let selected = params.get("job").cloned().unwrap_or_default();
    let dest = params
        .get("dest")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    Html(render_queue_list(&state, &selected, &dest))
}

async fn fragment_queue_job(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let id = params.get("job").cloned().unwrap_or_default();
    match state.jobs.get(&id) {
        Some(job) => Html(render_queue_job(&state, &job)).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p class=\"error\">{}</p>",
                crate::i18n::t("Job non trovato.")
            )),
        )
            .into_response(),
    }
}

async fn queue_cancel(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if state.jobs.get(&id).is_none() {
        return (
            StatusCode::NOT_FOUND,
            Html(format!("<p>{}</p>", crate::i18n::t("Job non trovato."))),
        )
            .into_response();
    }
    // Already-terminal jobs are a harmless no-op: the page just reloads.
    state.jobs.cancel(&id);
    Redirect::to(&format!("/queue?job={id}")).into_response()
}

#[derive(Deserialize)]
struct AnswerForm {
    text: String,
}

/// The buttons of a job's question post here; a refused answer says why.
async fn queue_answer(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<AnswerForm>,
) -> Response {
    match state.jobs.answer(&id, &form.text).await {
        Ok(()) => Redirect::to(&format!("/queue?job={id}")).into_response(),
        Err(e) => {
            let (status, axum::Json(body)) = crate::api::answer_response(&id, Err(e));
            let message = body["error"]["message"]
                .as_str()
                .map_or_else(|| crate::i18n::t("errore"), str::to_owned);
            (
                status,
                Html(format!("<p class=\"error\">{}</p>", escape_html(&message))),
            )
                .into_response()
        }
    }
}

/// Retry re-queues the stored argv (it was validated when the job was
/// first created) as a new job, leaving the old one in the history.
async fn queue_retry(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let Some(job) = state.jobs.get(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Html(format!("<p>{}</p>", crate::i18n::t("Job non trovato."))),
        )
            .into_response();
    };
    if !can_retry(&job) {
        return (
            StatusCode::CONFLICT,
            Html(format!(
                "<p>{}</p>",
                crate::i18n::t("Questo job non si può ripetere.")
            )),
        )
            .into_response();
    }
    let new_id = state
        .jobs
        .create_with_extra(job.kind, job.argv, job.user_extra);
    Redirect::to(&format!("/queue?job={new_id}")).into_response()
}

async fn queue_log(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let Some(path) = state.jobs.log_path(&id) else {
        return (
            StatusCode::NOT_FOUND,
            format!("{}\n", crate::i18n::t("job non trovato")),
        )
            .into_response();
    };
    let bytes = std::fs::read(path).unwrap_or_default();
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{id}.log\""),
            ),
        ],
        bytes,
    )
        .into_response()
}

// ---------------------------------------------------------------------
// Configurazione
// ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    World,
    Use,
    Keywords,
    Mask,
    MakeConf,
    News,
    Files,
}

impl Section {
    fn parse(s: Option<&str>) -> Self {
        match s {
            Some("use") => Self::Use,
            Some("keywords") => Self::Keywords,
            Some("mask") => Self::Mask,
            Some("make-conf") => Self::MakeConf,
            Some("news") => Self::News,
            Some("files") => Self::Files,
            _ => Self::World,
        }
    }
}

struct WorldRow {
    atom: String,
    removable: bool,
}

struct UseRow {
    atom: String,
    flags: String,
    file: String,
    removable: bool,
}

/// One `atom value…` line from `package.accept_keywords`, `package.mask`
/// or `package.unmask`; read-only.
struct ConfigLineRow {
    atom: String,
    value: String,
    file: String,
}

/// One displayed `make.conf` variable; hidden values already carry the
/// placeholder, so the raw secret never reaches the template.
struct MakeConfRow {
    name: String,
    value: String,
    file: String,
    hidden: bool,
}

/// One effective value of the make.conf tab.
struct EffectiveRow {
    name: String,
    value: String,
    hidden: bool,
    /// Where the value comes from, in Italian.
    origin: String,
    /// Token-level origin (incremental variables only; empty otherwise).
    tokens: Vec<TokenRow>,
}

struct TokenRow {
    text: String,
    from_make_conf: bool,
    /// `-flag` of make.conf absent from the effective value.
    inert: bool,
    /// Tooltip of a make.conf `-flag` (empty when unknown).
    note: String,
}

/// One available profile of the read-only list.
struct ProfileRow {
    name: String,
    arch: String,
    status: String,
    active: bool,
    /// What `sestante profile set` takes; empty when it cannot be offered.
    target: String,
}

/// Confirmation page of a profile change.
#[derive(Template)]
#[template(path = "config_profile.html")]
struct ProfilePage {
    title: String,
    active: &'static str,
    current: String,
    target: String,
    status: String,
    change: crate::profile::Change,
    has_agent: bool,
}

/// The listed, inactive profile whose target is exactly `set`: nothing
/// else ever reaches the command line.
fn switchable(state: &AppState, set: &str) -> Option<crate::profile::ProfileEntry> {
    crate::profile::list_profiles(&state.config.make_profile)
        .into_iter()
        .find(|p| !p.active && !p.target.is_empty() && p.target == set)
}

fn unknown_profile(set: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Html(format!(
            "<p>{}</p>",
            crate::ansi::escape_html(&crate::i18n::tf("profilo non disponibile: {0}", &[&set]))
        )),
    )
        .into_response()
}

async fn profile_confirm_page(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let set = params.get("set").map_or("", String::as_str);
    let Some(entry) = switchable(&state, set) else {
        return unknown_profile(set);
    };
    let current = crate::profile::read_profile(&state.config.make_profile)
        .map(|p| p.name)
        .unwrap_or_default();
    let change = crate::profile::change_preview(&state.config.make_profile, &entry.dir);
    Html(render_html(ProfilePage {
        title: crate::i18n::t("Cambia profilo"),
        active: "config",
        current,
        target: entry.target,
        status: entry.status,
        change,
        has_agent: crate::maintenance::has_agent(&state),
    }))
    .into_response()
}

/// `POST /config/profile`: `sestante profile set` on the agent.
async fn profile_set(
    State(state): State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let set = form.get("set").map_or("", String::as_str);
    let Some(entry) = switchable(&state, set) else {
        return unknown_profile(set);
    };
    // Without the agent ponte would run it itself, and it is not root.
    if !crate::maintenance::has_agent(&state) {
        return (
            StatusCode::CONFLICT,
            Html(format!(
                "<p>{}</p>",
                crate::ansi::escape_html(&crate::i18n::t(
                    "Per cambiare profilo serve portuale-agent."
                ))
            )),
        )
            .into_response();
    }
    let argv = profile_set_argv(&state.config.sestante_bin, &entry.target);
    let id = state.jobs.create("profile", argv);
    Redirect::to(&format!("/queue?job={id}")).into_response()
}

fn profile_set_argv(sestante: &str, target: &str) -> Vec<String> {
    [sestante, "profile", "set", target]
        .map(str::to_owned)
        .to_vec()
}

/// The effective-values block of the make.conf tab: the table, or the
/// "not available" note. The "still computing" block is the polling
/// pending block instead (backlog P27).
#[derive(Template)]
#[template(path = "config_effective.html")]
struct EffectiveTpl {
    available: bool,
    rows: Vec<EffectiveRow>,
    has_tokens: bool,
}

struct NewsRow {
    id: u64,
    date: String,
    title: String,
}

struct DiffLine {
    cls: &'static str,
    text: String,
}

struct CfgFile {
    target: String,
    pending: String,
    is_new: bool,
    diff: Vec<DiffLine>,
}

#[derive(Template)]
#[template(path = "config.html")]
struct ConfigPage {
    title: String,
    active: &'static str,
    world_on: bool,
    use_on: bool,
    keywords_on: bool,
    mask_on: bool,
    make_conf_on: bool,
    news_on: bool,
    files_on: bool,
    news_count: usize,
    files_count: usize,
    flash_ok: String,
    flash_err: String,
    world: Vec<WorldRow>,
    use_rows: Vec<UseRow>,
    use_is_dir: bool,
    use_path: String,
    keyword_rows: Vec<ConfigLineRow>,
    keyword_is_dir: bool,
    keyword_present: bool,
    keyword_path: String,
    mask_rows: Vec<ConfigLineRow>,
    mask_is_dir: bool,
    mask_present: bool,
    mask_path: String,
    unmask_rows: Vec<ConfigLineRow>,
    unmask_is_dir: bool,
    unmask_present: bool,
    unmask_path: String,
    make_conf_rows: Vec<MakeConfRow>,
    make_conf_is_dir: bool,
    make_conf_present: bool,
    make_conf_path: String,
    profile_name: String,
    profile_target: String,
    profile_found: bool,
    make_profile_path: String,
    /// The effective-values block (table or polling pending block).
    effective_html: String,
    /// `content` of the no-JS `<meta http-equiv="refresh">`, or empty.
    refresh: String,
    profiles: Vec<ProfileRow>,
    /// Profiles of `profiles_arch` shown out of `profiles_total`.
    profiles_total: usize,
    profiles_arch: String,
    profiles_all: bool,
    /// Ignored `source` lines of make.conf.
    make_conf_notes: Vec<String>,
    news_available: bool,
    news: Vec<NewsRow>,
    cfg_files: Vec<CfgFile>,
}

/// Directories scanned for pending `._cfgNNNN_*` updates
/// (`PONTE_CONFIG_PROTECT`, colon-separated; default `/etc`).
fn config_protect_dirs() -> Vec<PathBuf> {
    std::env::var("PONTE_CONFIG_PROTECT")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/etc".to_owned())
        .split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// `._cfg0000_sshd_config` → `sshd_config`.
fn cfg_target_name(file: &str) -> Option<&str> {
    let rest = file.strip_prefix("._cfg")?;
    let (num, name) = rest.split_once('_')?;
    (num.len() == 4 && num.chars().all(|c| c.is_ascii_digit()) && !name.is_empty()).then_some(name)
}

/// Find pending config updates (bounded depth and count; symlinks are
/// never followed).
fn find_pending_cfg(roots: &[PathBuf]) -> Vec<(PathBuf, PathBuf)> {
    fn walk(dir: &FsPath, depth: usize, out: &mut Vec<(PathBuf, PathBuf)>) {
        if depth > 6 || out.len() >= 100 {
            return;
        }
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = read.filter_map(Result::ok).collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if kind.is_dir() {
                walk(&entry.path(), depth + 1, out);
            } else if kind.is_file()
                && let Some(target) = cfg_target_name(&name)
            {
                out.push((dir.join(target), entry.path()));
            }
        }
    }
    let mut out = Vec::new();
    for root in roots {
        walk(root, 0, &mut out);
    }
    out
}

async fn load_cfg_files(limit_diffs: bool) -> Vec<CfgFile> {
    let mut files = Vec::new();
    for (target, pending) in find_pending_cfg(&config_protect_dirs()) {
        let is_new = !target.exists();
        let mut diff = Vec::new();
        if !limit_diffs && !is_new {
            let argv = vec![
                "diff".to_owned(),
                "-u".to_owned(),
                "--".to_owned(),
                target.to_string_lossy().into_owned(),
                pending.to_string_lossy().into_owned(),
            ];
            // `diff` exits 1 when the files differ: still a result.
            if let Ok(out) = cli::run_read(&argv, 10_000).await {
                diff = out
                    .stdout
                    .lines()
                    .filter(|l| !l.starts_with("--- ") && !l.starts_with("+++ "))
                    .take(300)
                    .map(|l| DiffLine {
                        cls: match l.as_bytes().first() {
                            Some(b'+') => "ops-d-a",
                            Some(b'-') => "ops-d-r",
                            Some(b'@') => "ops-d-h",
                            _ => "",
                        },
                        text: l.to_owned(),
                    })
                    .collect();
            }
        }
        files.push(CfgFile {
            target: target.to_string_lossy().into_owned(),
            pending: pending.to_string_lossy().into_owned(),
            is_new,
            diff,
        });
    }
    files
}

/// Meaningful lines of a `package.*` file or directory with the file each
/// comes from, at most 500: same reader as the «Aggiornabile» badge
/// (`pkgrules::read_rule_lines_labeled`: recursive, hidden files and
/// backups skipped) so tab and badge never diverge.
fn read_package_lines(path: &FsPath) -> (Vec<(String, String)>, bool) {
    crate::pkgrules::read_rule_lines_labeled(path, 500)
}

/// `atom value…` view of [`read_package_lines`] output.
fn config_line_rows(lines: Vec<(String, String)>) -> Vec<ConfigLineRow> {
    lines
        .into_iter()
        .map(|(file, line)| {
            let (atom, value) = match line.split_once(char::is_whitespace) {
                Some((a, v)) => (a.to_owned(), v.trim().to_owned()),
                None => (line, String::new()),
            };
            ConfigLineRow { atom, value, file }
        })
        .collect()
}

/// A missing path is shown as "file non presente" by the read-only tabs.
fn path_present(path: &FsPath) -> bool {
    std::fs::metadata(path).is_ok()
}

#[derive(Default)]
struct Flash {
    ok: String,
    err: String,
}

/// How long the make.conf tab waits for the effective values before it
/// renders anyway and lets the fragment poll.
const CONFIG_PAGE_WAIT: Duration = Duration::from_millis(300);

/// Italian origin of an effective value.
fn effective_origin(e: &crate::profile::EffectiveVar) -> String {
    if !e.from_make_conf {
        return crate::i18n::t("dal profilo/ambiente");
    }
    let base = if e.matches_make_conf {
        "make.conf".to_owned()
    } else {
        crate::i18n::t("make.conf, combinato con profilo/ambiente")
    };
    match e.source_file.as_deref() {
        // The main file is already named «make.conf».
        Some(f) if f != "make.conf" => crate::i18n::tf("{0} ({1})", &[&base, &f]),
        _ => base,
    }
}

/// HTML of the effective-values block: the table when the values are ready
/// within `wait`, else the pending block polling
/// `/fragments/config-effective` (the page itself renders at once).
async fn effective_block(
    state: &AppState,
    make_conf_vars: &[api::MakeConfVar],
    wait: Duration,
) -> String {
    match crate::profile::effective_ready(state, make_conf_vars, wait).await {
        Ok(Some(rows)) => {
            let rows: Vec<EffectiveRow> = rows
                .into_iter()
                .map(|e| EffectiveRow {
                    origin: effective_origin(&e),
                    tokens: e
                        .tokens
                        .unwrap_or_default()
                        .into_iter()
                        .map(|t| TokenRow {
                            text: t.token,
                            from_make_conf: t.from_make_conf,
                            inert: t.inert,
                            note: t.note.unwrap_or_default().to_owned(),
                        })
                        .collect(),
                    name: e.name,
                    value: e.value,
                    hidden: e.hidden,
                })
                .collect();
            render_html(EffectiveTpl {
                available: true,
                has_tokens: rows.iter().any(|r| !r.tokens.is_empty()),
                rows,
            })
        }
        Ok(None) => render_html(EffectiveTpl {
            available: false,
            rows: Vec::new(),
            has_tokens: false,
        }),
        Err(view) => crate::templates::pending_html(
            &view,
            "/fragments/config-effective".to_owned(),
            crate::templates::PendingKind::Block,
        ),
    }
}

/// `GET /fragments/config-effective`: the effective-values block alone,
/// polled by the make.conf tab while it computes.
async fn fragment_config_effective(State(state): State<AppState>) -> Html<String> {
    let (_, vars) =
        api::read_make_conf_vars(&state.config.make_conf).unwrap_or((false, Vec::new()));
    Html(effective_block(&state, &vars, PLAN_WAIT).await)
}

async fn render_config(
    state: &AppState,
    section: Section,
    flash: Flash,
    page_params: Option<&HashMap<String, String>>,
) -> String {
    let (news_res, cfg_files) =
        tokio::join!(api::news(state), load_cfg_files(section != Section::Files));
    let (news_status, news_body) = news_res;
    let news_available = news_status == StatusCode::OK;
    let news: Vec<NewsRow> = if news_available {
        news_body
            .0
            .get("items")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|i| NewsRow {
                        id: i.get("id").and_then(Value::as_u64).unwrap_or(0),
                        date: i
                            .get("date")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        title: i
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    // Same blank/`#`-comment skipping as `api::world`; an unreadable file
    // renders an empty list (the add form still works: the API creates it).
    let world: Vec<WorldRow> = std::fs::read_to_string(&state.config.world_file)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| WorldRow {
            atom: line.to_owned(),
            removable: validate::validate_atom(line).is_ok(),
        })
        .collect();

    let (lines, use_is_dir) = read_package_lines(&state.config.use_file);
    let use_rows = lines
        .into_iter()
        .map(|(file, line)| {
            let (atom, flags) = match line.split_once(char::is_whitespace) {
                Some((a, f)) => (a.to_owned(), f.trim().to_owned()),
                None => (line.clone(), String::new()),
            };
            let removable = !use_is_dir
                && validate::validate_atom(&atom).is_ok()
                && validate::validate_config_value("use", &flags).is_ok();
            UseRow {
                atom,
                flags,
                file,
                removable,
            }
        })
        .collect();

    let (keyword_lines, keyword_is_dir) = read_package_lines(&state.config.keywords_file);
    let keyword_rows = config_line_rows(keyword_lines);
    let (mask_lines, mask_is_dir) = read_package_lines(&state.config.mask_file);
    let mask_rows = config_line_rows(mask_lines);
    let (unmask_lines, unmask_is_dir) = read_package_lines(&state.config.unmask_file);
    let unmask_rows = config_line_rows(unmask_lines);
    let api::MakeConfRead {
        present: make_conf_present,
        vars: make_conf_vars,
        notes: make_conf_notes,
        ..
    } = api::read_make_conf(&state.config.make_conf).unwrap_or(api::MakeConfRead {
        present: false,
        vars: Vec::new(),
        notes: Vec::new(),
        sourced: Vec::new(),
    });
    let profiles_all = page_params.is_some_and(|p| p.get("all").is_some_and(|v| v == "1"));
    let mut profiles_total = 0;
    let mut profiles_arch = String::new();
    let (effective_html, profiles) = if section == Section::MakeConf {
        let list = crate::profile::list_profiles(&state.config.make_profile);
        profiles_total = list.len();
        profiles_arch = crate::profile::host_arch(&list);
        let list = if profiles_all {
            list
        } else {
            crate::profile::filter_by_arch(list, &profiles_arch)
        };
        (
            effective_block(state, &make_conf_vars, CONFIG_PAGE_WAIT).await,
            list.into_iter()
                .map(|p| ProfileRow {
                    name: p.name,
                    arch: p.arch,
                    status: p.status,
                    active: p.active,
                    target: p.target,
                })
                .collect(),
        )
    } else {
        (String::new(), Vec::new())
    };
    let refresh = page_params.map_or_else(String::new, |p| {
        crate::templates::refresh_content(
            "/config",
            p,
            crate::templates::is_pending(&effective_html),
        )
    });
    let profile = crate::profile::read_profile(&state.config.make_profile);
    let make_conf_rows = make_conf_vars
        .into_iter()
        .map(|v| MakeConfRow {
            name: v.name,
            value: v.value,
            file: v.file,
            hidden: v.hidden,
        })
        .collect();

    render_html(ConfigPage {
        title: crate::i18n::t("Configurazione"),
        active: "config",
        world_on: section == Section::World,
        use_on: section == Section::Use,
        keywords_on: section == Section::Keywords,
        mask_on: section == Section::Mask,
        make_conf_on: section == Section::MakeConf,
        news_on: section == Section::News,
        files_on: section == Section::Files,
        news_count: news.len(),
        files_count: cfg_files.len(),
        flash_ok: flash.ok,
        flash_err: flash.err,
        world,
        use_rows,
        use_is_dir,
        use_path: state.config.use_file.to_string_lossy().into_owned(),
        keyword_rows,
        keyword_is_dir,
        keyword_present: path_present(&state.config.keywords_file),
        keyword_path: state.config.keywords_file.to_string_lossy().into_owned(),
        mask_rows,
        mask_is_dir,
        mask_present: path_present(&state.config.mask_file),
        mask_path: state.config.mask_file.to_string_lossy().into_owned(),
        unmask_rows,
        unmask_is_dir,
        unmask_present: path_present(&state.config.unmask_file),
        unmask_path: state.config.unmask_file.to_string_lossy().into_owned(),
        make_conf_rows,
        make_conf_is_dir: state.config.make_conf.is_dir(),
        make_conf_present,
        make_conf_path: state.config.make_conf.to_string_lossy().into_owned(),
        profile_found: profile.is_some(),
        profile_name: profile.as_ref().map(|p| p.name.clone()).unwrap_or_default(),
        profile_target: profile.map(|p| p.target).unwrap_or_default(),
        make_profile_path: state.config.make_profile.to_string_lossy().into_owned(),
        effective_html,
        refresh,
        profiles,
        profiles_total,
        profiles_arch,
        profiles_all,
        make_conf_notes,
        news_available,
        news,
        cfg_files: if section == Section::Files {
            cfg_files
        } else {
            Vec::new()
        },
    })
}

async fn config_page(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let section = Section::parse(params.get("s").map(String::as_str));
    Html(render_config(&state, section, Flash::default(), Some(&params)).await)
}

fn api_message(body: &Value) -> String {
    body.get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .map_or_else(|| crate::i18n::t("operazione rifiutata"), str::to_owned)
}

/// Turn an API answer into the flash message and the page status.
fn flash_from(status: StatusCode, body: &Value, ok_msg: String) -> (StatusCode, Flash) {
    if status == StatusCode::ACCEPTED {
        (
            StatusCode::OK,
            Flash {
                ok: ok_msg,
                err: String::new(),
            },
        )
    } else {
        (
            status,
            Flash {
                ok: String::new(),
                err: api_message(body),
            },
        )
    }
}

/// `POST /config/world` with `add` or `remove`: the atomic world-file
/// edit of `POST /api/v1/config/world`, re-rendering the page.
async fn config_world_post(
    State(state): State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let add = form.get("add").cloned();
    let remove = form.get("remove").cloned();
    let ok_msg = match (&add, &remove) {
        (Some(a), _) if !a.trim().is_empty() => {
            crate::i18n::tf("Aggiunto al world: {0}", &[&a.trim()])
        }
        (_, Some(r)) if !r.trim().is_empty() => {
            crate::i18n::tf("Tolto dal world: {0}", &[&r.trim()])
        }
        _ => String::new(),
    };
    let (status, body) = api::config_world(
        State(state.clone()),
        JsonOrForm(api::WorldBody { add, remove }),
    )
    .await;
    let (status, flash) = flash_from(status, &body.0, ok_msg);
    (
        status,
        Html(render_config(&state, Section::World, flash, None).await),
    )
        .into_response()
}

/// `POST /config/use` with `atom`, `value` (and `remove=on` to delete the
/// exact line): the atomic append/remove of `POST /api/v1/config/use`.
async fn config_use_post(
    State(state): State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let atom = form.get("atom").cloned().unwrap_or_default();
    let value = form.get("value").cloned().unwrap_or_default();
    let removing = form.get("remove").is_some_and(|v| v == "on" || v == "true");
    let ok_msg = if removing {
        crate::i18n::tf("Eliminata la riga {0} {1}", &[&atom.trim(), &value.trim()])
    } else {
        crate::i18n::tf("Aggiunta la riga {0} {1}", &[&atom.trim(), &value.trim()])
    };
    let body = api::ConfigValueBody {
        atom,
        value,
        remove: removing.then_some(Value::Bool(true)),
    };
    let (status, body) = api::config_use(State(state.clone()), JsonOrForm(body)).await;
    let (status, flash) = flash_from(status, &body.0, ok_msg);
    (
        status,
        Html(render_config(&state, Section::Use, flash, None).await),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{FetchProgress, JobProgress, Prompt};

    fn running_job(progress: Option<JobProgress>) -> Job {
        Job {
            id: "01JOBIDJOBID".to_owned(),
            kind: "update".to_owned(),
            argv: vec!["/usr/bin/portuale".to_owned(), "emerge".to_owned()],
            user_extra: None,
            status: Status::Running,
            exit_code: None,
            error: None,
            created_at: 0,
            cancel_requested_at: None,
            cancelling: false,
            progress,
            agent_job: None,
            target_host: None,
            batch_id: None,
            agent: None,
            remote: None,
        }
    }

    fn state_with_events(lines: &[&str]) -> (AppState, String) {
        let dir = std::env::temp_dir().join(format!("ponte-pages-unit-{}", std::process::id()));
        let jobs = crate::jobs::JobManager::new(dir, 1);
        let state = AppState::new(crate::config::Config::from_env(), jobs);
        let id = state.jobs.create_done("update", vec!["p".to_owned()]);
        for line in lines {
            state.jobs.note_event(&id, line);
        }
        (state, id)
    }

    /// Bare state for rendering a job that needs no log: diagnosis only
    /// runs on failed remote jobs, so no log file is ever read here.
    fn bare_state() -> AppState {
        let dir =
            std::env::temp_dir().join(format!("ponte-pages-diag-unit-{}", std::process::id()));
        let jobs = crate::jobs::JobManager::new(dir, 1);
        AppState::new(crate::config::Config::from_env(), jobs)
    }

    #[test]
    fn packages_tab_lists_the_plan_with_states() {
        let (state, id) = state_with_events(&[
            r#"{"ev":"plan","entries":[{"category":"a","package":"b","version":"1","outcome":"new"},{"category":"c","package":"d","version":"2","outcome":"upgrade"}]}"#,
            r#"{"ev":"pkg_start","n":1,"of":2,"cpv":"a/b-1"}"#,
            r#"{"ev":"phase","cpv":"a/b-1","phase":"compile"}"#,
        ]);
        let html = render_queue_packages(&state, &id);
        assert!(html.contains("a/b-1") && html.contains("c/d-2"), "{html}");
        assert!(html.contains("in corso · compile"), "{html}");
        assert!(
            html.contains("in attesa") && html.contains("aggiornamento"),
            "{html}"
        );
        assert!(
            html.contains("2 pacchetti · 0 completati · 1 in corso · 0 falliti"),
            "{html}"
        );
    }

    #[test]
    fn packages_and_elog_tabs_say_so_when_there_is_nothing() {
        let (state, id) = state_with_events(&[]);
        assert!(render_queue_packages(&state, &id).contains("Nessun dato per pacchetto"));
        assert!(render_queue_elog(&state, &id).contains("Nessun messaggio elog"));
    }

    #[test]
    fn elog_tab_groups_by_package_and_marks_the_worst_level() {
        let (state, id) = state_with_events(&[
            r#"{"ev":"elog","cpv":"a/b-1","level":"info","msg":"fine"}"#,
            r#"{"ev":"elog","cpv":"c/d-2","level":"warn","msg":"<b>careful</b>"}"#,
            r#"{"ev":"elog","cpv":"a/b-1","level":"error","msg":"broken"}"#,
        ]);
        let html = render_queue_elog(&state, &id);
        assert_eq!(html.matches("<section").count(), 2, "{html}");
        assert!(
            html.contains("lg-msg lv-error"),
            "worst level of a/b-1: {html}"
        );
        assert!(
            html.contains("&#60;b&#62;careful") || html.contains("&lt;b&gt;careful"),
            "escaped: {html}"
        );
        assert!(!html.contains("<b>careful</b>"), "{html}");
    }

    #[test]
    fn durations_read_as_minutes_and_seconds() {
        assert_eq!(duration_label(900), "0s");
        assert_eq!(duration_label(81_234), "1m 21s");
        assert_eq!(duration_label(3_725_000), "1h 02m 05s");
    }

    #[test]
    fn profile_set_passes_the_agent_allowlist() {
        for target in ["default/linux/amd64/23.0", "ovl:default/linux/amd64/23.0+x"] {
            let argv = super::profile_set_argv("/usr/bin/sestante", target);
            if let Err(refused) = portuale_agent_proto::validate_argv("profile", &argv[2..], &[]) {
                panic!("{argv:?}: {refused:?}");
            }
        }
    }

    #[test]
    fn a_root_shell_is_never_repeated_by_retry() {
        let mut job = running_job(None);
        job.status = Status::Done;
        assert!(can_retry(&job));
        job.kind = "shell".to_owned();
        assert!(
            !can_retry(&job),
            "a root shell is asked for again, on purpose"
        );
        job.kind = "config-world".to_owned();
        assert!(!can_retry(&job));
        job.kind = "update".to_owned();
        job.status = Status::Running;
        assert!(!can_retry(&job), "only finished jobs");
    }

    #[test]
    fn without_events_the_bar_stays_indeterminate() {
        let state = bare_state();
        let html = render_queue_job(&state, &running_job(None));
        assert!(html.contains("bar indeterminate"), "{html}");
        assert!(!html.contains("/answer"), "{html}");
    }

    #[test]
    fn progress_text_bar_and_question_are_rendered() {
        let progress = JobProgress {
            total: Some(4),
            n: 2,
            of: 4,
            cpv: "dev-libs/foo-1.0".to_owned(),
            phase: "compile".to_owned(),
            fetch: Some(FetchProgress {
                file: "foo-1.0.tar.gz".to_owned(),
                bytes: 1536,
                total: Some(3 * 1024 * 1024),
            }),
            done: 1,
            prompt: Some(Prompt {
                id: "1".to_owned(),
                question: "Procedere?".to_owned(),
                choices: vec!["Yes".to_owned(), "No".to_owned()],
            }),
        };
        let view = progress_view(&running_job(Some(progress.clone())));
        assert_eq!(view.pct, 25);
        assert_eq!(
            view.text,
            "pacchetto 2 di 4 · dev-libs/foo-1.0 · compile · scarico foo-1.0.tar.gz 1.5 KiB di 3.0 MiB · 1 completati"
        );
        let state = bare_state();
        let html = render_queue_job(&state, &running_job(Some(progress)));
        assert!(html.contains("aria-valuenow=\"25\""), "{html}");
        assert!(html.contains("style=\"width: 25%\""), "{html}");
        assert!(html.contains("Procedere?"), "{html}");
        assert!(
            html.contains("action=\"/queue/01JOBIDJOBID/answer\""),
            "{html}"
        );
        assert!(html.contains("name=\"text\" value=\"Yes\""), "{html}");
        assert!(!html.contains("bar indeterminate"), "{html}");
    }
}

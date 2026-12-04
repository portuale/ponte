//! HTMX frontend: server-rendered pages (askama) plus HTML fragments.
//!
//! Pages (`/`, `/discover`, `/installed`, `/updates`, `/queue`, `/config`,
//! `/tools`, `/shell`)
//! render the shell with the sidebar; tables refresh through the fragment
//! endpoints (`/fragments/search-rows|package-detail|jobs|installed-rows|
//! updates-rows`). Every state-changing control is a plain `POST` form, so
//! the UI degrades to full-page posts without JS; htmx only enhances via
//! `hx-get`/`hx-post`. Fragment handlers reuse the argv pins documented in
//! `api.rs` and degrade to a 200 HTML error row (never a JSON error) when
//! the backend is unavailable.

use std::collections::HashMap;

use askama::Template;
use axum::{
    Router,
    extract::{Query, State},
    http::{StatusCode, header},
    response::Html,
    routing::get,
};

use crate::pages_ops::PLAN_WAIT as PAGE_WAIT;
use crate::{AppState, api, eix, pretend, validate};

// Portage: no CLI here renders HTML; the argv pins below mirror `api.rs`
// (`sestante eix --json`, `portuale emerge -puDN @world --json`).

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(discover))
        .route("/discover", get(discover))
        .route("/installed", get(installed))
        .route("/packages/{cat}/{pkg}", get(crate::catalog::package_page))
        .route("/tools", get(tools))
        .route("/shell", get(terminal))
        .route(
            "/fragments/sidebar-status",
            get(crate::sidebar::fragment_sidebar_status),
        )
        .route("/fragments/queue-dock", get(fragment_queue_dock))
        .route("/fragments/search-rows", get(fragment_search_rows))
        .route("/fragments/package-detail", get(fragment_package_detail))
        .route(
            "/fragments/package-preview/{cat}/{pkg}",
            get(crate::catalog::package_preview),
        )
        .route("/fragments/jobs", get(fragment_jobs))
        .route("/fragments/installed-rows", get(fragment_installed_rows))
        .route(
            "/fragments/depclean-preview",
            get(fragment_depclean_preview),
        )
        .route("/fragments/updates-rows", get(fragment_updates_rows))
        .route("/static/style.css", get(style))
        .route("/static/htmx.min.js", get(htmx_js))
        .route("/static/htmx-ext-sse.js", get(sse_js))
        .route(
            "/static/ponte.js",
            get(|| async { asset(JS_TYPE, PONTE_JS) }),
        )
        .route(
            "/static/xterm.js",
            get(|| async { asset(JS_TYPE, XTERM_JS) }),
        )
        .route(
            "/static/xterm.css",
            get(|| async { asset("text/css", XTERM_CSS) }),
        )
        .route(
            "/static/xterm-addon-fit.js",
            get(|| async { asset(JS_TYPE, XTERM_FIT_JS) }),
        )
        .route(
            "/static/xterm-addon-webgl.js",
            get(|| async { asset(JS_TYPE, XTERM_WEBGL_JS) }),
        )
        .with_state(state)
}

const CSS: &str = include_str!("../static/style.css");
// Vendored JS (pinned versions + hashes in `static/README.md`): the
// daemon often runs offline, so no CDN — everything loads same-origin.
const HTMX_JS: &str = include_str!("../static/htmx.min.js");
const SSE_JS: &str = include_str!("../static/htmx-ext-sse.js");

const JS_TYPE: &str = "application/javascript";
// App island script + xterm (loaded on `/shell` only); versions in README.
const PONTE_JS: &str = include_str!("../static/ponte.js");
const XTERM_JS: &str = include_str!("../static/xterm.js");
const XTERM_CSS: &str = include_str!("../static/xterm.css");
const XTERM_FIT_JS: &str = include_str!("../static/xterm-addon-fit.js");
const XTERM_WEBGL_JS: &str = include_str!("../static/xterm-addon-webgl.js");

fn asset(
    content_type: &'static str,
    body: &'static str,
) -> (
    StatusCode,
    [(header::HeaderName, &'static str); 1],
    &'static str,
) {
    (StatusCode::OK, [(header::CONTENT_TYPE, content_type)], body)
}

async fn style() -> (
    StatusCode,
    [(header::HeaderName, &'static str); 1],
    &'static str,
) {
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/css")], CSS)
}

async fn htmx_js() -> (
    StatusCode,
    [(header::HeaderName, &'static str); 1],
    &'static str,
) {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/javascript")],
        HTMX_JS,
    )
}

async fn sse_js() -> (
    StatusCode,
    [(header::HeaderName, &'static str); 1],
    &'static str,
) {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/javascript")],
        SSE_JS,
    )
}

/// Every template renders infallibly by construction; a failure degrades
/// to an empty string (the page shell with its sidebar still goes out).
pub(crate) fn render_html(t: impl Template) -> String {
    t.render().unwrap_or_default()
}

/// 409-style hint shared by every eix-backed fragment/page (spec §2: the
/// UI shows the hint to run `eix-update` when the cache is absent).
pub(crate) fn eix_cache_error(state: &AppState) -> Option<String> {
    if std::fs::metadata(state.config.eix_cache()).is_ok() {
        None
    } else {
        Some("eix cache mancante: run eix-update".to_owned())
    }
}

// Fragments.

/// Where the "calcolo in corso" block sits, which decides its markup and
/// how the polling request replaces it.
pub(crate) enum PendingKind {
    /// A table row spanning `cols` columns, replaced by the rows.
    Row(usize),
    /// A block replaced by the content it stands for.
    Block,
    /// The whole `#detail` panel, swapped as a whole (nothing else of it is
    /// known yet).
    Detail,
}

#[derive(Template)]
#[template(path = "read_pending.html")]
struct ReadPendingTpl {
    row: bool,
    cols: usize,
    url: String,
    target: &'static str,
    swap: &'static str,
    progress: String,
    stderr_line: String,
}

/// Percent-encode a query value (RFC 3986 unreserved characters stay).
pub(crate) fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(b));
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Marker class of every "calcolo in corso" block.
pub(crate) fn is_pending(html: &str) -> bool {
    html.contains("class=\"ops-progress\"")
}

/// Most no-JS automatic reloads of a page whose reads are still computing.
const MAX_REFRESHES: u32 = 15;

/// `content` of a `<meta http-equiv="refresh">` for a page that still has
/// a pending block, so that without JS it reloads itself every 2 s; empty
/// when nothing is pending. The attempt number travels in `?r=N`: past
/// [`MAX_REFRESHES`] the page stops reloading (a stuck computation must
/// not reload forever) and only the manual «Ricarica» link remains. Only
/// used inside `<noscript>` of whole pages, never of fragments.
pub(crate) fn refresh_content(
    path: &str,
    params: &HashMap<String, String>,
    pending: bool,
) -> String {
    let tries = params
        .get("r")
        .and_then(|r| r.parse::<u32>().ok())
        .unwrap_or(0);
    if !pending || tries >= MAX_REFRESHES {
        return String::new();
    }
    let mut rest: Vec<(&String, &String)> = params.iter().filter(|(k, _)| *k != "r").collect();
    rest.sort();
    let mut url = String::from(path);
    url.push('?');
    for (k, v) in rest {
        url.push_str(&format!("{}={}&", url_encode(k), url_encode(v)));
    }
    url.push_str(&format!("r={}", tries + 1));
    format!("2;url={url}")
}

/// "In calcolo… N s · ultima riga di stderr" for a read that is not ready
/// yet, polling `url` every second (the same scheme as the plan fragment,
/// backlog P23). Without JS the link reloads the page.
pub(crate) fn pending_html(view: &crate::cache::View, url: String, kind: PendingKind) -> String {
    let (row, cols, target, swap) = match kind {
        PendingKind::Row(cols) => (true, cols, "this", "outerHTML"),
        PendingKind::Block => (false, 0, "this", "outerHTML"),
        PendingKind::Detail => (false, 0, "#detail", "innerHTML"),
    };
    render_html(ReadPendingTpl {
        row,
        cols,
        url,
        target,
        swap,
        progress: crate::pages_ops::progress_parts(view).0,
        stderr_line: crate::pages_ops::stderr_line_of(view),
    })
}

#[derive(Template)]
#[template(path = "search_rows.html")]
struct SearchRowsTpl {
    q_empty: bool,
    rows: Vec<SearchRow>,
    has_error: bool,
    error: String,
}

struct SearchRow {
    cp: String,
    versions: String,
    installed: String,
    description: String,
    /// `none` / `inst` / `upd` (a visible newer version exists in an
    /// installed slot).
    state: &'static str,
    /// Why the row is upgradable (badge `title`).
    title: String,
}

fn search_row(item: eix::SearchItem) -> SearchRow {
    let state = if item.installed.is_empty() {
        "none"
    } else if item.upgradable {
        "upd"
    } else {
        "inst"
    };
    SearchRow {
        state,
        title: eix::upgrade_title(&item.upgrades, item.in_plan),
        cp: format!("{}/{}", item.category, item.package),
        versions: item.versions.join(", "),
        installed: if item.installed.is_empty() {
            "—".to_owned()
        } else {
            item.installed.join(", ")
        },
        description: item.description.unwrap_or_default(),
    }
}

fn search_error(error: String) -> String {
    render_html(SearchRowsTpl {
        q_empty: false,
        rows: Vec::new(),
        has_error: true,
        error,
    })
}

/// Shared by `GET /discover` (server-rendered, works without JS) and
/// `GET /fragments/search-rows` (htmx partial refresh).
async fn render_search_rows(
    state: &AppState,
    q: &str,
    installed_only: bool,
    limit: usize,
) -> String {
    if q.trim().is_empty() {
        return render_html(SearchRowsTpl {
            q_empty: true,
            rows: Vec::new(),
            has_error: false,
            error: String::new(),
        });
    }
    if let Some(err) = eix_cache_error(state) {
        return search_error(err);
    }
    // Pinned argv mirrors `api::search`: `sestante eix --json <q>`.
    let argv = vec![
        state.config.sestante_bin.clone(),
        "eix".to_owned(),
        "--json".to_owned(),
        q.to_owned(),
    ];
    let out = match state
        .cache
        .lookup_ready("search", &argv, api::READ_TIMEOUT_MS, PAGE_WAIT)
        .await
    {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return search_error(format!("backend non disponibile: {e}")),
        Err(view) => {
            let url = format!(
                "/fragments/search-rows?q={}&installed_only={installed_only}&limit={limit}",
                url_encode(q)
            );
            return pending_html(&view, url, PendingKind::Row(4));
        }
    };
    if out.exit != 0 {
        return search_error(format!("eix fallito (exit {})", out.exit));
    }
    let mut items = match eix::parse_search(&out.stdout) {
        Ok(items) => items,
        Err(e) => return search_error(format!("output eix illeggibile: {e}")),
    };
    if installed_only {
        items.retain(|item| !item.installed.is_empty());
    }
    items.truncate(limit);
    crate::catalog::Annotator::load(state)
        .await
        .items(&mut items);
    render_html(SearchRowsTpl {
        q_empty: false,
        rows: items.into_iter().map(search_row).collect(),
        has_error: false,
        error: String::new(),
    })
}

async fn fragment_search_rows(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let q = params.get("q").map(String::as_str).unwrap_or("");
    let installed_only = params
        .get("installed_only")
        .is_some_and(|v| v == "true" || v == "1");
    let limit = eix::clamp_limit(params.get("limit").map(String::as_str));
    Html(render_search_rows(&state, q, installed_only, limit).await)
}

#[derive(Template)]
#[template(path = "package_detail.html")]
struct PackageDetailTpl {
    cp: String,
    description: String,
    versions: String,
    installed: String,
    best: String,
    upgrade_title: String,
    is_installed: bool,
    in_world: bool,
    has_error: bool,
    error: String,
    /// Preview block, or its "calcolo in corso" placeholder polling only
    /// `/fragments/package-preview` (backlog P26).
    preview_html: String,
}

/// Detail panel: always renders the Installa/Rimuovi plain `POST` forms
/// (no-JS degradation) with an error note on top when the backend fails.
/// On success it adds the `emerge --pretend` preview (`catalog`).
async fn render_package_detail(state: &AppState, cp: &str) -> String {
    let mut tpl = PackageDetailTpl {
        cp: cp.to_owned(),
        description: String::new(),
        versions: String::new(),
        installed: "—".to_owned(),
        best: String::new(),
        upgrade_title: String::new(),
        is_installed: false,
        in_world: crate::catalog::world_set(state).contains(cp),
        has_error: false,
        error: String::new(),
        preview_html: String::new(),
    };
    if let Err(e) = validate::validate_atom(cp) {
        tpl.has_error = true;
        tpl.error = e;
        return render_html(tpl);
    }
    if let Some(err) = eix_cache_error(state) {
        tpl.has_error = true;
        tpl.error = err;
        return render_html(tpl);
    }
    // `sestante eix --json --exact <cp>` through the cache (same argv as
    // `api::detail`): cached, and recomputed eagerly after a change.
    let out = match crate::catalog::exact_ready(state, cp, PAGE_WAIT).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => {
            tpl.has_error = true;
            tpl.error = format!("backend non disponibile: {e}");
            return render_html(tpl);
        }
        Err(view) => {
            let url = format!("/fragments/package-detail?cp={}", url_encode(cp));
            return pending_html(&view, url, PendingKind::Detail);
        }
    };
    if out.exit != 0 {
        tpl.has_error = true;
        tpl.error = format!("eix fallito (exit {})", out.exit);
        return render_html(tpl);
    }
    match eix::parse_detail(&out.stdout, cp) {
        Ok(mut d) => {
            crate::catalog::Annotator::load(state).await.detail(&mut d);
            tpl.upgrade_title = eix::upgrade_title(&d.upgrades, d.in_plan);
            tpl.description = d.description.unwrap_or_default();
            tpl.best = d.available_versions.last().cloned().unwrap_or_default();
            tpl.versions = d.available_versions.join(", ");
            tpl.is_installed = d.installed_version.is_some();
            tpl.installed = d.installed_version.unwrap_or_else(|| "—".to_owned());
            tpl.preview_html = crate::catalog::render_preview(
                state,
                cp,
                crate::catalog::PreviewStyle::Box,
                PAGE_WAIT,
            )
            .await;
        }
        Err(e) => {
            tpl.has_error = true;
            tpl.error = e;
        }
    }
    render_html(tpl)
}

async fn fragment_package_detail(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let cp = params.get("cp").map(String::as_str).unwrap_or("");
    Html(render_package_detail(&state, cp).await)
}

struct JobView {
    id: String,
    short_id: String,
    kind: String,
    status: String,
    terminal: bool,
    cancelling: bool,
    cancel_since: String,
    exit: String,
    argv: String,
    has_retry: bool,
    retry_action: String,
    retry_name: String,
    retry_value: String,
}

/// Retry is client-side (spec §3.3): re-`POST` the same body. Only the
/// single-target kinds reconstruct a body from the pinned argv shapes in
/// `api.rs` (atom/target is always the last argv element).
fn retry_for(kind: &str, argv: &[String]) -> Option<(String, String, String)> {
    let last = argv.last().cloned()?;
    match kind {
        "install" => Some((
            "/api/v1/operations/install".to_owned(),
            "atom".to_owned(),
            last,
        )),
        "remove" => Some((
            "/api/v1/operations/remove".to_owned(),
            "atom".to_owned(),
            last,
        )),
        "update" => Some((
            "/api/v1/operations/update".to_owned(),
            "target".to_owned(),
            match last.as_str() {
                "@world" => "world".to_owned(),
                "@system" => "system".to_owned(),
                atom => atom.to_owned(),
            },
        )),
        _ => None,
    }
}

fn job_view(job: crate::jobs::Job) -> JobView {
    let terminal = job.status.is_terminal();
    let retry = if terminal {
        retry_for(&job.kind, &job.argv)
    } else {
        None
    };
    JobView {
        short_id: job.id.chars().take(8).collect(),
        id: job.id.clone(),
        status: api::status_name(job.status).to_owned(),
        terminal,
        cancelling: job.status == crate::jobs::Status::Running && job.cancelling,
        cancel_since: job
            .cancel_requested_at
            .map(|at| {
                format!(
                    " ({})",
                    crate::pages_ops::since_label(at, crate::jobs::JobManager::now_secs())
                )
            })
            .unwrap_or_default(),
        exit: job
            .exit_code
            .map(|code| format!(" ({code})"))
            .unwrap_or_default(),
        argv: job.argv.join(" "),
        has_retry: retry.is_some(),
        retry_action: retry.as_ref().map(|r| r.0.clone()).unwrap_or_default(),
        retry_name: retry.as_ref().map(|r| r.1.clone()).unwrap_or_default(),
        retry_value: retry.as_ref().map(|r| r.2.clone()).unwrap_or_default(),
        kind: job.kind,
    }
}

#[derive(Template)]
#[template(path = "jobs.html")]
struct JobsTpl {
    jobs: Vec<JobView>,
}

fn render_jobs(state: &AppState) -> String {
    render_html(JobsTpl {
        jobs: state.jobs.list().into_iter().map(job_view).collect(),
    })
}

async fn fragment_jobs(State(state): State<AppState>) -> Html<String> {
    Html(render_jobs(&state))
}

#[derive(Template)]
#[template(path = "installed_rows.html")]
struct InstalledRowsTpl {
    rows: Vec<InstalledRow>,
    has_error: bool,
    error: String,
}

struct InstalledRow {
    cp: String,
    version: String,
    slot: String,
    repo: String,
    /// Last merge from `emerge.log`; empty when unknown.
    date: String,
    in_world: bool,
    /// First installed version of the package: owns checkbox and actions.
    first: bool,
}

/// Slot/repo and merge dates for the extra columns, each read through the
/// cache. A failing tool leaves its columns empty: the table still shows.
fn installed_extras(
    slots: crate::cache::ReadResult,
    merges: crate::cache::ReadResult,
) -> (
    HashMap<String, crate::installed::SlotRepo>,
    HashMap<String, u64>,
) {
    let ok = |r: crate::cache::ReadResult| r.ok().filter(|o| o.exit == 0).map(|o| o.stdout);
    (
        ok(slots)
            .map(|t| crate::installed::parse_qlist(&t))
            .unwrap_or_default(),
        ok(merges)
            .map(|t| crate::installed::parse_qlop(&t))
            .unwrap_or_default(),
    )
}

async fn render_installed_rows(state: &AppState) -> String {
    if let Some(err) = eix_cache_error(state) {
        return render_html(InstalledRowsTpl {
            rows: Vec::new(),
            has_error: true,
            error: err,
        });
    }
    // Pinned argv mirrors `api::installed`: `sestante eix --json --installed`.
    let argv = vec![
        state.config.sestante_bin.clone(),
        "eix".to_owned(),
        "--json".to_owned(),
        "--installed".to_owned(),
    ];
    let sestante = |args: &[&str]| -> Vec<String> {
        std::iter::once(state.config.sestante_bin.clone())
            .chain(args.iter().map(|a| (*a).to_owned()))
            .collect()
    };
    let (qlist, qlop) = (
        sestante(crate::installed::QLIST_ARGS),
        sestante(crate::installed::QLOP_ARGS),
    );
    let cache = &state.cache;
    let (main, slots, merges) = tokio::join!(
        cache.lookup_ready("installed", &argv, api::READ_TIMEOUT_MS, PAGE_WAIT),
        cache.lookup_ready("installed-slots", &qlist, api::READ_TIMEOUT_MS, PAGE_WAIT),
        cache.lookup_ready("installed-merges", &qlop, api::READ_TIMEOUT_MS, PAGE_WAIT),
    );
    let (out, slots, merges) = match (main, slots, merges) {
        (Ok(out), Ok(slots), Ok(merges)) => (out, slots, merges),
        (Err(view), ..) | (_, Err(view), _) | (.., Err(view)) => {
            return pending_html(
                &view,
                "/fragments/installed-rows".to_owned(),
                PendingKind::Row(8),
            );
        }
    };
    let out = match out {
        Ok(out) => out,
        Err(e) => {
            return render_html(InstalledRowsTpl {
                rows: Vec::new(),
                has_error: true,
                error: format!("backend non disponibile: {e}"),
            });
        }
    };
    if out.exit != 0 {
        return render_html(InstalledRowsTpl {
            rows: Vec::new(),
            has_error: true,
            error: format!("eix fallito (exit {})", out.exit),
        });
    }
    let world = crate::catalog::world_set(state);
    let (slots, merges) = installed_extras(slots, merges);
    match eix::parse_search(&out.stdout) {
        Ok(items) => render_html(InstalledRowsTpl {
            // One row per installed version (several slots of one package
            // are distinct installs); only the first row of a package
            // carries the selection box and the action buttons, which act
            // on the package atom.
            rows: items
                .into_iter()
                .flat_map(|item| {
                    let cp = format!("{}/{}", item.category, item.package);
                    let in_world = world.contains(&cp);
                    let mut versions = item.installed;
                    if versions.is_empty() {
                        versions.push(String::new());
                    }
                    versions
                        .into_iter()
                        .enumerate()
                        .map(|(i, version)| {
                            let cpv = format!("{cp}-{version}");
                            let sr = slots.get(&cpv).cloned().unwrap_or_default();
                            InstalledRow {
                                first: i == 0,
                                in_world,
                                slot: sr.slot,
                                repo: sr.repo,
                                date: merges
                                    .get(&cpv)
                                    .map(|t| crate::pages_ops::fmt_ts(*t))
                                    .unwrap_or_default(),
                                cp: cp.clone(),
                                version,
                            }
                        })
                        .collect::<Vec<_>>()
                })
                .collect(),
            has_error: false,
            error: String::new(),
        }),
        Err(e) => render_html(InstalledRowsTpl {
            rows: Vec::new(),
            has_error: true,
            error: format!("output eix illeggibile: {e}"),
        }),
    }
}

async fn fragment_installed_rows(State(state): State<AppState>) -> Html<String> {
    Html(render_installed_rows(&state).await)
}

#[derive(Template)]
#[template(path = "depclean_preview.html")]
struct DepcleanPreviewTpl {
    /// Set when the preview could not be produced; nothing else is shown.
    error: String,
    removal: Vec<pretend::Removal>,
    preserved: Vec<String>,
    /// The validated atoms, space-separated, re-posted by the apply form.
    atoms: String,
}

/// The depclean pretend (`portuale emerge --depclean --pretend --json
/// [atom…]`, through the cache) with the confirmation form that starts
/// the real job. `atoms` is validated before anything runs.
async fn render_depclean_preview(state: &AppState, raw_atoms: &str) -> String {
    let fail = |error: String| DepcleanPreviewTpl {
        error,
        removal: Vec::new(),
        preserved: Vec::new(),
        atoms: String::new(),
    };
    let atoms = match api::parse_depclean_atoms(raw_atoms) {
        Ok(atoms) => atoms,
        Err(e) => return render_html(fail(e)),
    };
    match api::depclean_preview_ready(state, &atoms, PAGE_WAIT).await {
        Err(view) => {
            let url = format!(
                "/fragments/depclean-preview?atoms={}",
                url_encode(&atoms.join(" "))
            );
            pending_html(&view, url, PendingKind::Block)
        }
        Ok(Ok((removal, preserved))) => render_html(DepcleanPreviewTpl {
            error: String::new(),
            removal,
            preserved,
            atoms: atoms.join(" "),
        }),
        Ok(Err(api::DepcleanError::Spawn(e))) => {
            render_html(fail(format!("backend non disponibile: {e}")))
        }
        Ok(Err(api::DepcleanError::Failed { exit, .. })) => {
            render_html(fail(format!("depclean --pretend fallito (exit {exit})")))
        }
        Ok(Err(api::DepcleanError::Parse(e))) => {
            render_html(fail(format!("output depclean illeggibile: {e}")))
        }
    }
}

async fn fragment_depclean_preview(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let atoms = params.get("atoms").map(String::as_str).unwrap_or("");
    Html(render_depclean_preview(&state, atoms).await)
}

#[derive(Template)]
#[template(path = "updates_rows.html")]
struct UpdatesRowsTpl {
    entries: Vec<UpdateRow>,
    has_error: bool,
    error: String,
}

struct UpdateRow {
    outcome: String,
    category: String,
    package: String,
    version: String,
    from: String,
}

fn update_row(e: pretend::Entry) -> UpdateRow {
    UpdateRow {
        outcome: e.outcome,
        category: e.category,
        package: e.package,
        version: e.version,
        from: e.from_version.unwrap_or_else(|| "—".to_owned()),
    }
}

async fn render_updates_rows(state: &AppState) -> String {
    // Pinned argv mirrors `api::updates`:
    // `portuale emerge -puDN @world --json`.
    let argv = vec![
        state.config.portuale_bin.clone(),
        "emerge".to_owned(),
        "-puDN".to_owned(),
        "@world".to_owned(),
        "--json".to_owned(),
    ];
    // Like the other pages: wait a little, then "calcolo in corso" and
    // poll; `/api/v1/updates` keeps `lookup_fresh`.
    let out = match state
        .cache
        .lookup_ready(
            crate::pages_ops::PLAN_NS,
            &argv,
            api::READ_TIMEOUT_MS,
            PAGE_WAIT,
        )
        .await
    {
        Err(view) => {
            return pending_html(
                &view,
                "/fragments/updates-rows".to_owned(),
                PendingKind::Row(4),
            );
        }
        Ok(Ok(out)) => out,
        Ok(Err(e)) => {
            return render_html(UpdatesRowsTpl {
                entries: Vec::new(),
                has_error: true,
                error: format!("backend non disponibile: {e}"),
            });
        }
    };
    if out.exit != 0 && pretend::parse_entries(&out.stdout).is_err() {
        return render_html(UpdatesRowsTpl {
            entries: Vec::new(),
            has_error: true,
            error: format!("pretend fallito (exit {})", out.exit),
        });
    }
    match pretend::parse_entries(&out.stdout) {
        Ok(entries) => render_html(UpdatesRowsTpl {
            entries: entries.into_iter().map(update_row).collect(),
            has_error: false,
            error: String::new(),
        }),
        Err(e) => render_html(UpdatesRowsTpl {
            entries: Vec::new(),
            has_error: true,
            error: format!("output pretend illeggibile: {e}"),
        }),
    }
}

async fn fragment_updates_rows(State(state): State<AppState>) -> Html<String> {
    Html(render_updates_rows(&state).await)
}

// Pages.

#[derive(Template)]
#[template(path = "discover.html")]
struct DiscoverPage {
    title: &'static str,
    active: &'static str,
    q: String,
    rows: String,
    refresh: String,
}

async fn discover(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let q = params.get("q").cloned().unwrap_or_default();
    let installed_only = params
        .get("installed_only")
        .is_some_and(|v| v == "true" || v == "1");
    // Server-rendered so the `?q=` form works without JS; htmx refreshes
    // the same rows through `/fragments/search-rows`.
    let rows = render_search_rows(&state, &q, installed_only, 50).await;
    let refresh = refresh_content("/discover", &params, is_pending(&rows));
    Html(render_html(DiscoverPage {
        title: "Discover",
        active: "discover",
        q,
        rows,
        refresh,
    }))
}

#[derive(Template)]
#[template(path = "installed.html")]
struct InstalledPage {
    title: &'static str,
    active: &'static str,
    rows: String,
    /// Atoms typed in the depclean box, and its preview when requested.
    depclean_atoms: String,
    depclean: String,
    refresh: String,
}

async fn installed(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let depclean_atoms = params.get("atoms").cloned().unwrap_or_default();
    // Server-rendered with `?depclean=1` so the preview works without JS;
    // htmx loads the same markup through `/fragments/depclean-preview`.
    let depclean = if params.contains_key("depclean") {
        render_depclean_preview(&state, &depclean_atoms).await
    } else {
        String::new()
    };
    let rows = render_installed_rows(&state).await;
    let refresh = refresh_content(
        "/installed",
        &params,
        is_pending(&rows) || is_pending(&depclean),
    );
    Html(render_html(InstalledPage {
        title: "Installate",
        active: "installed",
        rows,
        depclean_atoms,
        depclean,
        refresh,
    }))
}

// `/updates`, `/queue` and `/config` live in `pages_ops.rs`.

// Queue dock (bottom bar of every page): polled summary of the job list.

#[derive(Template)]
#[template(path = "queue_dock.html")]
struct QueueDockTpl {
    running: bool,
    cancelling: bool,
    cancel_since: String,
    argv: String,
    queued: usize,
}

async fn fragment_queue_dock(State(state): State<AppState>) -> Html<String> {
    let jobs: Vec<JobView> = state.jobs.list().into_iter().map(job_view).collect();
    let running = jobs.iter().find(|j| j.status == "running");
    let queued = jobs.iter().filter(|j| j.status == "queued").count();
    Html(render_html(QueueDockTpl {
        running: running.is_some(),
        cancelling: running.is_some_and(|j| j.cancelling),
        cancel_since: running
            .map(|j| j.cancel_since.trim_matches(&[' ', '(', ')'][..]).to_owned())
            .unwrap_or_default(),
        argv: running
            .map(|j| {
                // Program name without its directory, as on the queue page.
                let (prog, rest) = j.argv.split_once(' ').unwrap_or((j.argv.as_str(), ""));
                let prog = prog.rsplit('/').next().unwrap_or(prog);
                format!("{prog} {rest}").trim_end().to_owned()
            })
            .unwrap_or_default(),
        queued,
    }))
}

#[derive(Template)]
#[template(path = "tools.html")]
struct ToolsPage {
    title: &'static str,
    active: &'static str,
}

async fn tools() -> Html<String> {
    Html(render_html(ToolsPage {
        title: "Strumenti",
        active: "tools",
    }))
}

#[derive(Template)]
#[template(path = "terminal.html")]
struct TerminalPage {
    title: &'static str,
    active: &'static str,
}

/// The portuale-agent does not exist yet: the page renders its
/// "agent non disponibile" state with the root shell disabled.
async fn terminal() -> Html<String> {
    Html(render_html(TerminalPage {
        title: "Terminale",
        active: "shell",
    }))
}

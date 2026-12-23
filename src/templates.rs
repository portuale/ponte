//! HTMX frontend: server-rendered pages (askama) plus HTML fragments.
//!
//! Pages (`/`, `/discover`, `/installed`, `/updates`, `/queue`, `/config`,
//! `/tools`, `/shell`)
//! render the shell with the sidebar; tables refresh through the fragment
//! endpoints (`/fragments/search-rows|package-detail|jobs|installed-rows`). Every state-changing control is a plain `POST` form, so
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
    response::{Html, IntoResponse, Response},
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
            "/fragments/client-installed",
            get(fragment_client_installed),
        )
        .route(
            "/fragments/depclean-preview",
            get(fragment_depclean_preview),
        )
        .route("/static/style.css", get(style))
        .route("/static/htmx.min.js", get(htmx_js))
        .route("/static/htmx-ext-sse.js", get(sse_js))
        .route(
            "/static/ponte.js",
            get(|| async { asset(JS_TYPE, PONTE_JS) }),
        )
        .route(
            "/static/cytoscape.min.js",
            get(|| async { asset(JS_TYPE, CYTOSCAPE_JS) }),
        )
        .route(
            "/static/depgraph.js",
            get(|| async { asset(JS_TYPE, DEPGRAPH_JS) }),
        )
        .route("/static/i18n.js", get(|| async { asset(JS_TYPE, I18N_JS) }))
        .route(
            "/static/i18n.json",
            get(|| async {
                (
                    [(header::CACHE_CONTROL, "no-cache")],
                    axum::Json(crate::i18n::script_catalogue(crate::i18n::current())),
                )
            }),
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
const I18N_JS: &str = include_str!("../static/i18n.js");
const CYTOSCAPE_JS: &str = include_str!("../static/cytoscape.min.js");
const DEPGRAPH_JS: &str = include_str!("../static/depgraph.js");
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
        Some(crate::i18n::t("eix cache mancante: run eix-update"))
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
        Ok(Err(e)) => return search_error(crate::i18n::tf("backend non disponibile: {0}", &[&e])),
        Err(view) => {
            let url = format!(
                "/fragments/search-rows?q={}&installed_only={installed_only}&limit={limit}",
                url_encode(q)
            );
            return pending_html(&view, url, PendingKind::Row(4));
        }
    };
    if out.exit != 0 {
        return search_error(crate::i18n::tf("eix fallito (exit {0})", &[&out.exit]));
    }
    let mut items = match eix::parse_search(&out.stdout) {
        Ok(items) => items,
        Err(e) => return search_error(crate::i18n::tf("output eix illeggibile: {0}", &[&e])),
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
    /// Client registrati per il blocco «Installa su…» (vuoto = nessun blocco,
    /// il frammento resta identico).
    install_on: Vec<crate::catalog::InstallOnClient>,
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
        install_on: crate::catalog::install_on_clients(state),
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
            tpl.error = crate::i18n::tf("backend non disponibile: {0}", &[&e]);
            return render_html(tpl);
        }
        Err(view) => {
            let url = format!("/fragments/package-detail?cp={}", url_encode(cp));
            return pending_html(&view, url, PendingKind::Detail);
        }
    };
    if out.exit != 0 {
        tpl.has_error = true;
        tpl.error = crate::i18n::tf("eix fallito (exit {0})", &[&out.exit]);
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
                error: crate::i18n::tf("backend non disponibile: {0}", &[&e]),
            });
        }
    };
    if out.exit != 0 {
        return render_html(InstalledRowsTpl {
            rows: Vec::new(),
            has_error: true,
            error: crate::i18n::tf("eix fallito (exit {0})", &[&out.exit]),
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
            error: crate::i18n::tf("output eix illeggibile: {0}", &[&e]),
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
            render_html(fail(crate::i18n::tf("backend non disponibile: {0}", &[&e])))
        }
        Ok(Err(api::DepcleanError::Failed { exit, .. })) => render_html(fail(crate::i18n::tf(
            "depclean --pretend fallito (exit {0})",
            &[&exit],
        ))),
        Ok(Err(api::DepcleanError::Parse(e))) => render_html(fail(crate::i18n::tf(
            "output depclean illeggibile: {0}",
            &[&e],
        ))),
    }
}

async fn fragment_depclean_preview(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let atoms = params.get("atoms").map(String::as_str).unwrap_or("");
    Html(render_depclean_preview(&state, atoms).await)
}

// Pages.

#[derive(Template)]
#[template(path = "discover.html")]
struct DiscoverPage {
    title: String,
    active: &'static str,
    q: String,
    rows: String,
    refresh: String,
    has_agent: bool,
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
        title: crate::i18n::t("Discover"),
        active: "discover",
        q,
        rows,
        refresh,
        has_agent: crate::maintenance::has_agent(&state),
    }))
}

#[derive(Template)]
#[template(path = "installed.html")]
struct InstalledPage {
    title: String,
    active: &'static str,
    rows: String,
    /// Atoms typed in the depclean box, and its preview when requested.
    depclean_atoms: String,
    depclean: String,
    refresh: String,
    /// Nomi dei client registrati per il selettore «Host» (vuoto = nessuno).
    clients: Vec<String>,
}

async fn installed(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(name) = params
        .get("client")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        return render_client_installed(&state, &name, &params).await;
    }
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
    let mut clients: Vec<String> = state.clients.list().into_iter().map(|c| c.name).collect();
    clients.sort();
    Html(render_html(InstalledPage {
        title: crate::i18n::t("Installate"),
        active: "installed",
        rows,
        depclean_atoms,
        depclean,
        refresh,
        clients,
    }))
    .into_response()
}

// ---------------------------------------------------------------------
// Installati di un client remoto (`/installed?client=…`, P59)
// ---------------------------------------------------------------------

/// Secondi correnti (stesso orologio del resto delle pagine).
fn client_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Un job `client-installed` accodato o in corso per `name`.
fn client_listing_active(state: &AppState, name: &str) -> bool {
    state.jobs.list().iter().any(|j| {
        j.kind == "client-installed"
            && matches!(
                j.status,
                crate::jobs::Status::Queued | crate::jobs::Status::Running
            )
            && j.target_host.as_deref() == Some(name)
    })
}

/// Un job finito dopo `at` ha cambiato gli installati del client.
fn changed_since(state: &AppState, name: &str, at: u64) -> bool {
    state.jobs.list().iter().any(|j| {
        matches!(j.kind.as_str(), "install" | "update" | "client-removal")
            && j.status.is_terminal()
            && j.created_at > at
            && j.target_host.as_deref() == Some(name)
    })
}

/// Avvia il job di lettura se non ce n'è già uno; true se attivo dopo.
fn ensure_client_listing(state: &AppState, client: &crate::clients::Client) -> bool {
    if client_listing_active(state, &client.name) {
        return true;
    }
    let argv = crate::remote::list_installed_argv(&crate::api::remote_program(state), client);
    if client.agent == "default" {
        state
            .jobs
            .create_remote("client-installed", argv, Some(client.name.clone()), None);
    } else {
        state.jobs.create_remote_with_agent(
            "client-installed",
            argv,
            Some(client.name.clone()),
            None,
            Some(client.agent.clone()),
        );
    }
    client_listing_active(state, &client.name)
}

/// L'ultimo job `client-installed` fallito del client, se ce n'è uno.
fn latest_failed_listing(state: &AppState, name: &str) -> Option<crate::jobs::Job> {
    state
        .jobs
        .list()
        .into_iter()
        .filter(|j| {
            j.kind == "client-installed"
                && j.status == crate::jobs::Status::Failed
                && j.target_host.as_deref() == Some(name)
        })
        .max_by_key(|j| j.created_at)
}

/// Ultima riga non vuota del log (ANSI e `\r` ignorati).
fn last_log_line(state: &AppState, job: &crate::jobs::Job) -> String {
    let bytes = state
        .jobs
        .log_path(&job.id)
        .and_then(|p| std::fs::read(p).ok())
        .unwrap_or_default();
    let text = crate::ansi::strip_ansi(&String::from_utf8_lossy(&bytes)).replace('\r', "");
    text.lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// Righe `<tr>` della tabella del client, già escapate. `planned` è quello
/// che l'ultima anteprima installerebbe (P64).
fn client_rows_html(
    client: &str,
    packages: &[crate::client_installed::InstalledPkg],
    planned: &HashMap<String, Vec<String>>,
) -> String {
    if packages.is_empty() {
        return format!(
            "<tr><td colspan=\"5\">{}</td></tr>",
            crate::i18n::t("Nessun pacchetto installato trovato.")
        );
    }
    let mut out = String::new();
    for p in packages {
        let repo = p.repository.as_deref().unwrap_or("—");
        let date = p
            .build_time
            .map(crate::pages_ops::fmt_ts)
            .unwrap_or_else(|| "—".to_owned());
        // A link only for a name that can go back on a command line.
        let action = crate::client_preview::split_cpv(&p.cpv)
            .and_then(|(cp, _)| crate::validate::validate_atom(cp).ok())
            .map_or_else(String::new, |cp| {
                let next = planned.get(&cp).map_or_else(String::new, |v| {
                    format!(
                        "<span class=\"mono\">→ {}</span> ",
                        crate::ansi::escape_html(&v.join(", "))
                    )
                });
                format!(
                    "{next}<a href=\"/updates?dest={}&amp;packages={}&amp;oneshot=on\" aria-label=\"{}\">{}</a> <a href=\"/clients/{}/remove?atoms={}\" aria-label=\"{}\">{}</a>",
                    url_encode(client),
                    url_encode(&cp),
                    crate::ansi::escape_html(&crate::i18n::tf("Aggiorna {0}…", &[&cp])),
                    crate::i18n::t("Aggiorna…"),
                    url_encode(client),
                    url_encode(&cp),
                    crate::ansi::escape_html(&crate::i18n::tf("Rimuovi {0}…", &[&cp])),
                    crate::i18n::t("Rimuovi…"),
                )
            });
        out.push_str(&format!(
            "<tr><td class=\"mono\">{}</td><td class=\"mono small\">{}</td><td class=\"small\">{}</td><td class=\"small\">{}</td><td class=\"small\">{action}</td></tr>",
            crate::ansi::escape_html(&p.cpv),
            crate::ansi::escape_html(&p.slot),
            crate::ansi::escape_html(repo),
            crate::ansi::escape_html(&date),
        ));
    }
    out
}

#[derive(Template)]
#[template(path = "client_installed.html")]
struct ClientInstalledPage {
    title: String,
    active: &'static str,
    name: String,
    clients: Vec<String>,
    q: String,
    /// `dati di …`, o vuoto senza snapshot.
    age: String,
    updating: bool,
    has_diag: bool,
    diag_message: String,
    diag_remedy: String,
    has_unknown: bool,
    unknown_line: String,
    rows: String,
    frag_url: String,
}

/// Corpo comune di pagina e frammento: assorbe i job finiti, legge lo
/// snapshot, filtra per `q` e avvia la rilettura quando serve.
struct ClientView {
    rows: String,
    age: String,
    updating: bool,
    has_diag: bool,
    diag_message: String,
    diag_remedy: String,
    has_unknown: bool,
    unknown_line: String,
    frag_url: String,
}

fn client_view(state: &AppState, name: &str, q: &str, start_jobs: bool) -> ClientView {
    crate::client_installed::absorb_finished(
        &state.jobs,
        &state.config.client_installed_dir(),
        &state.clients,
    );
    let Some(client) = state.clients.get(name) else {
        return ClientView {
            rows: String::new(),
            age: String::new(),
            updating: false,
            has_diag: false,
            diag_message: String::new(),
            diag_remedy: String::new(),
            has_unknown: false,
            unknown_line: String::new(),
            frag_url: String::new(),
        };
    };
    let dir = state.config.client_installed_dir();
    let snapshot = crate::client_installed::read_snapshot(&dir, name);
    let now = client_now_secs();
    let ttl = crate::client_installed::ttl_secs(
        std::env::var("PONTE_CLIENT_INSTALLED_TTL").ok().as_deref(),
    );
    let stale = match &snapshot {
        None => true,
        Some(s) => {
            crate::client_installed::is_stale(s.at, now, ttl) || changed_since(state, name, s.at)
        }
    };
    let updating = if stale && start_jobs {
        let started = ensure_client_listing(state, &client);
        // Un job appena fallito non è più attivo: la pagina mostra la
        // diagnosi sotto, non il messaggio di attesa.
        if started {
            true
        } else {
            client_listing_active(state, name)
        }
    } else {
        // Il frammento poll non avvia mai job: si limita a leggere, così
        // un fallimento terminale non genera un nuovo job a ogni giro. A
        // cache fresca l'attesa resta se un refresh manuale è in corso.
        client_listing_active(state, name)
    };
    let query = q.to_lowercase();
    let packages: Vec<crate::client_installed::InstalledPkg> = snapshot
        .as_ref()
        .map(|s| {
            s.packages
                .iter()
                .filter(|p| query.is_empty() || p.cpv.to_lowercase().contains(&query))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    // Lo snapshot mancante non ha righe: il messaggio di attesa sta nella
    // pagina solo mentre un job è attivo, altrimenti la tabella resta vuota.
    let rows = if snapshot.is_none() {
        if updating {
            format!(
                "<tr><td colspan=\"5\">{}</td></tr>",
                crate::i18n::t("aggiornamento in corso…")
            )
        } else {
            client_rows_html(name, &[], &HashMap::new())
        }
    } else {
        let planned = crate::client_preview::latest_planned(&state.jobs, name);
        client_rows_html(name, &packages, &planned)
    };
    let age = match &snapshot {
        None => String::new(),
        Some(s) => crate::i18n::tf(
            "dati di {0}",
            &[&crate::cache::format_age(now.saturating_sub(s.at))],
        ),
    };
    let (has_diag, diag_message, diag_remedy, has_unknown, unknown_line) =
        match latest_failed_listing(state, name) {
            None => (false, String::new(), String::new(), false, String::new()),
            Some(job) => {
                // Il fallimento si mostra quando riguarda i dati visti: se lo
                // snapshot manca o è più vecchio del job fallito (tipico dopo
                // «Aggiorna elenco» a cache fresca). Un fallimento più vecchio
                // dello snapshot non riguarda questi dati e resta nascosto.
                let show = match &snapshot {
                    None => true,
                    Some(s) => s.at <= job.created_at,
                };
                if !show {
                    (false, String::new(), String::new(), false, String::new())
                } else {
                    let log = state
                        .jobs
                        .log_path(&job.id)
                        .and_then(|p| std::fs::read(p).ok())
                        .map(|b| String::from_utf8_lossy(&b).into_owned())
                        .unwrap_or_default();
                    match crate::remote_diag::diagnose_run(job.remote.as_ref(), &log, job.exit_code)
                    {
                        Some(d) => (true, d.message, d.remedy, false, String::new()),
                        None => (
                            false,
                            String::new(),
                            String::new(),
                            true,
                            last_log_line(state, &job),
                        ),
                    }
                }
            }
        };
    let mut frag = format!("/fragments/client-installed?client={}", url_encode(name));
    if !q.is_empty() {
        frag.push_str(&format!("&q={}", url_encode(q)));
    }
    ClientView {
        rows,
        age,
        updating,
        has_diag,
        diag_message,
        diag_remedy,
        has_unknown: has_unknown && !unknown_line.is_empty(),
        unknown_line,
        frag_url: frag,
    }
}

async fn render_client_installed(
    state: &AppState,
    name: &str,
    params: &HashMap<String, String>,
) -> Response {
    if state.clients.get(name).is_none() {
        return (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p>{}</p>",
                crate::ansi::escape_html(&crate::i18n::t("Client non trovato."))
            )),
        )
            .into_response();
    }
    let q = params
        .get("q")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let view = client_view(state, name, &q, true);
    let mut clients: Vec<String> = state.clients.list().into_iter().map(|c| c.name).collect();
    clients.sort();
    Html(render_html(ClientInstalledPage {
        title: crate::i18n::tf("Installati di {0}", &[&name]),
        active: "installed",
        name: name.to_owned(),
        clients,
        q,
        age: view.age,
        updating: view.updating,
        has_diag: view.has_diag,
        diag_message: view.diag_message,
        diag_remedy: view.diag_remedy,
        has_unknown: view.has_unknown,
        unknown_line: view.unknown_line,
        rows: view.rows,
        frag_url: view.frag_url,
    }))
    .into_response()
}

/// Contenuto vivo di `/installed?client=…` e del suo frammento: stato
/// (età, attesa, diagnosi) più la tabella. Il frammento lo riusa così il
/// poll ogni 3 s aggiorna anche età e diagnosi, non solo le righe.
fn client_live_inner(view: &ClientView) -> String {
    let mut out = String::new();
    if !view.age.is_empty() {
        out.push_str(&format!(
            "<p class=\"muted\">{}</p>",
            crate::ansi::escape_html(&view.age)
        ));
    }
    if view.updating {
        out.push_str(&format!(
            "<p>{}</p>",
            crate::i18n::t("aggiornamento in corso…")
        ));
    }
    if view.has_diag {
        out.push_str(&format!(
            "<div class=\"error\" role=\"alert\"><p>{}</p><p>{}</p></div>",
            crate::ansi::escape_html(&view.diag_message),
            crate::ansi::escape_html(&view.diag_remedy),
        ));
    }
    if view.has_unknown {
        out.push_str(&format!(
            "<div class=\"error\" role=\"alert\"><p>{}</p></div>",
            crate::ansi::escape_html(&view.unknown_line),
        ));
    }
    out.push_str(&format!(
        "<section class=\"card flush\" aria-label=\"{}\"><table class=\"pkg flat\"><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>{}</tbody></table></section>",
        crate::ansi::escape_html(&crate::i18n::t("Pacchetti installati")),
        crate::ansi::escape_html(&crate::i18n::t("Pacchetto")),
        crate::ansi::escape_html(&crate::i18n::t("Slot")),
        crate::ansi::escape_html(&crate::i18n::t("Repository")),
        crate::ansi::escape_html(&crate::i18n::t("Installato (UTC)")),
        crate::ansi::escape_html(&crate::i18n::t("Aggiornamento")),
        view.rows,
    ));
    out
}

/// `GET /fragments/client-installed?client=<nome>[&q=…]`: stato e righe,
/// per l'aggiornamento della pagina ogni 3 s. Client ignoto = 404.
async fn fragment_client_installed(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let name = params
        .get("client")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    if name.is_empty() || state.clients.get(&name).is_none() {
        return (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p>{}</p>",
                crate::ansi::escape_html(&crate::i18n::t("Client non trovato."))
            )),
        )
            .into_response();
    }
    let q = params
        .get("q")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let view = client_view(&state, &name, &q, false);
    Html(client_live_inner(&view)).into_response()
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
    agent: String,
    /// Remote client the running job targets, or empty for local jobs.
    dest: String,
    queued: usize,
    progress: crate::pages_ops::ProgressView,
}

async fn fragment_queue_dock(State(state): State<AppState>) -> Html<String> {
    let jobs: Vec<JobView> = state.jobs.list().into_iter().map(job_view).collect();
    let running = jobs.iter().find(|j| j.status == "running");
    let queued = jobs.iter().filter(|j| j.status == "queued").count();
    let names = state.agent_names();
    let multi = names.len() > 1;
    let show_default = multi && names.iter().any(|n| n == "default");
    let progress = running
        .and_then(|j| state.jobs.get(&j.id))
        .map(|j| crate::pages_ops::progress_view(&j))
        .unwrap_or_default();
    let agent = if multi {
        // As in `job_item`: a job without an agent shows `default` only
        // when several agents are configured and `default` is among them
        // (`tool` jobs always run here, so they never show it). Display
        // only: the scheduler lane does not change.
        running
            .and_then(|j| state.jobs.get(&j.id))
            .map(|j| {
                j.agent.clone().unwrap_or_else(|| {
                    if show_default && j.kind != "tool" {
                        "default".to_owned()
                    } else {
                        String::new()
                    }
                })
            })
            .unwrap_or_default()
    } else {
        String::new()
    };
    Html(render_html(QueueDockTpl {
        progress,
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
        agent,
        dest: running
            .and_then(|j| state.jobs.get(&j.id))
            .and_then(|j| j.target_host.clone())
            .unwrap_or_default(),
        queued,
    }))
}

#[derive(Template)]
#[template(path = "tools.html")]
struct ToolsPage {
    title: String,
    active: &'static str,
    has_agent: bool,
}

async fn tools(State(state): State<AppState>) -> Html<String> {
    Html(render_html(ToolsPage {
        title: crate::i18n::t("Strumenti"),
        active: "tools",
        has_agent: crate::maintenance::has_agent(&state),
    }))
}

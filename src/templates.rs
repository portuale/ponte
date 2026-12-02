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

use crate::{AppState, api, cli, eix, pretend, validate};

// Portage: no CLI here renders HTML; the argv pins below mirror `api.rs`
// (`sestante eix --json`, `portuale emerge -puDN @world --json`).

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(discover))
        .route("/discover", get(discover))
        .route("/installed", get(installed))
        .route("/updates", get(updates))
        .route("/queue", get(queue))
        .route("/config", get(config))
        .route("/tools", get(tools))
        .route("/shell", get(terminal))
        .route("/fragments/queue-dock", get(fragment_queue_dock))
        .route("/fragments/search-rows", get(fragment_search_rows))
        .route("/fragments/package-detail", get(fragment_package_detail))
        .route("/fragments/jobs", get(fragment_jobs))
        .route("/fragments/installed-rows", get(fragment_installed_rows))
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
fn render_html(t: impl Template) -> String {
    t.render().unwrap_or_default()
}

/// 409-style hint shared by every eix-backed fragment/page (spec §2: the
/// UI shows the hint to run `eix-update` when the cache is absent).
fn eix_cache_error(state: &AppState) -> Option<String> {
    if std::fs::metadata(state.config.eix_cache()).is_ok() {
        None
    } else {
        Some("eix cache mancante: run eix-update".to_owned())
    }
}

// Fragments.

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
}

fn search_row(item: eix::SearchItem) -> SearchRow {
    SearchRow {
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
    let out = match cli::run_read(&argv, api::READ_TIMEOUT_MS).await {
        Ok(out) => out,
        Err(e) => return search_error(format!("backend non disponibile: {e}")),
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
    has_error: bool,
    error: String,
}

/// Detail panel: always renders the Installa/Rimuovi plain `POST` forms
/// (no-JS degradation) with an error note on top when the backend fails.
async fn render_package_detail(state: &AppState, cp: &str) -> String {
    let tpl = |has_error: bool,
               error: String,
               description: String,
               versions: String,
               installed: String| {
        render_html(PackageDetailTpl {
            cp: cp.to_owned(),
            description,
            versions,
            installed,
            has_error,
            error,
        })
    };
    if let Err(e) = validate::validate_atom(cp) {
        return tpl(
            true,
            e,
            String::new(),
            String::new(),
            "sconosciuta".to_owned(),
        );
    }
    if let Some(err) = eix_cache_error(state) {
        return tpl(
            true,
            err,
            String::new(),
            String::new(),
            "sconosciuta".to_owned(),
        );
    }
    // Pinned argv mirrors `api::detail`: `sestante eix --json --exact <cp>`.
    let argv = vec![
        state.config.sestante_bin.clone(),
        "eix".to_owned(),
        "--json".to_owned(),
        "--exact".to_owned(),
        cp.to_owned(),
    ];
    let out = match cli::run_read(&argv, api::READ_TIMEOUT_MS).await {
        Ok(out) => out,
        Err(e) => {
            return tpl(
                true,
                format!("backend non disponibile: {e}"),
                String::new(),
                String::new(),
                "sconosciuta".to_owned(),
            );
        }
    };
    if out.exit != 0 {
        return tpl(
            true,
            format!("eix fallito (exit {})", out.exit),
            String::new(),
            String::new(),
            "sconosciuta".to_owned(),
        );
    }
    match eix::parse_detail(&out.stdout, cp) {
        Ok(d) => tpl(
            false,
            String::new(),
            d.description.unwrap_or_default(),
            d.available_versions.join(", "),
            d.installed_version
                .unwrap_or_else(|| "sconosciuta".to_owned()),
        ),
        Err(e) => tpl(
            true,
            e,
            String::new(),
            String::new(),
            "sconosciuta".to_owned(),
        ),
    }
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
    let out = match cli::run_read(&argv, api::READ_TIMEOUT_MS).await {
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
    match eix::parse_search(&out.stdout) {
        Ok(items) => render_html(InstalledRowsTpl {
            rows: items
                .into_iter()
                .map(|item| InstalledRow {
                    cp: format!("{}/{}", item.category, item.package),
                    version: item.installed.first().cloned().unwrap_or_default(),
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
    let out = match cli::run_read(&argv, api::READ_TIMEOUT_MS).await {
        Ok(out) => out,
        Err(e) => {
            return render_html(UpdatesRowsTpl {
                entries: Vec::new(),
                has_error: true,
                error: format!("backend non disponibile: {e}"),
            });
        }
    };
    if out.exit != 0 {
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
    Html(render_html(DiscoverPage {
        title: "Discover",
        active: "discover",
        q,
        rows,
    }))
}

#[derive(Template)]
#[template(path = "installed.html")]
struct InstalledPage {
    title: &'static str,
    active: &'static str,
    rows: String,
}

async fn installed(State(state): State<AppState>) -> Html<String> {
    Html(render_html(InstalledPage {
        title: "Installate",
        active: "installed",
        rows: render_installed_rows(&state).await,
    }))
}

#[derive(Template)]
#[template(path = "updates.html")]
struct UpdatesPage {
    title: &'static str,
    active: &'static str,
    rows: String,
}

async fn updates(State(state): State<AppState>) -> Html<String> {
    Html(render_html(UpdatesPage {
        title: "Aggiornamenti",
        active: "updates",
        rows: render_updates_rows(&state).await,
    }))
}

#[derive(Template)]
#[template(path = "queue.html")]
struct QueuePage {
    title: &'static str,
    active: &'static str,
    jobs_html: String,
    has_job: bool,
    job_id: String,
}

async fn queue(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let job_id = params.get("job").cloned().unwrap_or_default();
    Html(render_html(QueuePage {
        title: "Coda",
        active: "queue",
        jobs_html: render_jobs(&state),
        has_job: !job_id.trim().is_empty(),
        job_id,
    }))
}

#[derive(Template)]
#[template(path = "config.html")]
struct ConfigPage {
    title: &'static str,
    active: &'static str,
    world: Vec<String>,
}

async fn config(State(state): State<AppState>) -> Html<String> {
    // Same blank/`#`-comment skipping as `api::world`; an unreadable file
    // renders an empty list (the forms still work: the API creates it).
    let world = std::fs::read_to_string(&state.config.world_file)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(ToString::to_string)
        .collect();
    Html(render_html(ConfigPage {
        title: "Config",
        active: "config",
        world,
    }))
}

// Queue dock (bottom bar of every page): polled summary of the job list.

#[derive(Template)]
#[template(path = "queue_dock.html")]
struct QueueDockTpl {
    running: bool,
    argv: String,
    queued: usize,
}

async fn fragment_queue_dock(State(state): State<AppState>) -> Html<String> {
    let jobs: Vec<JobView> = state.jobs.list().into_iter().map(job_view).collect();
    let running = jobs.iter().find(|j| j.status == "running");
    let queued = jobs.iter().filter(|j| j.status == "queued").count();
    Html(render_html(QueueDockTpl {
        running: running.is_some(),
        argv: running.map(|j| j.argv.clone()).unwrap_or_default(),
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

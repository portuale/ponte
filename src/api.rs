//! Read API: `GET /api/v1/*` handlers over the read-only CLIs.
//!
//! Argv pins (verified against the real CLIs, never invented):
//! - search: `sestante eix --json <q>` (`crates/sestante/src/applets/eix.rs`
//!   KNOWN usage; `--json` selects `Output::Json` in `common.rs`, one JSON
//!   object per line). `-S` (description match) exists but the default
//!   name match is what the UI sends.
//! - installed: `sestante eix --json --installed` (`-I` filters to packages
//!   with installed versions, `only_installed` in `eix.rs`). There is no
//!   `portuale vdb` list command (`vdb_cmd.rs`: convert/verify/status/sweep
//!   only) and `portuale portageq` implements just `has_version`/
//!   `best_version` (`portageq.rs` USAGE), so eix is the list source.
//! - detail: `sestante eix --json --exact <cp>` (`-e` selects `Kind::Exact`).
//! - updates: `portuale emerge -puDN @world --json` (`-puDN`: pretend,
//!   update, deep, newuse; `--json` dumps the resolved graph — see the pin
//!   in `pretend.rs`); parsed with `pretend::parse_entries`. `deep=false`
//!   drops the `-D` flag.
//! - world: plain read of the configured world file
//!   (`Config::world_file`, default `/var/lib/portage/world`).
//!
//! Every read carries the 30 s timeout via [`READ_TIMEOUT_MS`]. CLI
//! failures surface as `{ error: { code, message, cli_exit?, stderr_tail? } }`
//! with `stderr_tail` capped at the last 4 KiB.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use axum::{
    Json, Router,
    extract::{Form, FromRequest, Path, Query, State},
    http::StatusCode,
    response::sse::{KeepAlive, KeepAliveStream, Sse},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    AppState, cli, config::Config, eix, events::LogTail, jobs::JobManager, openapi_stub, pretend,
    validate,
};

/// Timeout for every read subprocess (spec §5: 30 s).
pub const READ_TIMEOUT_MS: u64 = 30_000;

/// Cap for `stderr_tail` in the error shape (spec §5: 4 KiB).
pub const STDERR_TAIL_BYTES: usize = 4096;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/api/v1/packages/search", get(search))
        .route("/api/v1/packages/{cat}/{pkg}", get(detail))
        .route("/api/v1/installed", get(installed))
        .route("/api/v1/updates", get(updates))
        .route("/api/v1/world", get(world))
        .route("/api/v1/news", get(news_handler))
        .route("/api/v1/openapi.json", get(openapi))
        .route("/api/v1/operations/install", post(op_install))
        .route("/api/v1/operations/remove", post(op_remove))
        .route("/api/v1/operations/update", post(op_update))
        .route("/api/v1/operations/depclean", post(op_depclean))
        .route("/api/v1/operations/sync", post(op_sync))
        .route("/api/v1/config/world", post(config_world))
        .route("/api/v1/config/use", get(config_use_get).post(config_use))
        .route(
            "/api/v1/config/keywords",
            get(config_keywords_get).post(config_keywords),
        )
        .route(
            "/api/v1/config/mask",
            get(config_mask_get).post(config_mask),
        )
        .route("/api/v1/config/unmask", get(config_unmask_get))
        .route("/api/v1/config/make-conf", get(config_make_conf_get))
        .route("/api/v1/clients", get(clients_list).post(clients_create))
        .route(
            "/api/v1/clients/{name}",
            get(client_get).put(client_put).delete(client_delete),
        )
        .route("/api/v1/jobs", get(jobs_list))
        .route("/api/v1/jobs/{id}", get(job_get))
        .route("/api/v1/jobs/{id}/cancel", post(job_cancel))
        .route("/api/v1/jobs/{id}/answer", post(job_answer))
        .route("/api/v1/jobs/{id}/log", get(job_log))
        .route("/api/v1/batches", post(batches_create))
        .route("/api/v1/batches/{id}", get(batch_get))
        .route("/api/v1/batches/{id}/cancel", post(batch_cancel))
        .route("/api/v1/events", get(events))
        .layer(axum::middleware::from_fn(italian_api))
        .with_state(state)
}

/// Middleware of the `/api/v1` routes: the JSON `message` fields are part of
/// the API contract, so they stay in Italian whatever the request language
/// (the page code translates the same messages with `crate::i18n::t`).
pub(crate) async fn italian_api(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    crate::i18n::with_lang(crate::i18n::Lang::IT, next.run(req)).await
}

fn error(code: &str, message: String, status: StatusCode) -> (StatusCode, Json<Value>) {
    (
        status,
        Json(json!({ "error": { "code": code, "message": message } })),
    )
}

/// Accepts both JSON and HTML-form bodies for the same shape. Plain
/// forms (no-JS degradation) and htmx `hx-post` send urlencoded; API
/// clients send JSON. New content-type support only: the JSON shapes and
/// validation are unchanged.
pub(crate) struct JsonOrForm<T>(pub T);

impl<S, T> FromRequest<S> for JsonOrForm<T>
where
    S: Send + Sync,
    T: serde::de::DeserializeOwned,
{
    type Rejection = (StatusCode, Json<Value>);

    async fn from_request(req: axum::extract::Request, state: &S) -> Result<Self, Self::Rejection> {
        let is_json = req
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("application/json"));
        if is_json {
            Json::<T>::from_request(req, state)
                .await
                .map(|Json(body)| Self(body))
                .map_err(|e| {
                    error(
                        "invalid_body",
                        e.to_string(),
                        StatusCode::UNPROCESSABLE_ENTITY,
                    )
                })
        } else {
            Form::<T>::from_request(req, state)
                .await
                .map(|Form(body)| Self(body))
                .map_err(|e| {
                    error(
                        "invalid_body",
                        e.to_string(),
                        StatusCode::UNPROCESSABLE_ENTITY,
                    )
                })
        }
    }
}

/// CLI failure shape: snake code plus exit status and the last 4 KiB of stderr.
fn cli_error(code: &str, exit: i32, stderr: &str) -> (StatusCode, Json<Value>) {
    let bytes = stderr.as_bytes();
    let cut = bytes.len().saturating_sub(STDERR_TAIL_BYTES);
    let tail = String::from_utf8_lossy(&bytes[cut..]).into_owned();
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": {
            "code": code,
            "message": format!("portuale CLI failed with exit {exit}"),
            "cli_exit": exit,
            "stderr_tail": tail,
        } })),
    )
}

fn cli_spawn_error(e: cli::CliError) -> (StatusCode, Json<Value>) {
    error(
        "cli_error",
        e.to_string(),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
}

/// 409 when the eix cache is absent/unreadable (spec §2: UI shows
/// `eix_cache_mtime` and hints `run eix-update`).
fn require_eix_cache(config: &Config) -> Result<(), (StatusCode, Json<Value>)> {
    if std::fs::metadata(config.eix_cache()).is_ok() {
        return Ok(());
    }
    Err(error(
        "eix_cache_missing",
        "eix cache is missing; run eix-update".to_owned(),
        StatusCode::CONFLICT,
    ))
}

/// `GET /api/v1/packages/search?q=&installed_only=false&limit=50`.
async fn search(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let q = params.get("q").map(String::as_str).unwrap_or("");
    if q.trim().is_empty() {
        return error(
            "missing_query",
            "query param ?q= is required".to_owned(),
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }
    if let Err(e) = require_eix_cache(&state.config) {
        return e;
    }
    let installed_only = params
        .get("installed_only")
        .is_some_and(|v| v == "true" || v == "1");
    let limit = eix::clamp_limit(params.get("limit").map(String::as_str));
    let argv = vec![
        state.config.sestante_bin.clone(),
        "eix".to_owned(),
        "--json".to_owned(),
        q.to_owned(),
    ];
    let out = match state
        .cache
        .lookup_fresh("search", &argv, READ_TIMEOUT_MS)
        .await
    {
        Ok(out) => out,
        Err(e) => return cli_spawn_error(e),
    };
    if out.exit != 0 {
        return cli_error("eix_failed", out.exit, &out.stderr);
    }
    let mut items = match eix::parse_search(&out.stdout) {
        Ok(items) => items,
        Err(e) => {
            return error(
                "eix_parse_error",
                format!("cannot parse sestante eix --json output: {e}"),
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    };
    if installed_only {
        items.retain(|item| !item.installed.is_empty());
    }
    items.truncate(limit);
    crate::catalog::Annotator::load(&state)
        .await
        .items(&mut items);
    (
        StatusCode::OK,
        Json(json!({ "items": items, "count": items.len() })),
    )
}

/// `GET /api/v1/packages/{cat}/{pkg}`.
async fn detail(
    State(state): State<AppState>,
    Path((cat, pkg)): Path<(String, String)>,
) -> (StatusCode, Json<Value>) {
    let cp = format!("{cat}/{pkg}");
    if let Err(e) = validate::validate_atom(&cp) {
        return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY);
    }
    if let Err(e) = require_eix_cache(&state.config) {
        return e;
    }
    let argv = crate::eix::exact_argv(&state.config.sestante_bin, &cp);
    let out = match state
        .cache
        .lookup_fresh(crate::catalog::EXACT_NS, &argv, READ_TIMEOUT_MS)
        .await
    {
        Ok(out) => out,
        Err(e) => return cli_spawn_error(e),
    };
    if out.exit != 0 {
        return cli_error("eix_failed", out.exit, &out.stderr);
    }
    match eix::parse_detail(&out.stdout, &cp) {
        Ok(mut d) => {
            crate::catalog::Annotator::load(&state).await.detail(&mut d);
            (
                StatusCode::OK,
                Json(serde_json::to_value(d).unwrap_or(Value::Null)),
            )
        }
        // Empty output means no `--exact` hit; a non-empty unparseable
        // line is corrupt eix output, not a missing package.
        Err(_) if out.stdout.trim().is_empty() => error(
            "package_not_found",
            format!("package not found: {cp}"),
            StatusCode::NOT_FOUND,
        ),
        Err(e) => error(
            "eix_parse_error",
            format!("cannot parse sestante eix --json output: {e}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `GET /api/v1/installed`: `{cp, version, slot, repo, use}` per package.
/// Only `cp`/`version` are filled: eix `--json` carries no slot/repo on
/// the installed entries and no USE data (that would need the installed
/// database behind `portageq`, which offers no list command). The nulls
/// stay null rather than guessed so the UI can show "unknown".
async fn installed(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    if let Err(e) = require_eix_cache(&state.config) {
        return e;
    }
    let argv = vec![
        state.config.sestante_bin.clone(),
        "eix".to_owned(),
        "--json".to_owned(),
        "--installed".to_owned(),
    ];
    let out = match state
        .cache
        .lookup_fresh("installed", &argv, READ_TIMEOUT_MS)
        .await
    {
        Ok(out) => out,
        Err(e) => return cli_spawn_error(e),
    };
    if out.exit != 0 {
        return cli_error("eix_failed", out.exit, &out.stderr);
    }
    let items = match eix::parse_search(&out.stdout) {
        Ok(items) => items,
        Err(e) => {
            return error(
                "eix_parse_error",
                format!("cannot parse sestante eix --json output: {e}"),
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    };
    let list: Vec<Value> = items
        .into_iter()
        .map(|item| {
            json!({
                "cp": format!("{}/{}", item.category, item.package),
                "version": item.installed.first(),
                "slot": null,
                "repo": null,
                "use": [],
            })
        })
        .collect();
    (StatusCode::OK, Json(Value::Array(list)))
}

/// `GET /api/v1/updates?deep=true&newuse=true&with_bdeps=&usepkg=&keep_going=&extra=`:
/// pretend-merge `@world` and serve the parsed entries. `deep=false` drops
/// `-D`. `extra` is the free "Argomenti extra" text: tokenized and
/// validated (422 `invalid_arg {index, token, reason}`) before any spawn.
/// `exclude` (space-separated atoms) becomes `--exclude <atom>` pairs.
async fn updates(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let mut opts = match crate::update_plan::UpdateOpts::from_lookup(|k| {
        params.get(k).map(|v| Value::String(v.clone()))
    }) {
        Ok(opts) => opts,
        Err(e) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(crate::update_plan::invalid_arg_json(&e)),
            );
        }
    };
    if let Err(e) = opts.apply_exclude(|k| params.get(k).map(|v| Value::String(v.clone()))) {
        return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY);
    }
    // Pinned argv: `portuale emerge -puDN @world --json` (`deep=false`
    // drops `-D`, the emerge deep flag); options and validated extra
    // tokens go between the flags and the target.
    let mut argv = vec![state.config.portuale_bin.clone(), "emerge".to_owned()];
    argv.extend(opts.argv_tail(true));
    argv.push("@world".to_owned());
    argv.push("--json".to_owned());
    let argv = state.for_agent_parity(argv);
    // Same key as the plan page: served from the read cache only when
    // fresh, otherwise recomputed and awaited (backlog P17).
    let out = match state
        .cache
        .lookup_fresh(crate::pages_ops::PLAN_NS, &argv, READ_TIMEOUT_MS)
        .await
    {
        Ok(out) => out,
        Err(e) => return cli_spawn_error(e),
    };
    // exit 1 with a parseable plan = resolver conflicts, still a usable report.
    if out.exit != 0 && pretend::parse_entries(&out.stdout).is_err() {
        return cli_error("pretend_failed", out.exit, &out.stderr);
    }
    match pretend::parse_entries(&out.stdout) {
        Ok(entries) => (
            StatusCode::OK,
            Json(json!({
                "entries": entries,
                "count": entries.len(),
                "cli_exit": out.exit,
                "slot_conflicts": pretend::slot_conflicts(&out.stdout),
            })),
        ),
        Err(e) => error(
            "pretend_parse_error",
            format!("cannot parse emerge --json output: {e}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `GET /api/v1/world`: atoms in the configured world file (blank lines
/// and `#` comments skipped).
async fn world(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    let path = &state.config.world_file;
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(e) => {
            return error(
                "world_unreadable",
                format!("cannot read {}: {e}", path.display()),
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    };
    let atoms: Vec<&str> = content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    (StatusCode::OK, Json(json!({ "atoms": atoms })))
}

/// `GET /api/v1/openapi.json`: the static stub document. No state needed.
async fn openapi() -> (StatusCode, Json<Value>) {
    match serde_json::from_str(openapi_stub::OPENAPI_JSON) {
        Ok(doc) => (StatusCode::OK, Json(doc)),
        Err(e) => error(
            "openapi_broken",
            format!("bundled openapi stub is invalid: {e}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

// Write API: every `POST` below returns `202 { job_id}` (async) except
// `depclean { apply:false }`, which runs pretend inline (spec §3.2).
//
// Argv pins (verified against the real CLI, never invented; `crates/portuale/src/mrg.rs`):
// - install: `portuale emerge [--usepkg] [--jobs N] [--load-average X] <atom>`
//   (`usepkg`/-k, `jobs`, `load_average` in OPTIONS). There is NO `--oneshot`
//   entry in portuale's OPTIONS, so the spec's `[--oneshot]` guess is dropped:
//   world recording is portuale's own default.
// - remove: `portuale emerge --unmerge <atom>` (`unmerge`/-C); with
//   `depclean:true` the action becomes `--depclean`.
// - update: `portuale emerge -uDN @world|@system|<atom>` (`update`/-u,
//   `deep`/-D, `newuse`/-N).
// - depclean: `portuale emerge --depclean [--pretend] [--json]`; the
//   pretend `--json` document is `{"removal":[...],"preserved":[...]}`,
//   one line amid advisory text (`removal/depclean.rs` flows the CLI
//   `json` flag into `run_depclean_pretend`, whose shared unmerge path
//   prints it via `print_removal_json` in `pretend/json.rs`).
// - sync: `portuale emerge --sync` ("sync the repos").
// Retry is client-side: re-`POST` the same body (a new job, same argv).

/// 202 envelope for every async write.
fn accepted(job_id: String) -> (StatusCode, Json<Value>) {
    (StatusCode::ACCEPTED, Json(json!({ "job_id": job_id })))
}

fn missing_job(id: &str) -> (StatusCode, Json<Value>) {
    error(
        "job_not_found",
        format!("unknown job: {id}"),
        StatusCode::NOT_FOUND,
    )
}

/// `?offset=` for the log and SSE endpoints: absent means 0, garbage is a
/// 422 (one helper so both endpoints agree).
fn parse_offset(params: &HashMap<String, String>) -> Result<u64, (StatusCode, Json<Value>)> {
    let raw = params.get("offset").map(String::as_str).unwrap_or("0");
    raw.parse::<u64>().map_err(|_| {
        error(
            "invalid_offset",
            "offset must be a non-negative integer".to_owned(),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
    })
}

#[derive(Deserialize)]
struct InstallBody {
    atom: String,
    usepkg: Option<bool>,
    usepkgonly: Option<bool>,
    jobs: Option<u32>,
    load_average: Option<f64>,
}

/// `POST /api/v1/operations/install { atom, usepkg?, usepkgonly?, jobs?,
/// load_average? }` → 202. Numeric flags are allowlisted (> 0, finite);
/// the atom goes through `validate_atom`; spawn is vectorized, no shell.
async fn op_install(
    State(state): State<AppState>,
    JsonOrForm(body): JsonOrForm<InstallBody>,
) -> (StatusCode, Json<Value>) {
    if let Err(e) = validate::validate_atom(&body.atom) {
        return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let mut argv = vec![state.config.portuale_bin.clone(), "emerge".to_owned()];
    if body.usepkg.unwrap_or(false) {
        argv.push("--usepkg".to_owned());
    }
    if body.usepkgonly.unwrap_or(false) {
        argv.push("--usepkgonly".to_owned());
    }
    if let Some(jobs) = body.jobs {
        if jobs == 0 || jobs > validate::MAX_JOBS {
            return error(
                "invalid_jobs",
                format!("jobs must be between 1 and {}", validate::MAX_JOBS),
                StatusCode::UNPROCESSABLE_ENTITY,
            );
        }
        argv.push("--jobs".to_owned());
        argv.push(jobs.to_string());
    }
    if let Some(load) = body.load_average {
        if !load.is_finite() || load <= 0.0 {
            return error(
                "invalid_load_average",
                "load_average must be a positive number".to_owned(),
                StatusCode::UNPROCESSABLE_ENTITY,
            );
        }
        argv.push("--load-average".to_owned());
        argv.push(load.to_string());
    }
    argv.push(body.atom.clone());
    accepted(state.jobs.create("install", argv))
}

#[derive(Deserialize)]
struct RemoveBody {
    atom: String,
    depclean: Option<bool>,
}

/// `POST /api/v1/operations/remove { atom, depclean? }` → 202.
async fn op_remove(
    State(state): State<AppState>,
    JsonOrForm(body): JsonOrForm<RemoveBody>,
) -> (StatusCode, Json<Value>) {
    if let Err(e) = validate::validate_atom(&body.atom) {
        return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let action = if body.depclean.unwrap_or(false) {
        "--depclean"
    } else {
        "--unmerge"
    };
    accepted(state.jobs.create(
        "remove",
        vec![
            state.config.portuale_bin.clone(),
            "emerge".to_owned(),
            action.to_owned(),
            body.atom.clone(),
        ],
    ))
}

#[derive(Deserialize)]
struct UpdateBody {
    target: String,
    /// `deep`, `newuse`, `with_bdeps`, `usepkg`, `keep_going`, `extra`,
    /// `exclude` (array or space-separated atoms, built into
    /// `--exclude <atom>` before the extra tokens) (see `update_plan::UpdateOpts`); bools or form strings.
    #[serde(flatten)]
    opts: HashMap<String, Value>,
}

/// `POST /api/v1/operations/update { target: "world"|"system"|"<atom>",
/// deep?, newuse?, with_bdeps?, usepkg?, keep_going?, extra?, exclude? }` → 202 with
/// `-uDN` (by default) over `@world`/`@system`/the atom. `extra` is
/// tokenized without a shell and validated per architecture §2.1:
/// rejection is 422 `{error: {code: invalid_arg, index, token, reason}}`;
/// a bad `exclude` atom is 422 `invalid_atom`.
async fn op_update(
    State(state): State<AppState>,
    JsonOrForm(body): JsonOrForm<UpdateBody>,
) -> (StatusCode, Json<Value>) {
    let target = match body.target.as_str() {
        "world" => "@world".to_owned(),
        "system" => "@system".to_owned(),
        atom => match validate::validate_atom(atom) {
            Ok(atom) => atom,
            Err(e) => return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY),
        },
    };
    let mut opts = match crate::update_plan::UpdateOpts::from_lookup(|k| body.opts.get(k).cloned())
    {
        Ok(opts) => opts,
        Err(e) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(crate::update_plan::invalid_arg_json(&e)),
            );
        }
    };
    if let Err(e) = opts.apply_exclude(|k| body.opts.get(k).cloned()) {
        return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let (argv, user_extra) = opts.job_argv(&state.config.portuale_bin, target);
    accepted(state.jobs.create_with_extra("update", argv, user_extra))
}

/// Most atoms one depclean request may name.
const DEPCLEAN_MAX_ATOMS: usize = 32;

/// Cache namespace of the depclean pretend (`--depclean --pretend --json`).
pub(crate) const DEPCLEAN_NS: &str = "depclean";

/// Split a whitespace-separated list of atoms and validate every one
/// (`validate_atom`): nothing else ever reaches the argv.
pub(crate) fn parse_depclean_atoms(text: &str) -> Result<Vec<String>, String> {
    let atoms: Vec<String> = text
        .split_whitespace()
        .map(validate::validate_atom)
        .collect::<Result<_, _>>()?;
    if atoms.len() > DEPCLEAN_MAX_ATOMS {
        return Err(format!("troppi atomi (massimo {DEPCLEAN_MAX_ATOMS})"));
    }
    Ok(atoms)
}

/// Why a depclean preview could not be produced.
pub(crate) enum DepcleanError {
    /// The command could not run (spawn failure, timeout).
    Spawn(cli::CliError),
    /// It ran and failed.
    Failed { exit: i32, stderr: String },
    /// Its output carried no removal document.
    Parse(String),
}

/// `portuale emerge --depclean --pretend --json [atom…]`, read through the
/// cache (`lookup_fresh`). Shared by the API and the Installati page.
pub(crate) async fn depclean_preview(
    state: &AppState,
    atoms: &[String],
) -> Result<(Vec<pretend::Removal>, Vec<String>), DepcleanError> {
    let argv = depclean_argv(state, atoms);
    let result = state
        .cache
        .lookup_fresh(DEPCLEAN_NS, &argv, READ_TIMEOUT_MS)
        .await;
    depclean_outcome(result)
}

/// Like [`depclean_preview`] for the page: waits at most `wait`, then hands
/// back the [`crate::cache::View`] of the running computation (backlog P23).
pub(crate) async fn depclean_preview_ready(
    state: &AppState,
    atoms: &[String],
    wait: std::time::Duration,
) -> Result<Result<(Vec<pretend::Removal>, Vec<String>), DepcleanError>, crate::cache::View> {
    let argv = depclean_argv(state, atoms);
    state
        .cache
        .lookup_ready(DEPCLEAN_NS, &argv, READ_TIMEOUT_MS, wait)
        .await
        .map(depclean_outcome)
}

fn depclean_argv(state: &AppState, atoms: &[String]) -> Vec<String> {
    let mut argv = vec![
        state.config.portuale_bin.clone(),
        "emerge".to_owned(),
        "--depclean".to_owned(),
        "--pretend".to_owned(),
        "--json".to_owned(),
    ];
    argv.extend(atoms.iter().cloned());
    state.for_agent_parity(argv)
}

fn depclean_outcome(
    result: crate::cache::ReadResult,
) -> Result<(Vec<pretend::Removal>, Vec<String>), DepcleanError> {
    let out = result.map_err(DepcleanError::Spawn)?;
    if out.exit != 0 {
        return Err(DepcleanError::Failed {
            exit: out.exit,
            stderr: out.stderr,
        });
    }
    match pretend::parse_removal(&out.stdout) {
        Ok(parsed) => Ok(parsed),
        // With nothing to remove portuale prints only the advisory text,
        // no JSON document.
        Err(_) if out.stdout.contains("No packages selected for removal") => {
            Ok((Vec::new(), Vec::new()))
        }
        Err(e) => Err(DepcleanError::Parse(e)),
    }
}

/// One atom or a list of them (JSON array, or a whitespace-separated
/// string as an HTML form sends it).
#[derive(Deserialize)]
#[serde(untagged)]
enum AtomList {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
struct DepcleanBody {
    apply: bool,
    #[serde(default)]
    atoms: Option<AtomList>,
}

/// `POST /api/v1/operations/depclean { apply, atoms? }`: `false` runs
/// pretend inline (200 with the parsed `{"removal","preserved","count"}`,
/// no job); `true` enqueues the real `--depclean [atom…]` as a job (202).
/// `atoms` limits the run to those packages; each goes through
/// `validate_atom` (422 `invalid_atom`).
async fn op_depclean(
    State(state): State<AppState>,
    JsonOrForm(body): JsonOrForm<DepcleanBody>,
) -> (StatusCode, Json<Value>) {
    let raw = match body.atoms {
        None => String::new(),
        Some(AtomList::One(s)) => s,
        Some(AtomList::Many(v)) => v.join(" "),
    };
    let atoms = match parse_depclean_atoms(&raw) {
        Ok(atoms) => atoms,
        Err(e) => return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY),
    };
    if !body.apply {
        return match depclean_preview(&state, &atoms).await {
            Ok((removal, preserved)) => (
                StatusCode::OK,
                Json(json!({ "removal": removal, "preserved": preserved, "count": removal.len() })),
            ),
            Err(DepcleanError::Spawn(e)) => cli_spawn_error(e),
            Err(DepcleanError::Failed { exit, stderr }) => {
                cli_error("depclean_failed", exit, &stderr)
            }
            Err(DepcleanError::Parse(e)) => error(
                "pretend_parse_error",
                format!("cannot parse emerge --json output: {e}"),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        };
    }
    let mut argv = vec![
        state.config.portuale_bin.clone(),
        "emerge".to_owned(),
        "--depclean".to_owned(),
    ];
    argv.extend(atoms);
    accepted(state.jobs.create("depclean", argv))
}

/// `POST /api/v1/operations/sync` → 202 (no body needed).
async fn op_sync(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    accepted(state.jobs.create(
        "sync",
        vec![
            state.config.portuale_bin.clone(),
            "emerge".to_owned(),
            "--sync".to_owned(),
        ],
    ))
}

/// Rewrite `path` atomically (tmp file plus rename) so a crashed daemon
/// never leaves a half-written config file. The tmp path appends a
/// suffix (never `with_extension`, which would collapse `package.use`,
/// `package.accept_keywords`, and `package.mask` onto one tmp file).
fn atomic_edit(path: &std::path::Path, apply: impl FnOnce(&str) -> String) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let current = std::fs::read_to_string(path).unwrap_or_default();
    let tmp = PathBuf::from(format!("{}.ponte-tmp", path.display()));
    std::fs::write(&tmp, apply(&current))
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[derive(Deserialize)]
pub(crate) struct WorldBody {
    pub(crate) add: Option<String>,
    pub(crate) remove: Option<String>,
}

/// `POST /api/v1/config/world { add?, remove? }`: atomic world-file edit
/// recorded as an immediately-`Done` job (still 202, still listed).
pub(crate) async fn config_world(
    State(state): State<AppState>,
    JsonOrForm(body): JsonOrForm<WorldBody>,
) -> (StatusCode, Json<Value>) {
    // Empty form inputs submit as `""`: treat them as absent so a
    // half-filled form still applies the filled half. Asymmetry is
    // deliberate: `WorldBody` fields are optional (either half may be
    // empty), while `ConfigValueBody` (`use`/`keywords`/`mask`) requires
    // both `atom` and `value`, so an empty string there stays a 422
    // `invalid_atom`/`invalid_value` instead of a silent no-op.
    let add = body.add.filter(|s| !s.trim().is_empty());
    let remove = body.remove.filter(|s| !s.trim().is_empty());
    if add.is_none() && remove.is_none() {
        return error(
            "missing_change",
            "one of add or remove is required".to_owned(),
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }
    for atom in add.iter().chain(remove.iter()) {
        if let Err(e) = validate::validate_atom(atom) {
            return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY);
        }
    }
    let path = &state.config.world_file;
    let edit = atomic_edit(path, |current| {
        let mut lines: Vec<&str> = current.lines().collect();
        if let Some(atom) = &remove {
            lines.retain(|line| line.trim() != atom);
        }
        if let Some(atom) = &add
            && !lines.iter().any(|line| line.trim() == atom)
        {
            lines.push(atom);
        }
        let mut out = lines.join("\n");
        out.push('\n');
        out
    });
    if let Err(message) = edit {
        return error(
            "world_unwritable",
            message,
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    }
    let mut argv = vec!["world-file".to_owned()];
    if let Some(atom) = &add {
        argv.push("add".to_owned());
        argv.push(atom.clone());
    }
    if let Some(atom) = &remove {
        argv.push("remove".to_owned());
        argv.push(atom.clone());
    }
    accepted(state.jobs.create_done("config-world", argv))
}

/// Relevant lines of a `package.*` file-or-directory: Gentoo allows both
/// a plain file and a directory of files here, so a directory reads every
/// directly-contained regular file (sorted by name). Blank lines and `#`
/// comments are skipped, like the world reader. With `atom`, only lines
/// whose first token is the atom are returned.
pub(crate) fn read_config_lines(
    path: &std::path::Path,
    atom: Option<&str>,
) -> Result<Vec<String>, String> {
    let meta = match std::fs::metadata(path) {
        // A missing file reads as empty (same leniency as `atomic_edit`,
        // which creates the file on first append).
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        Ok(meta) => meta,
    };
    let files = if meta.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
            .map_err(|e| format!("cannot list {}: {e}", path.display()))?
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                path.is_file().then_some(path)
            })
            .collect();
        entries.sort();
        entries
    } else {
        vec![path.to_path_buf()]
    };
    // A missing top-level file reads as empty (same leniency as
    // `atomic_edit`, which creates the file on first append).
    let mut lines = Vec::new();
    for file in &files {
        let content = match std::fs::read_to_string(file) {
            Ok(content) => content,
            // A file that vanished between `read_dir` and the read
            // contributes nothing.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
        };
        lines.extend(
            content
                .lines()
                .map(str::trim)
                .filter(|line| {
                    !line.is_empty()
                        && !line.starts_with('#')
                        && atom.is_none_or(|a| line.split_whitespace().next() == Some(a))
                })
                .map(ToString::to_string),
        );
    }
    Ok(lines)
}

/// Shared `GET /api/v1/config/{use,keywords,mask}[?atom=]`: `{ atom,
/// lines, present }`. A present `?atom=` goes through the atom allowlist
/// (422). `present` distinguishes a missing file from an empty one.
fn config_values_get(path: &std::path::Path, atom: Option<&str>) -> (StatusCode, Json<Value>) {
    if let Some(atom) = atom
        && let Err(e) = validate::validate_atom(atom)
    {
        return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let present = path.exists();
    match read_config_lines(path, atom) {
        Ok(lines) => (
            StatusCode::OK,
            Json(json!({ "atom": atom, "lines": lines, "present": present })),
        ),
        Err(message) => error(
            "config_unreadable",
            message,
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `GET /api/v1/config/use[?atom=]` → relevant `package.use` lines.
async fn config_use_get(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    config_values_get(
        &state.config.use_file,
        params.get("atom").map(String::as_str),
    )
}

/// `GET /api/v1/config/keywords[?atom=]` → relevant `package.accept_keywords` lines.
async fn config_keywords_get(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    config_values_get(
        &state.config.keywords_file,
        params.get("atom").map(String::as_str),
    )
}

/// `GET /api/v1/config/mask[?atom=]` → relevant `package.mask` lines.
async fn config_mask_get(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    config_values_get(
        &state.config.mask_file,
        params.get("atom").map(String::as_str),
    )
}

/// `GET /api/v1/config/unmask[?atom=]` → relevant `package.unmask` lines.
async fn config_unmask_get(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    config_values_get(
        &state.config.unmask_file,
        params.get("atom").map(String::as_str),
    )
}

/// One `NAME=value` line from `make.conf` (or a file in a `make.conf/`
/// directory). `hidden` is set for variable names that look like secrets;
/// `value` already carries the placeholder, the original never leaves the
/// read helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MakeConfVar {
    pub(crate) name: String,
    pub(crate) value: String,
    pub(crate) file: String,
    pub(crate) hidden: bool,
}

/// Placeholder shown instead of a secret value.
pub(crate) const HIDDEN_VALUE: &str = "••• nascosto";

/// Variable-name words whose value must never be rendered. Matched per
/// `_`-separated word, so `API_KEY` is hidden but `ACCEPT_KEYWORDS` is not.
const SECRET_NAME_PARTS: &[&str] = &["PASSWORD", "PASSWD", "TOKEN", "SECRET", "KEY", "KEYS"];

pub(crate) fn is_secret_var(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.split('_').any(|w| SECRET_NAME_PARTS.contains(&w))
        || upper.starts_with("PASSWORD")
        || upper.ends_with("TOKEN")
        || upper.ends_with("SECRET")
}

#[cfg(test)]
mod secret_tests {
    use super::is_secret_var;

    #[test]
    fn secret_names_are_matched_per_word() {
        for n in [
            "API_KEY",
            "GPG_KEY",
            "PASSWORD",
            "MY_TOKEN",
            "SIGN_SECRET",
            "KEY",
        ] {
            assert!(is_secret_var(n), "{n}");
        }
        for n in ["ACCEPT_KEYWORDS", "CFLAGS", "FEATURES", "KEYWORDS"] {
            assert!(!is_secret_var(n), "{n}");
        }
    }
}

/// One shell-style assignment (`export NAME=value` accepted); quotes are
/// stripped only when they wrap the whole value. Anything else is ignored.
pub(crate) fn parse_make_conf_line(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
    let (name, value) = line.split_once('=')?;
    let name = name.trim();
    let mut chars = name.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_')
        || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    let value = value.trim();
    let value = if let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        inner
    } else if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        inner
    } else {
        value
    };
    Some((name.to_owned(), value.to_owned()))
}

/// Deepest `source` nesting followed from make.conf.
const MAX_SOURCE_DEPTH: usize = 5;
/// Most variables collected over make.conf and its sourced files.
const MAX_MAKE_CONF_VARS: usize = 500;
/// Most sourced paths remembered (for the watcher) and notes kept.
const MAX_SOURCED_FILES: usize = 64;
const MAX_NOTES: usize = 20;
/// A sourced file larger than this is not read.
const MAX_SOURCED_BYTES: u64 = 1 << 20;

/// What a `source` line asks for.
#[derive(Debug, PartialEq, Eq)]
enum SourceLine {
    /// A path, with the supported `$VAR`/`${VAR}` already expanded.
    Path(String),
    /// A `source` line that needs a shell expansion ponte does not
    /// perform (backticks, `$(...)`, `${A:-b}`, an unassigned variable...).
    /// Never executed and never followed.
    Unsupported,
}

/// Variables assigned so far while reading make.conf, used only to expand
/// `source` paths. Seeded with `PORTAGE_CONFIGROOT` and `EPREFIX`.
type ShellEnv = std::collections::HashMap<String, String>;

fn seed_env() -> ShellEnv {
    let mut env = ShellEnv::new();
    env.insert(
        "PORTAGE_CONFIGROOT".to_owned(),
        std::env::var("PORTAGE_CONFIGROOT").unwrap_or_else(|_| "/".to_owned()),
    );
    env.insert(
        "EPREFIX".to_owned(),
        std::env::var("EPREFIX").unwrap_or_default(),
    );
    env
}

/// Expand only `$NAME` and `${NAME}` from `env`. Backticks, backslashes,
/// `$(`, `${..:-..}`, positional parameters and unassigned names make the
/// whole word unsupported (`None`); nothing is ever executed. The result
/// must not hold `$`, backticks or control characters (an assigned value
/// is not expanded twice).
fn expand_vars(word: &str, env: &ShellEnv) -> Option<String> {
    let mut out = String::new();
    let mut chars = word.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' | '\\' => return None,
            '$' => {
                let braced = chars.peek() == Some(&'{');
                if braced {
                    chars.next();
                }
                let mut name = String::new();
                while let Some(&n) = chars.peek() {
                    if n.is_ascii_alphanumeric() || n == '_' {
                        name.push(n);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if braced && chars.next() != Some('}') {
                    return None;
                }
                if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
                    return None;
                }
                out.push_str(env.get(&name)?);
            }
            c => out.push(c),
        }
    }
    (!out.contains(['$', '`']) && !out.chars().any(char::is_control)).then_some(out)
}

/// A `source FILE` / `. FILE` line. `None` for any other line.
fn parse_source_line(line: &str, env: &ShellEnv) -> Option<SourceLine> {
    let line = line.trim();
    let rest = line
        .strip_prefix("source")
        .or_else(|| line.strip_prefix('.'))?;
    // The keyword must be followed by blank space (`.hidden=1` is not one).
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim();
    let (word, literal) = if let Some(inner) = rest.strip_prefix('"') {
        (inner.split('"').next()?, false)
    } else if let Some(inner) = rest.strip_prefix('\'') {
        (inner.split('\'').next()?, true)
    } else {
        (rest.split(char::is_whitespace).next()?, false)
    };
    if word.is_empty() {
        return None;
    }
    let path = if literal {
        // Single quotes: no expansion; a `$` or backtick is not followed.
        (!word.contains(['$', '`']) && !word.chars().any(char::is_control)).then(|| word.to_owned())
    } else {
        expand_vars(word, env)
    };
    Some(path.map_or(SourceLine::Unsupported, SourceLine::Path))
}

/// Remember an assignment for later `source` expansions (the value itself
/// is expanded first; when that is unsupported the name becomes unknown).
fn remember(env: &mut ShellEnv, name: &str, value: &str) {
    match expand_vars(value, env) {
        Some(v) if !value.contains(['$', '`']) || v != value => {
            env.insert(name.to_owned(), v);
        }
        _ => {
            env.remove(name);
        }
    }
}

/// Everything read from make.conf and the files it sources.
pub(crate) struct MakeConfRead {
    pub(crate) present: bool,
    pub(crate) vars: Vec<MakeConfVar>,
    /// Visible notes, e.g. `source` lines ignored for their expansion.
    pub(crate) notes: Vec<String>,
    /// Every path a `source` line resolved to (also missing ones), for the
    /// watcher. Sourced files are read with ponte's own permissions.
    pub(crate) sourced: Vec<PathBuf>,
}

struct Walk<'a> {
    env: &'a mut ShellEnv,
    vars: &'a mut Vec<MakeConfVar>,
    notes: &'a mut Vec<String>,
    sourced: &'a mut Vec<PathBuf>,
}

/// Append the assignments of `content` (the text of `file`) to `vars`,
/// following `source` lines in place (read-only). Relative paths are
/// resolved against the directory of the including file; missing,
/// non-regular, oversized or unreadable sourced files are ignored, `stack`
/// (the files being read) breaks cycles and `depth` caps the nesting.
fn collect_assignments(
    file: &std::path::Path,
    content: &str,
    label: &str,
    depth: usize,
    stack: &mut Vec<PathBuf>,
    w: &mut Walk<'_>,
) {
    for line in content.lines() {
        if w.vars.len() >= MAX_MAKE_CONF_VARS {
            break;
        }
        match parse_source_line(line, w.env) {
            Some(SourceLine::Path(target)) => {
                if depth >= MAX_SOURCE_DEPTH {
                    continue;
                }
                let target = file
                    .parent()
                    .map_or_else(|| PathBuf::from(&target), |d| d.join(&target));
                if w.sourced.len() < MAX_SOURCED_FILES && !w.sourced.contains(&target) {
                    w.sourced.push(target.clone());
                }
                let key = std::fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
                if stack.contains(&key) {
                    continue;
                }
                // A FIFO or a device would block the read.
                if !std::fs::metadata(&target)
                    .is_ok_and(|m| m.is_file() && m.len() <= MAX_SOURCED_BYTES)
                {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&target) else {
                    continue;
                };
                stack.push(key);
                let sub_label = target.to_string_lossy().into_owned();
                collect_assignments(&target, &text, &sub_label, depth + 1, stack, w);
                stack.pop();
            }
            Some(SourceLine::Unsupported) => {
                if w.notes.len() < MAX_NOTES {
                    let shown: String = line.trim().chars().take(120).collect();
                    w.notes.push(format!(
                        "{label}: riga ignorata, espansione non supportata (solo $VAR e ${{VAR}} già assegnate): {shown}"
                    ));
                }
            }
            None => {
                if let Some((name, raw_value)) = parse_make_conf_line(line) {
                    remember(w.env, &name, &raw_value);
                    let hidden = is_secret_var(&name);
                    w.vars.push(MakeConfVar {
                        name,
                        value: if hidden {
                            HIDDEN_VALUE.to_owned()
                        } else {
                            raw_value
                        },
                        file: label.to_owned(),
                        hidden,
                    });
                }
            }
        }
    }
}

/// Read `make.conf` assignments from a file or a directory of files,
/// following `source`/`.` lines (backlog P27, P30). A missing path is
/// `(false, [])`, never an error. Variables whose name contains
/// PASSWORD/TOKEN/SECRET/KEY are returned with the hidden placeholder as
/// `value`.
pub(crate) fn read_make_conf_vars(
    path: &std::path::Path,
) -> Result<(bool, Vec<MakeConfVar>), String> {
    read_make_conf(path).map(|r| (r.present, r.vars))
}

/// [`read_make_conf_vars`] plus the notes and the sourced paths.
pub(crate) fn read_make_conf(path: &std::path::Path) -> Result<MakeConfRead, String> {
    let mut out = MakeConfRead {
        present: false,
        vars: Vec::new(),
        notes: Vec::new(),
        sourced: Vec::new(),
    };
    let meta = match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        Ok(meta) => meta,
    };
    out.present = true;
    let is_dir = meta.is_dir();
    let files: Vec<PathBuf> = if is_dir {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
            .map_err(|e| format!("cannot list {}: {e}", path.display()))?
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                path.is_file().then_some(path)
            })
            .collect();
        entries.sort();
        entries
    } else {
        vec![path.to_path_buf()]
    };
    let root_label = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut env = seed_env();
    for file in files {
        let content = match std::fs::read_to_string(&file) {
            Ok(content) => content,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
        };
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let label = if is_dir {
            format!("{root_label}/{name}")
        } else {
            name
        };
        let key = std::fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
        let mut walk = Walk {
            env: &mut env,
            vars: &mut out.vars,
            notes: &mut out.notes,
            sourced: &mut out.sourced,
        };
        collect_assignments(&file, &content, &label, 0, &mut vec![key], &mut walk);
    }
    Ok(out)
}

/// `GET /api/v1/config/make-conf` → `{ path, present, variables, notes, profile,
/// effective_available, effective }`. Secret
/// values are replaced before serialization, so they never reach the wire.
async fn config_make_conf_get(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    let path = &state.config.make_conf;
    match read_make_conf(path) {
        Ok(MakeConfRead {
            present,
            vars: variables,
            notes,
            ..
        }) => {
            let effective = crate::profile::effective_fresh(&state, &variables).await;
            let profile = crate::profile::read_profile(&state.config.make_profile)
                .map(|p| json!({ "name": p.name, "target": p.target }));
            let variables: Vec<Value> = variables
                .into_iter()
                .map(|v| {
                    json!({
                        "name": v.name,
                        "value": v.value,
                        "file": v.file,
                        "hidden": v.hidden,
                    })
                })
                .collect();
            (
                StatusCode::OK,
                Json(json!({
                    "path": path.to_string_lossy(),
                    "present": present,
                    "variables": variables,
                    "notes": notes,
                    "profile": profile,
                    "effective_available": effective.is_some(),
                    "effective": effective.unwrap_or_default().into_iter().map(|e| {
                        let mut row = json!({
                            "name": e.name,
                            "value": e.value,
                            "hidden": e.hidden,
                            "from_make_conf": e.from_make_conf,
                            "matches_make_conf": e.matches_make_conf,
                        });
                        // `source_file` where known, `tokens` only for the
                        // incremental variables (backlog P27).
                        if let Some(f) = e.source_file {
                            row["source_file"] = json!(f);
                        }
                        if let Some(tokens) = e.tokens {
                            row["tokens"] = tokens
                                .into_iter()
                                .map(|t| {
                                    let mut o = json!({ "token": t.token, "from_make_conf": t.from_make_conf, "inert": t.inert });
                                    if let Some(n) = t.note {
                                        o["note"] = json!(n);
                                    }
                                    o
                                })
                                .collect();
                        }
                        row
                    }).collect::<Vec<_>>(),
                })),
            )
        }
        Err(message) => error(
            "config_unreadable",
            message,
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// Namespace of the unread-news list: it depends on the `eselect news` state
/// files (`PONTE_NEWS_DIR`) and on the repos, which the cache watcher
/// observes (`cache::watch_roots`), so it is not respawned for every page
/// (~0.5 s) and an external `eselect news read` shows within one poll.
pub(crate) const NEWS_NS: &str = "news";

/// `GET /api/v1/news`: unread GLEP 42 items. Backend: `eselect news list
/// new` (`eselect news --help`: `list [new|all]`, default `all`; each item
/// prints as `  [N]  <date>  <title>`). No portuale equivalent emits an
/// item list (`emerge --check-news` prints only per-repo counts), so
/// eselect is the backend. Spawn failure or a non-zero exit means the
/// backend is absent → 501 `not_supported` (never 500: absence is the
/// expected case on minimal hosts).
async fn news_handler(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    news(&state).await
}

pub(crate) async fn news(state: &AppState) -> (StatusCode, Json<Value>) {
    let argv = vec![
        "eselect".to_owned(),
        "news".to_owned(),
        "list".to_owned(),
        "new".to_owned(),
    ];
    let out = match state
        .cache
        .lookup_fresh(NEWS_NS, &argv, READ_TIMEOUT_MS)
        .await
    {
        Ok(out) => out,
        Err(e) => {
            return (
                StatusCode::NOT_IMPLEMENTED,
                Json(json!({ "error": {
                    "code": "not_supported",
                    "message": format!("news backend unavailable: {e}"),
                } })),
            );
        }
    };
    if out.exit != 0 {
        let bytes = out.stderr.as_bytes();
        let cut = bytes.len().saturating_sub(STDERR_TAIL_BYTES);
        let tail = String::from_utf8_lossy(&bytes[cut..]).into_owned();
        return (
            StatusCode::NOT_IMPLEMENTED,
            Json(json!({ "error": {
                "code": "not_supported",
                "message": "news backend unavailable",
                "cli_exit": out.exit,
                "stderr_tail": tail,
            } })),
        );
    }
    let items = parse_news_list(&out.stdout);
    (
        StatusCode::OK,
        Json(json!({ "items": items, "count": items.len() })),
    )
}

/// One unread news item from `eselect news list new`.
#[derive(serde::Serialize)]
struct NewsItem {
    id: u64,
    date: Option<String>,
    title: String,
}

/// Parse `eselect news list` lines (`  [N]  <date>  <title>`); the header
/// (`News items:`) and the empty notice (`(none found)`) yield no items.
fn parse_news_list(stdout: &str) -> Vec<NewsItem> {
    stdout
        .lines()
        .filter_map(|line| {
            let line = line.trim().strip_prefix('[')?;
            let (id, rest) = line.split_once(']')?;
            let id: u64 = id.trim().parse().ok()?;
            let rest = rest.trim();
            let (date, title) = match rest.split_once(char::is_whitespace) {
                Some((first, title)) if is_news_date(first) => {
                    (Some(first.to_owned()), title.trim().to_owned())
                }
                _ => (None, rest.to_owned()),
            };
            if title.is_empty() {
                return None;
            }
            Some(NewsItem { id, date, title })
        })
        .collect()
}

/// `YYYY-MM-DD`: the date column of `eselect news list`.
fn is_news_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter().all(|c| c.is_ascii_digit() || *c == b'-')
}

#[derive(Deserialize)]
pub(crate) struct ConfigValueBody {
    pub(crate) atom: String,
    pub(crate) value: String,
    /// `true`/`on`: remove the exact `"<atom> <value>"` line instead of
    /// appending it (atomic add/remove only, never a free rewrite).
    #[serde(default)]
    pub(crate) remove: Option<serde_json::Value>,
}

/// `config-use` → `use`: the job kind carries the `config-` prefix, the
/// value allowlist takes the bare file name.
fn kind_short(kind: &str) -> &str {
    kind.strip_prefix("config-").unwrap_or(kind)
}

/// Append `"<atom> <value>"` to a package.* file (no-op when the exact
/// line exists); never a free rewrite in MVP. A directory layout
/// (`package.use` as a directory of files) is refused with 409
/// `config_is_directory`: MVP writes plain files only, and an atomic
/// tmp-plus-rename onto a directory would fail mid-edit leaving litter.
/// Recorded as `Done` (202). The recorded `argv` (`[kind, atom, value]`)
/// is descriptive — file edits spawn no subprocess.
async fn config_append(
    jobs: &JobManager,
    kind: &str,
    path: PathBuf,
    body: ConfigValueBody,
) -> (StatusCode, Json<Value>) {
    if let Err(e) = validate::validate_atom(&body.atom) {
        return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let value = match validate::validate_config_value(kind_short(kind), &body.value) {
        Ok(value) => value,
        Err(e) => return error("invalid_value", e, StatusCode::UNPROCESSABLE_ENTITY),
    };
    if path.is_dir() {
        return error(
            "config_is_directory",
            format!(
                "{} is a directory; MVP writes plain files only",
                path.display()
            ),
            StatusCode::CONFLICT,
        );
    }
    let line = format!("{} {value}", body.atom);
    let removing = match &body.remove {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => matches!(s.as_str(), "true" | "on" | "1" | "yes"),
        _ => false,
    };
    if removing {
        if let Err(message) = atomic_edit(&path, |current| {
            let mut out: Vec<&str> = current.lines().filter(|l| l.trim() != line).collect();
            if out.is_empty() {
                return String::new();
            }
            out.push("");
            out.join("\n")
        }) {
            return error(
                "config_unwritable",
                message,
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
        return accepted(jobs.create_done(
            kind,
            vec![
                kind.to_owned(),
                "remove".to_owned(),
                body.atom.clone(),
                value,
            ],
        ));
    }
    if let Err(message) = atomic_edit(&path, |current| {
        if current.lines().any(|l| l.trim() == line) {
            return current.to_owned();
        }
        let mut out = current.to_owned();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&line);
        out.push('\n');
        out
    }) {
        return error(
            "config_unwritable",
            message,
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    }
    accepted(jobs.create_done(kind, vec![kind.to_owned(), body.atom.clone(), value]))
}

/// `POST /api/v1/config/use { atom, value }` → 202 (`Done`).
pub(crate) async fn config_use(
    State(state): State<AppState>,
    JsonOrForm(body): JsonOrForm<ConfigValueBody>,
) -> (StatusCode, Json<Value>) {
    config_append(
        &state.jobs,
        "config-use",
        state.config.use_file.clone(),
        body,
    )
    .await
}

/// `POST /api/v1/config/keywords { atom, value }` → 202 (`Done`).
async fn config_keywords(
    State(state): State<AppState>,
    JsonOrForm(body): JsonOrForm<ConfigValueBody>,
) -> (StatusCode, Json<Value>) {
    config_append(
        &state.jobs,
        "config-keywords",
        state.config.keywords_file.clone(),
        body,
    )
    .await
}

/// `POST /api/v1/config/mask { atom, value }` → 202 (`Done`).
async fn config_mask(
    State(state): State<AppState>,
    JsonOrForm(body): JsonOrForm<ConfigValueBody>,
) -> (StatusCode, Json<Value>) {
    config_append(
        &state.jobs,
        "config-mask",
        state.config.mask_file.clone(),
        body,
    )
    .await
}

/// 422 for a client the registry refuses: `{ error: { code: "invalid",
/// message, fields: [{ field, message }] } }` (one entry per rejected
/// field, messages in Italian like the page errors).
fn invalid_client(errs: Vec<crate::clients::FieldError>) -> (StatusCode, Json<Value>) {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({ "error": {
            "code": "invalid",
            "message": "invalid client",
            "fields": errs.iter().map(|e| json!({
                "field": e.field,
                "message": e.message,
            })).collect::<Vec<_>>(),
        } })),
    )
}

/// Store failure that is neither invalid, duplicate nor missing (I/O or an
/// unreadable schema the registry refuses to overwrite).
fn store_io(message: String) -> (StatusCode, Json<Value>) {
    error("store_error", message, StatusCode::INTERNAL_SERVER_ERROR)
}

/// `GET /api/v1/clients` → `{ clients, count }`, sorted by name. No
/// command is launched: the registry is only read.
async fn clients_list(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    let clients = state.clients.list();
    (
        StatusCode::OK,
        Json(json!({ "clients": clients, "count": clients.len() })),
    )
}

/// `POST /api/v1/clients` → 201 with the registered client. `Invalid`
/// maps to 422 `invalid` (with per-field names), a taken name to 409
/// `duplicate`. No command is launched.
async fn clients_create(
    State(state): State<AppState>,
    JsonOrForm(body): JsonOrForm<crate::clients::Client>,
) -> (StatusCode, Json<Value>) {
    match state.clients.create(body.clone()) {
        Ok(()) => (
            StatusCode::CREATED,
            Json(serde_json::to_value(body).unwrap_or(Value::Null)),
        ),
        Err(crate::clients::StoreError::Invalid(errs)) => invalid_client(errs),
        Err(crate::clients::StoreError::Duplicate) => error(
            "duplicate",
            format!("client {} already exists", body.name),
            StatusCode::CONFLICT,
        ),
        Err(crate::clients::StoreError::NotFound) => error(
            "not_found",
            format!("client {} not found", body.name),
            StatusCode::NOT_FOUND,
        ),
        Err(crate::clients::StoreError::Io(message)) => store_io(message),
    }
}

/// `GET /api/v1/clients/{name}` → the client, or 404 `not_found`.
async fn client_get(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> (StatusCode, Json<Value>) {
    match state.clients.get(&name) {
        Some(client) => (
            StatusCode::OK,
            Json(serde_json::to_value(client).unwrap_or(Value::Null)),
        ),
        None => error(
            "not_found",
            format!("client {name} not found"),
            StatusCode::NOT_FOUND,
        ),
    }
}

/// `PUT /api/v1/clients/{name}` → 200 with the replaced client. The body
/// carries the full client (rename by sending another `name` is allowed);
/// unknown names are 404 `not_found`, taken ones 409 `duplicate`.
async fn client_put(
    State(state): State<AppState>,
    Path(name): Path<String>,
    JsonOrForm(body): JsonOrForm<crate::clients::Client>,
) -> (StatusCode, Json<Value>) {
    match state.clients.update(&name, body.clone()) {
        Ok(()) => (
            StatusCode::OK,
            Json(serde_json::to_value(body).unwrap_or(Value::Null)),
        ),
        Err(crate::clients::StoreError::Invalid(errs)) => invalid_client(errs),
        Err(crate::clients::StoreError::Duplicate) => error(
            "duplicate",
            format!("client {} already exists", body.name),
            StatusCode::CONFLICT,
        ),
        Err(crate::clients::StoreError::NotFound) => error(
            "not_found",
            format!("client {name} not found"),
            StatusCode::NOT_FOUND,
        ),
        Err(crate::clients::StoreError::Io(message)) => store_io(message),
    }
}

/// `DELETE /api/v1/clients/{name}` → 200 `{ name }`; unknown names are
/// 404 `not_found`.
async fn client_delete(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> (StatusCode, Json<Value>) {
    match state.clients.delete(&name) {
        Ok(()) => (StatusCode::OK, Json(json!({ "name": name }))),
        Err(crate::clients::StoreError::Invalid(errs)) => invalid_client(errs),
        Err(crate::clients::StoreError::Duplicate) => error(
            "duplicate",
            format!("client {name} already exists"),
            StatusCode::CONFLICT,
        ),
        Err(crate::clients::StoreError::NotFound) => error(
            "not_found",
            format!("client {name} not found"),
            StatusCode::NOT_FOUND,
        ),
        Err(crate::clients::StoreError::Io(message)) => store_io(message),
    }
}

/// One string or a list of them (`atoms` accepts both shapes).
#[derive(Debug, Deserialize, Default)]
#[serde(untagged)]
enum StringList {
    /// Absent field (or JSON `null`).
    #[default]
    Empty,
    /// A single whitespace-separated string.
    One(String),
    /// A JSON array.
    Many(Vec<String>),
}

impl StringList {
    /// Request order, flattened: a single string splits on whitespace.
    fn values(self) -> Vec<String> {
        match self {
            Self::Empty => Vec::new(),
            Self::One(s) => s.split_whitespace().map(str::to_owned).collect(),
            Self::Many(v) => v,
        }
    }
}

/// `POST /api/v1/batches` body (JSON only; HTML forms post to `/batches`).
#[derive(Debug, Deserialize)]
struct BatchBody {
    /// Registered client names, in run order.
    #[serde(default)]
    clients: StringList,
    /// Atoms to install (one string or an array).
    #[serde(default)]
    atoms: StringList,
    /// Pass `--keep-going` to every job.
    #[serde(default)]
    keep_going: bool,
    /// Cancel the queued jobs of the batch when one fails.
    #[serde(default)]
    stop_on_error: bool,
}

/// Why a batch was refused before any job was created.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BatchError {
    /// No client selected.
    MissingClients,
    /// Name not in the registry.
    UnknownClient(String),
    /// `install` without atoms.
    MissingAtoms,
    /// `validate_atom` refused one atom (carries its message).
    InvalidAtom(String),
}

/// Validated batch input: registry clients plus checked atoms.
#[derive(Debug)]
pub(crate) struct BatchInput {
    pub(crate) clients: Vec<crate::clients::Client>,
    pub(crate) atoms: Vec<String>,
    pub(crate) keep_going: bool,
    pub(crate) stop_on_error: bool,
}

/// Names against the registry, atoms through `validate_atom`: no job is
/// created when this fails, so the caller can answer 422 safely.
pub(crate) fn resolve_batch_input(
    state: &AppState,
    names: Vec<String>,
    atoms: Vec<String>,
    keep_going: bool,
    stop_on_error: bool,
) -> Result<BatchInput, BatchError> {
    if names.is_empty() {
        return Err(BatchError::MissingClients);
    }
    let mut clients = Vec::with_capacity(names.len());
    for name in names {
        match state.clients.get(&name) {
            Some(client) => clients.push(client),
            None => return Err(BatchError::UnknownClient(name)),
        }
    }
    if atoms.is_empty() {
        return Err(BatchError::MissingAtoms);
    }
    for atom in &atoms {
        if let Err(e) = crate::validate::validate_atom(atom) {
            return Err(BatchError::InvalidAtom(e));
        }
    }
    Ok(BatchInput {
        clients,
        atoms,
        keep_going,
        stop_on_error,
    })
}

/// `<portuale> mrg`: `install_argv` appends the remote options and atoms.
pub(crate) fn remote_program(state: &AppState) -> Vec<String> {
    vec![state.config.portuale_bin.clone(), "mrg".to_owned()]
}

/// Batch status for the JSON API (lowercase, like the job statuses).
pub(crate) fn batch_status_name(status: crate::batches::BatchStatus) -> &'static str {
    match status {
        crate::batches::BatchStatus::Queued => "queued",
        crate::batches::BatchStatus::Running => "running",
        crate::batches::BatchStatus::Done => "done",
        crate::batches::BatchStatus::Failed => "failed",
        crate::batches::BatchStatus::Cancelled => "cancelled",
        crate::batches::BatchStatus::Interrupted => "interrupted",
    }
}

/// 422 for a refused batch (English messages: the JSON API is not translated).
fn batch_rejected(err: BatchError) -> (StatusCode, Json<Value>) {
    match err {
        BatchError::MissingClients => error(
            "missing_clients",
            "batch needs at least one client".to_owned(),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        BatchError::UnknownClient(name) => error(
            "unknown_client",
            format!("unknown client: {name}"),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        BatchError::MissingAtoms => error(
            "missing_atoms",
            "install needs at least one atom".to_owned(),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        BatchError::InvalidAtom(e) => error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY),
    }
}

/// `POST /api/v1/batches` → 201 `{ id, items: [{ client, job_id }] }`.
/// One `mrg --getbinpkgonly` job per registered client, run in sequence
/// by the FIFO queue. Like the page form, nothing is created on 422.
async fn batches_create(
    State(state): State<AppState>,
    Json(body): Json<BatchBody>,
) -> (StatusCode, Json<Value>) {
    let input = match resolve_batch_input(
        &state,
        body.clients.values(),
        body.atoms.values(),
        body.keep_going,
        body.stop_on_error,
    ) {
        Ok(input) => input,
        Err(e) => return batch_rejected(e),
    };
    let program = remote_program(&state);
    match state.batches.start(
        "install",
        &program,
        &input.clients,
        &input.atoms,
        input.keep_going,
        input.stop_on_error,
    ) {
        Ok(batch) => (
            StatusCode::CREATED,
            Json(json!({ "id": batch.id, "items": batch.items })),
        ),
        Err(message) => store_io(message),
    }
}

/// `GET /api/v1/batches/{id}` → the batch with the live status of every
/// job (`queued|running|done|failed|cancelled`, `unknown` after a restart).
async fn batch_get(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> (StatusCode, Json<Value>) {
    let Some(batch) = state.batches.get(&id) else {
        return error(
            "not_found",
            format!("unknown batch: {id}"),
            StatusCode::NOT_FOUND,
        );
    };
    let status = batch_status_name(state.batches.status_of(&batch));
    let items: Vec<Value> = batch
        .items
        .iter()
        .map(|item| {
            let job_status = state
                .jobs
                .get(&item.job_id)
                .map_or("unknown", |job| status_name(job.status));
            json!({
                "client": item.client,
                "job_id": item.job_id,
                "status": job_status,
            })
        })
        .collect();
    (
        StatusCode::OK,
        Json(json!({
            "id": batch.id,
            "kind": batch.kind,
            "stop_on_error": batch.stop_on_error,
            "created_at": batch.created_at,
            "status": status,
            "items": items,
        })),
    )
}

/// `POST /api/v1/batches/{id}/cancel` → 200 `{ id, status }`; 404 for an
/// unknown id. Queued jobs never start; a running job keeps its SIGINT
/// rule (see `job_cancel`), so the status may lag one poll behind.
async fn batch_cancel(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> (StatusCode, Json<Value>) {
    let Some(batch) = state.batches.get(&id) else {
        return error(
            "not_found",
            format!("unknown batch: {id}"),
            StatusCode::NOT_FOUND,
        );
    };
    state.batches.cancel_batch(&id);
    (
        StatusCode::OK,
        Json(json!({
            "id": id,
            "status": batch_status_name(state.batches.status_of(&batch)),
        })),
    )
}

/// `GET /api/v1/jobs` → all jobs, oldest first.
async fn jobs_list(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    (StatusCode::OK, Json(json!(state.jobs.list())))
}

/// `GET /api/v1/jobs/{id}` → one job or 404 (cancel never drops jobs).
async fn job_get(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> (StatusCode, Json<Value>) {
    match state.jobs.get(&id) {
        Some(job) => (StatusCode::OK, Json(json!(job))),
        None => missing_job(&id),
    }
}

/// `POST /api/v1/jobs/{id}/cancel` → 200 with the id and status; 404 for
/// unknown ids, 409 when already terminal. The worker sends SIGINT (^C) and
/// waits for the process without a time limit: a running job keeps status
/// `running` with `cancelling: true` until it really exits, then lands on
/// `cancelled`.
async fn job_cancel(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> (StatusCode, Json<Value>) {
    let Some(job) = state.jobs.get(&id) else {
        return missing_job(&id);
    };
    if job.status.is_terminal() {
        return error(
            "job_already_finished",
            format!("job {id} is already {}", status_name(job.status)),
            StatusCode::CONFLICT,
        );
    }
    if state.jobs.cancel(&id) {
        let job = state.jobs.get(&id).expect("cancel never drops jobs");
        (
            StatusCode::OK,
            Json(json!({
                "id": id,
                "status": status_name(job.status),
                "cancelling": job.cancelling,
            })),
        )
    } else {
        missing_job(&id)
    }
}

#[derive(Deserialize)]
struct AnswerBody {
    text: String,
}

/// `POST /api/v1/jobs/{id}/answer { text }` → 200; answers the question a
/// job on the agent waits on (`progress.prompt`). 404 unknown job, 409 when
/// the job asks nothing, 422 when `text` is not one of the offered choices,
/// 502 when the agent cannot be reached.
async fn job_answer(
    State(state): State<AppState>,
    Path(id): Path<String>,
    JsonOrForm(body): JsonOrForm<AnswerBody>,
) -> (StatusCode, Json<Value>) {
    answer_response(&id, state.jobs.answer(&id, &body.text).await)
}

pub(crate) fn answer_response(
    id: &str,
    result: Result<(), crate::jobs::AnswerError>,
) -> (StatusCode, Json<Value>) {
    use crate::jobs::AnswerError;
    match result {
        Ok(()) => (StatusCode::OK, Json(json!({ "id": id, "answered": true }))),
        Err(AnswerError::NoSuchJob) => missing_job(id),
        Err(AnswerError::NoPrompt) => error(
            "no_prompt",
            format!("job {id} is not waiting for an answer"),
            StatusCode::CONFLICT,
        ),
        Err(AnswerError::NotAChoice) => error(
            "invalid_choice",
            "text is not one of the choices the job offered".to_owned(),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        Err(AnswerError::Agent(why)) => error("agent_error", why, StatusCode::BAD_GATEWAY),
    }
}

pub(crate) fn status_name(status: crate::jobs::Status) -> &'static str {
    match status {
        crate::jobs::Status::Queued => "queued",
        crate::jobs::Status::Running => "running",
        crate::jobs::Status::Done => "done",
        crate::jobs::Status::Failed => "failed",
        crate::jobs::Status::Cancelled => "cancelled",
    }
}

/// `GET /api/v1/jobs/{id}/log?offset=` → `{ bytes, next_offset, done }`
/// polling fallback. `done` means the job is terminal (no more bytes will
/// ever come), not that the caller read everything.
async fn job_log(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let offset = match parse_offset(&params) {
        Ok(offset) => offset,
        Err(e) => return e,
    };
    let Some(job) = state.jobs.get(&id) else {
        return missing_job(&id);
    };
    // `log_path` is `Some` for every known job, so a missing file just
    // means nothing was logged yet (e.g. cancelled while queued).
    let content = state
        .jobs
        .log_path(&id)
        .and_then(|path| std::fs::read(path).ok())
        .unwrap_or_default();
    let start = offset.min(content.len() as u64) as usize;
    let bytes = String::from_utf8_lossy(&content[start..]).into_owned();
    let next_offset = content.len() as u64;
    (
        StatusCode::OK,
        Json(
            json!({ "bytes": bytes, "next_offset": next_offset, "done": job.status.is_terminal() }),
        ),
    )
}

/// `GET /api/v1/events?job={id}&offset=` → SSE tail polling every
/// 500 ms; ends once the job is terminal and the log is drained.
async fn events(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Sse<KeepAliveStream<LogTail>>, (StatusCode, Json<Value>)> {
    let Some(id) = params.get("job").cloned() else {
        return Err(error(
            "missing_job",
            "query param ?job= is required".to_owned(),
            StatusCode::UNPROCESSABLE_ENTITY,
        ));
    };
    let offset = match parse_offset(&params) {
        Ok(offset) => offset,
        Err(e) => return Err(e),
    };
    let Some(path) = state.jobs.log_path(&id) else {
        return Err(missing_job(&id));
    };
    Ok(
        Sse::new(LogTail::new(state.jobs.clone(), id, path, offset)).keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        ),
    )
}

#[cfg(test)]
mod source_tests {
    use super::{
        ShellEnv, SourceLine, parse_source_line, read_make_conf, read_make_conf_vars, remember,
    };

    fn path(s: &str) -> Option<SourceLine> {
        Some(SourceLine::Path(s.to_owned()))
    }

    #[test]
    fn source_lines_are_recognised() {
        let env = ShellEnv::new();
        assert_eq!(parse_source_line("source /a/b", &env), path("/a/b"));
        assert_eq!(parse_source_line("  . \"x y\"  # c", &env), path("x y"));
        assert_eq!(parse_source_line("source 'z'", &env), path("z"));
        assert_eq!(parse_source_line(".hidden=1", &env), None);
        assert_eq!(parse_source_line("sourcefoo=1", &env), None);
        assert_eq!(parse_source_line("USE=a", &env), None);
    }

    #[test]
    fn only_assigned_variables_are_expanded() {
        let mut env = ShellEnv::new();
        env.insert("ROOT".into(), "/etc/portage".into());
        env.insert("EVIL".into(), "$(rm -rf x)".into());
        let un = Some(SourceLine::Unsupported);
        assert_eq!(
            parse_source_line("source $ROOT/a.conf", &env),
            path("/etc/portage/a.conf")
        );
        assert_eq!(
            parse_source_line("source \"${ROOT}/b\"", &env),
            path("/etc/portage/b")
        );
        // Unassigned, defaults, command substitution, backticks, positional
        // parameters, backslashes, single-quoted `$` and a value with `$`.
        for line in [
            "source $NOPE/a",
            "source ${ROOT:-/x}/a",
            "source $(echo /a)",
            "source `echo /a`",
            "source \"`id`\"",
            "source $1",
            "source /a\\ b",
            "source '$ROOT/a'",
            "source $EVIL",
            "source ${ROOT",
        ] {
            assert_eq!(parse_source_line(line, &env), un, "{line}");
        }
        // Assignments feed the expansion, chained ones too.
        remember(&mut env, "BASE", "$ROOT/conf.d");
        remember(&mut env, "BAD", "`id`");
        assert_eq!(
            env.get("BASE").map(String::as_str),
            Some("/etc/portage/conf.d")
        );
        assert!(!env.contains_key("BAD"));
    }

    #[test]
    fn expanded_sources_are_followed_and_unsupported_ones_are_noted() {
        let dir = std::env::temp_dir().join(format!("ponte-exp-{}", ulid::Ulid::generate()));
        std::fs::create_dir_all(dir.join("d")).unwrap();
        let d = dir.join("d");
        std::fs::write(
            dir.join("make.conf"),
            format!(
                "CONF={}\nsource $CONF/x.conf\nsource `echo y`\nsource $UNSET/z\nA=1\n",
                d.display()
            ),
        )
        .unwrap();
        std::fs::write(d.join("x.conf"), "B=2\n").unwrap();
        let r = read_make_conf(&dir.join("make.conf")).unwrap();
        let names: Vec<&str> = r.vars.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, vec!["CONF", "B", "A"]);
        assert_eq!(r.notes.len(), 2);
        assert!(r.notes[0].contains("source `echo y`"));
        assert_eq!(r.sourced, vec![d.join("x.conf")]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_fifo_is_not_read() {
        let dir = std::env::temp_dir().join(format!("ponte-fifo-{}", ulid::Ulid::generate()));
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("pipe");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        std::fs::write(dir.join("make.conf"), "source pipe\nA=1\n").unwrap();
        let (_, vars) = read_make_conf_vars(&dir.join("make.conf")).unwrap();
        assert_eq!(vars.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sourced_files_are_followed_with_their_origin() {
        let dir = std::env::temp_dir().join(format!("ponte-src-{}", ulid::Ulid::generate()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(
            dir.join("make.conf"),
            "A=1\nsource sub/one.conf\n. /nonexistent/file\nB=2\n",
        )
        .unwrap();
        // Relative to the including file; one.conf includes a cycle back.
        std::fs::write(
            dir.join("sub/one.conf"),
            "C=3\nsource two.conf\nsource ../make.conf\nAPI_KEY=sek\n",
        )
        .unwrap();
        std::fs::write(dir.join("sub/two.conf"), "D=4\n").unwrap();
        let (present, vars) = read_make_conf_vars(&dir.join("make.conf")).unwrap();
        assert!(present);
        let got: Vec<(&str, &str)> = vars
            .iter()
            .map(|v| (v.name.as_str(), v.file.as_str()))
            .collect();
        let one = dir.join("sub/one.conf").to_string_lossy().into_owned();
        let two = dir.join("sub/two.conf").to_string_lossy().into_owned();
        assert_eq!(
            got,
            vec![
                ("A", "make.conf"),
                ("C", one.as_str()),
                ("D", two.as_str()),
                ("API_KEY", one.as_str()),
                ("B", "make.conf"),
            ]
        );
        assert!(vars[3].hidden && !vars[3].value.contains("sek"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn source_depth_is_capped() {
        let dir = std::env::temp_dir().join(format!("ponte-depth-{}", ulid::Ulid::generate()));
        std::fs::create_dir_all(&dir).unwrap();
        // make.conf -> f1 -> ... -> f8, each assigning V<n>.
        std::fs::write(dir.join("make.conf"), "source f1\n").unwrap();
        for n in 1..=8 {
            std::fs::write(
                dir.join(format!("f{n}")),
                format!("V{n}=1\nsource f{}\n", n + 1),
            )
            .unwrap();
        }
        let (_, vars) = read_make_conf_vars(&dir.join("make.conf")).unwrap();
        let names: Vec<&str> = vars.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, vec!["V1", "V2", "V3", "V4", "V5"]);
        std::fs::remove_dir_all(&dir).ok();
    }
}

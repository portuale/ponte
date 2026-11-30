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
//! - world: plain read of `$BANCHINA_WORLD_FILE` or `/var/lib/portage/world`.
//!
//! Every read carries the 30 s timeout via [`READ_TIMEOUT_MS`]. CLI
//! failures surface as `{ error: { code, message, cli_exit?, stderr_tail? } }`
//! with `stderr_tail` capped at the last 4 KiB.

use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::time::Duration;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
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
        .route("/api/v1/openapi.json", get(openapi))
        .route("/api/v1/operations/install", post(op_install))
        .route("/api/v1/operations/remove", post(op_remove))
        .route("/api/v1/operations/update", post(op_update))
        .route("/api/v1/operations/depclean", post(op_depclean))
        .route("/api/v1/operations/sync", post(op_sync))
        .route("/api/v1/config/world", post(config_world))
        .route("/api/v1/config/use", post(config_use))
        .route("/api/v1/config/keywords", post(config_keywords))
        .route("/api/v1/config/mask", post(config_mask))
        .route("/api/v1/jobs", get(jobs_list))
        .route("/api/v1/jobs/{id}", get(job_get))
        .route("/api/v1/jobs/{id}/cancel", post(job_cancel))
        .route("/api/v1/jobs/{id}/log", get(job_log))
        .route("/api/v1/events", get(events))
        .with_state(state)
}

fn error(code: &str, message: String, status: StatusCode) -> (StatusCode, Json<Value>) {
    (
        status,
        Json(json!({ "error": { "code": code, "message": message } })),
    )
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

/// `sestante` binary: `$BANCHINA_SESTANTE_BIN` wins, else the `sestante`
/// sibling next to the configured `portuale` binary (both ship together),
/// else a PATH lookup.
fn sestante_bin(config: &Config) -> String {
    if let Ok(v) = env::var("BANCHINA_SESTANTE_BIN")
        && !v.is_empty()
    {
        return v;
    }
    let sibling = PathBuf::from(&config.portuale_bin)
        .parent()
        .map(|dir| dir.join("sestante").to_string_lossy().into_owned());
    sibling.unwrap_or_else(|| "sestante".to_owned())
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

/// World file: `$BANCHINA_WORLD_FILE` override (tests) or the host default.
fn world_file() -> PathBuf {
    env::var("BANCHINA_WORLD_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/var/lib/portage/world"))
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
        sestante_bin(&state.config),
        "eix".to_owned(),
        "--json".to_owned(),
        q.to_owned(),
    ];
    let out = match cli::run_read(&argv, READ_TIMEOUT_MS).await {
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
    let argv = vec![
        sestante_bin(&state.config),
        "eix".to_owned(),
        "--json".to_owned(),
        "--exact".to_owned(),
        cp.clone(),
    ];
    let out = match cli::run_read(&argv, READ_TIMEOUT_MS).await {
        Ok(out) => out,
        Err(e) => return cli_spawn_error(e),
    };
    if out.exit != 0 {
        return cli_error("eix_failed", out.exit, &out.stderr);
    }
    match eix::parse_detail(&out.stdout, &cp) {
        Ok(d) => (
            StatusCode::OK,
            Json(serde_json::to_value(d).unwrap_or(Value::Null)),
        ),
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
        sestante_bin(&state.config),
        "eix".to_owned(),
        "--json".to_owned(),
        "--installed".to_owned(),
    ];
    let out = match cli::run_read(&argv, READ_TIMEOUT_MS).await {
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

/// `GET /api/v1/updates?deep=true`: pretend-merge `@world` and serve the
/// parsed entries. `deep=false` drops `-D` from the pinned argv.
async fn updates(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let deep = params.get("deep").is_none_or(|v| v != "false");
    // Pinned argv: `portuale emerge -puDN @world --json` (`deep=false`
    // drops `-D`, the emerge deep flag).
    let flags = if deep { "-puDN" } else { "-puN" };
    let argv = vec![
        state.config.portuale_bin.clone(),
        "emerge".to_owned(),
        flags.to_owned(),
        "@world".to_owned(),
        "--json".to_owned(),
    ];
    let out = match cli::run_read(&argv, READ_TIMEOUT_MS).await {
        Ok(out) => out,
        Err(e) => return cli_spawn_error(e),
    };
    if out.exit != 0 {
        return cli_error("pretend_failed", out.exit, &out.stderr);
    }
    match pretend::parse_entries(&out.stdout) {
        Ok(entries) => (
            StatusCode::OK,
            Json(json!({ "entries": entries, "count": entries.len() })),
        ),
        Err(e) => error(
            "pretend_parse_error",
            format!("cannot parse emerge --json output: {e}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `GET /api/v1/world`: atoms in the world file (blank lines and `#`
/// comments skipped). No state needed; kept as a plain handler.
async fn world() -> (StatusCode, Json<Value>) {
    let path = world_file();
    let content = match std::fs::read_to_string(&path) {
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
// - depclean: `portuale emerge --depclean [--pretend]` (the pretend CLI
//   test runs `--depclean -p`; see `pretend/tests/user_virtuals.rs`).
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
    Json(body): Json<InstallBody>,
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
        if jobs == 0 {
            return error(
                "invalid_jobs",
                "jobs must be >= 1".to_owned(),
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
    Json(body): Json<RemoveBody>,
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
}

/// `POST /api/v1/operations/update { target: "world"|"system"|"<atom>" }`
/// → 202 with `-uDN` over `@world`/`@system`/the atom.
async fn op_update(
    State(state): State<AppState>,
    Json(body): Json<UpdateBody>,
) -> (StatusCode, Json<Value>) {
    let target = match body.target.as_str() {
        "world" => "@world".to_owned(),
        "system" => "@system".to_owned(),
        atom => match validate::validate_atom(atom) {
            Ok(atom) => atom,
            Err(e) => return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY),
        },
    };
    accepted(state.jobs.create(
        "update",
        vec![
            state.config.portuale_bin.clone(),
            "emerge".to_owned(),
            "-uDN".to_owned(),
            target,
        ],
    ))
}

#[derive(Deserialize)]
struct DepcleanBody {
    apply: bool,
}

/// `POST /api/v1/operations/depclean { apply }`: `false` runs pretend
/// inline (200 with the raw output, no job); `true` enqueues the real
/// `--depclean` as a job (202).
async fn op_depclean(
    State(state): State<AppState>,
    Json(body): Json<DepcleanBody>,
) -> (StatusCode, Json<Value>) {
    let bin = state.config.portuale_bin.clone();
    if !body.apply {
        let argv = vec![
            bin,
            "emerge".to_owned(),
            "--depclean".to_owned(),
            "--pretend".to_owned(),
        ];
        let out = match cli::run_read(&argv, READ_TIMEOUT_MS).await {
            Ok(out) => out,
            Err(e) => return cli_spawn_error(e),
        };
        if out.exit != 0 {
            return cli_error("depclean_failed", out.exit, &out.stderr);
        }
        return (StatusCode::OK, Json(json!({ "output": out.stdout })));
    }
    accepted(state.jobs.create(
        "depclean",
        vec![bin, "emerge".to_owned(), "--depclean".to_owned()],
    ))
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
/// `package.keywords`, and `package.mask` onto one tmp file).
fn atomic_edit(path: &std::path::Path, apply: impl FnOnce(&str) -> String) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let current = std::fs::read_to_string(path).unwrap_or_default();
    let tmp = PathBuf::from(format!("{}.banchina-tmp", path.display()));
    std::fs::write(&tmp, apply(&current))
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[derive(Deserialize)]
struct WorldBody {
    add: Option<String>,
    remove: Option<String>,
}

/// `POST /api/v1/config/world { add?, remove? }`: atomic world-file edit
/// recorded as an immediately-`Done` job (still 202, still listed).
async fn config_world(
    State(state): State<AppState>,
    Json(body): Json<WorldBody>,
) -> (StatusCode, Json<Value>) {
    let (add, remove) = match (body.add, body.remove) {
        (None, None) => {
            return error(
                "missing_change",
                "one of add or remove is required".to_owned(),
                StatusCode::UNPROCESSABLE_ENTITY,
            );
        }
        (add, remove) => (add, remove),
    };
    for atom in add.iter().chain(remove.iter()) {
        if let Err(e) = validate::validate_atom(atom) {
            return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY);
        }
    }
    let path = world_file();
    let edit = atomic_edit(&path, |current| {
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

/// Config value files: env override (tests) or the host default.
fn use_file() -> PathBuf {
    env::var("BANCHINA_USE_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/etc/portage/package.use"))
}

fn keywords_file() -> PathBuf {
    env::var("BANCHINA_KEYWORDS_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/etc/portage/package.keywords"))
}

fn mask_file() -> PathBuf {
    env::var("BANCHINA_MASK_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/etc/portage/package.mask"))
}

#[derive(Deserialize)]
struct ConfigValueBody {
    atom: String,
    value: String,
}

/// Append `"<atom> <value>"` to a package.* file (no-op when the exact
/// line exists); never a free rewrite in MVP. Recorded as `Done` (202).
/// The recorded `argv` (`[kind, atom, value]`) is descriptive — file edits
/// spawn no subprocess.
async fn config_append(
    jobs: &JobManager,
    kind: &str,
    path: PathBuf,
    body: ConfigValueBody,
) -> (StatusCode, Json<Value>) {
    if let Err(e) = validate::validate_atom(&body.atom) {
        return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let value = body.value.trim().to_owned();
    if value.is_empty() || value.contains(['\n', '\0']) {
        return error(
            "invalid_value",
            "value must be a single non-empty line".to_owned(),
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }
    let line = format!("{} {value}", body.atom);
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
async fn config_use(
    State(state): State<AppState>,
    Json(body): Json<ConfigValueBody>,
) -> (StatusCode, Json<Value>) {
    config_append(&state.jobs, "config-use", use_file(), body).await
}

/// `POST /api/v1/config/keywords { atom, value }` → 202 (`Done`).
async fn config_keywords(
    State(state): State<AppState>,
    Json(body): Json<ConfigValueBody>,
) -> (StatusCode, Json<Value>) {
    config_append(&state.jobs, "config-keywords", keywords_file(), body).await
}

/// `POST /api/v1/config/mask { atom, value }` → 202 (`Done`).
async fn config_mask(
    State(state): State<AppState>,
    Json(body): Json<ConfigValueBody>,
) -> (StatusCode, Json<Value>) {
    config_append(&state.jobs, "config-mask", mask_file(), body).await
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
/// unknown ids, 409 when already terminal. Kill is SIGKILL (`Child::kill`;
/// no `nix` dependency for SIGTERM) — the observable contract is the
/// `Cancelled` status, not the signal number.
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
            Json(json!({ "id": id, "status": status_name(job.status) })),
        )
    } else {
        missing_job(&id)
    }
}

fn status_name(status: crate::jobs::Status) -> &'static str {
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

//! Rimozione di pacchetti su un client (P64): `--unmerge` e `--depclean`.
//!
//! L'esecuzione parte solo da un'anteprima riuscita: il job vero è l'argv
//! dell'anteprima senza `--pretend`. Serve soprattutto al depclean, che sui
//! client installati con un portuale vecchio non trova i loro pacchetti in
//! `@world` e li toglierebbe.

use std::collections::HashMap;

use askama::Template;
use axum::{
    Form, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};

use crate::{
    AppState,
    clients::Client,
    jobs::{Job, Status},
    remote::{self, Removal},
};

const PREVIEW_KIND: &str = "client-removal-preview";
const RUN_KIND: &str = "client-removal";
/// Oltre questa età l'anteprima va rifatta.
const PREVIEW_MAX_AGE_SECS: u64 = 15 * 60;
const LOG_BYTES: usize = 64 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/clients/{name}/remove", get(page).post(preview))
        .route("/clients/{name}/remove/run", post(run))
}

#[derive(Template)]
#[template(path = "client_removal.html")]
struct Page {
    title: String,
    active: &'static str,
    name: String,
    depclean: bool,
    atoms: String,
    notice: String,
    /// `none`, `running`, `failed` o `done`.
    state: &'static str,
    job: String,
    packages: Vec<String>,
    log: String,
}

impl Page {
    fn new(name: &str, what: Removal, atoms: String) -> Self {
        Self {
            title: crate::i18n::tf("Rimozione su {0}", &[&name]),
            active: "clients",
            name: name.to_owned(),
            depclean: what == Removal::Depclean,
            atoms,
            notice: String::new(),
            state: "none",
            job: String::new(),
            packages: Vec::new(),
            log: String::new(),
        }
    }

    fn respond(self, status: StatusCode) -> Response {
        (status, Html(crate::templates::render_html(self))).into_response()
    }
}

fn unknown_client() -> Response {
    (
        StatusCode::NOT_FOUND,
        Html(format!(
            "<p>{}</p>",
            crate::ansi::escape_html(&crate::i18n::t("Client non trovato."))
        )),
    )
        .into_response()
}

fn read_log(state: &AppState, job: &Job) -> String {
    let bytes = state
        .jobs
        .log_path(&job.id)
        .and_then(|p| std::fs::read(p).ok())
        .unwrap_or_default();
    let from = bytes.len().saturating_sub(LOG_BYTES);
    crate::ansi::strip_ansi(&String::from_utf8_lossy(&bytes[from..])).replace('\r', "")
}

/// I pacchetti che l'anteprima toglierebbe (`would unmerge cat/pn-ver`).
pub fn planned_removals(log: &str) -> Vec<String> {
    log.lines()
        .filter_map(|l| l.trim().strip_prefix("would unmerge "))
        // La riga finale è il conteggio: `would unmerge N package(s)`.
        .filter(|rest| rest.contains('/') && !rest.contains(' '))
        .map(str::to_owned)
        .collect()
}

/// L'anteprima `id`, se è di questo client.
fn preview_job(state: &AppState, name: &str, id: &str) -> Option<Job> {
    state
        .jobs
        .get(id)
        .filter(|j| j.kind == PREVIEW_KIND && j.target_host.as_deref() == Some(name))
}

/// Azione e atomi di un argv di rimozione: gli atomi sono in coda, dopo il
/// flag dell'azione.
fn parse_argv(argv: &[String]) -> Option<(Removal, Vec<String>)> {
    let at = argv
        .iter()
        .position(|a| a == "--unmerge" || a == "--depclean")?;
    let what = Removal::parse(argv[at].trim_start_matches('-'))?;
    Some((what, argv[at + 1..].to_vec()))
}

async fn page(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if state.clients.get(&name).is_none() {
        return unknown_client();
    }
    let what = params
        .get("action")
        .and_then(|a| Removal::parse(a))
        .unwrap_or(Removal::Unmerge);
    let atoms = params.get("atoms").cloned().unwrap_or_default();
    let mut view = Page::new(&name, what, atoms);
    if let Some(id) = params.get("preview").filter(|s| !s.is_empty()) {
        let Some(job) = preview_job(&state, &name, id) else {
            view.notice = crate::i18n::t("Questa anteprima non c'è più: richiedila di nuovo.");
            return view.respond(StatusCode::OK);
        };
        if let Some((what, atoms)) = parse_argv(&job.argv) {
            view.depclean = what == Removal::Depclean;
            view.atoms = atoms.join(" ");
        }
        view.job = job.id.clone();
        view.state = match job.status {
            Status::Done => "done",
            Status::Failed | Status::Cancelled => "failed",
            Status::Queued | Status::Running => "running",
        };
        if job.status.is_terminal() {
            view.log = read_log(&state, &job);
            if view.log.is_empty() {
                view.log = job.error.clone().unwrap_or_default();
            }
        }
        if view.state == "done" {
            view.packages = planned_removals(&view.log);
        }
    }
    view.respond(StatusCode::OK)
}

fn create_job(state: &AppState, client: &Client, kind: &str, argv: Vec<String>) -> String {
    let agent = (client.agent != "default").then(|| client.agent.clone());
    state.jobs.create_remote_with_agent(
        kind,
        argv,
        Some(client.name.clone()),
        None,
        agent,
    )
}

async fn preview(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let Some(client) = state.clients.get(&name) else {
        return unknown_client();
    };
    let Some(what) = form.get("action").and_then(|a| Removal::parse(a)) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let text = form.get("atoms").cloned().unwrap_or_default();
    let atoms: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    let program = crate::api::remote_program(&state);
    match remote::removal_argv(&program, &client, what, &atoms, true) {
        Ok(argv) => {
            let id = create_job(&state, &client, PREVIEW_KIND, argv);
            Redirect::to(&format!("/clients/{name}/remove?preview={id}")).into_response()
        }
        Err(e) => {
            let mut view = Page::new(&name, what, text);
            view.notice = e;
            view.respond(StatusCode::UNPROCESSABLE_ENTITY)
        }
    }
}

/// Perché l'anteprima non autorizza più un'esecuzione, altrimenti l'argv.
fn run_argv(state: &AppState, client: &Client, job: &Job) -> Result<Vec<String>, String> {
    let stale = || crate::i18n::t("L'anteprima è superata: richiedila di nuovo.");
    if job.status != Status::Done || planned_removals(&read_log(state, job)).is_empty() {
        return Err(stale());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if now.saturating_sub(job.created_at) > PREVIEW_MAX_AGE_SECS {
        return Err(stale());
    }
    // Una sola esecuzione per anteprima.
    if state.jobs.list().iter().any(|j| {
        j.kind == RUN_KIND && j.target_host.as_deref() == Some(client.name.as_str()) && j.id > job.id
    }) {
        return Err(stale());
    }
    // Il registro può essere cambiato dopo l'anteprima.
    let (what, atoms) = parse_argv(&job.argv).ok_or_else(stale)?;
    let program = crate::api::remote_program(state);
    let same = remote::removal_argv(&program, client, what, &atoms, true)? == job.argv;
    if !same {
        return Err(stale());
    }
    remote::removal_argv(&program, client, what, &atoms, false)
}

async fn run(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let Some(client) = state.clients.get(&name) else {
        return unknown_client();
    };
    let job = form
        .get("preview")
        .and_then(|id| preview_job(&state, &name, id));
    let argv = match &job {
        Some(job) => run_argv(&state, &client, job),
        None => Err(crate::i18n::t(
            "Questa anteprima non c'è più: richiedila di nuovo.",
        )),
    };
    match argv {
        Ok(argv) => {
            let id = create_job(&state, &client, RUN_KIND, argv);
            Redirect::to(&format!("/queue?job={id}")).into_response()
        }
        Err(e) => {
            let mut view = Page::new(&name, Removal::Unmerge, String::new());
            if let Some((what, atoms)) = job.and_then(|j| parse_argv(&j.argv)) {
                view = Page::new(&name, what, atoms.join(" "));
            }
            view.notice = e;
            view.respond(StatusCode::CONFLICT)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planned_removals_skip_the_count_line() {
        let log = "Remote: h\nwould unmerge dev-libs/alpha-1.2\nwould unmerge 1 package(s)\n";
        assert_eq!(planned_removals(log), ["dev-libs/alpha-1.2"]);
        assert!(planned_removals("would unmerge 0 package(s)\n").is_empty());
    }
}

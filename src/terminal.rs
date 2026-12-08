//! The Terminale page: a raw terminal in the browser on a job that runs on
//! the agent (`attach`), for what needs a keyboard: `dispatch-conf`,
//! `etc-update`, and a root shell when the agent allows one.
//!
//! One WebSocket per terminal, `GET /ws/terminal/{job}`:
//! - browser → ponte: binary frames are keystrokes; a text frame
//!   `{"resize":{"rows":R,"cols":C}}` resizes the terminal;
//! - ponte → browser: text frames `{"start":{rows,cols,screen}}`,
//!   `{"end":"<state>"}`, `{"error":"<code>","message":"…"}`; binary frames
//!   are raw terminal output.
//!
//! Whoever reaches this page gets what the job has (a root shell, for a
//! shell job): the endpoints refuse cross-site requests (`Origin` must be
//! this host), and the agent still decides what may run and who holds the
//! terminal (`busy` for the second one).

use std::collections::HashMap;

use askama::Template;
use axum::{
    Form, Router,
    extract::{
        Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use portuale_agent_proto::{Anchor, JobId};
use serde::Deserialize;
use serde_json::json;

use crate::agent::attach::{AttachEvent, AttachSession, Start};
use crate::agent::viewer::{ViewEvent, ViewSession};
use crate::agent::{AgentError, AgentStatus};
use crate::jobs::Status;
use crate::templates::render_html;
use crate::{AppState, ansi::escape_html};

/// Largest terminal the agent accepts, either way.
const MAX_ROWS: u16 = 200;
const MAX_COLS: u16 = 500;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/shell", get(page))
        .route("/shell/root", post(start_root_shell))
        .route("/shell/run", post(start_program))
        .route("/ws/terminal/{id}", get(websocket))
        .route("/ws/log/{id}", get(log_websocket))
}

/// Does the request come from a page of this host? Browsers always send
/// `Origin` on a WebSocket handshake and on a cross-site form post; a
/// request without one is not a cross-site browser request.
fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let authority = origin
        .to_str()
        .ok()
        .and_then(|o| o.split_once("://"))
        .map(|(_, rest)| rest.trim_end_matches('/'));
    matches!((authority, host), (Some(a), Some(h)) if a == h)
}

fn forbidden() -> Response {
    (
        StatusCode::FORBIDDEN,
        Html(format!(
            "<p class=\"error\">{}</p>",
            crate::i18n::t("Richiesta da un'altra origine rifiutata.")
        )),
    )
        .into_response()
}

struct TermJob {
    id: String,
    label: String,
    selected: bool,
}

#[derive(Template)]
#[template(path = "terminal.html")]
struct TerminalPage {
    title: String,
    active: &'static str,
    agent_up: bool,
    agent_text: String,
    job: String,
    job_label: String,
    jobs: Vec<TermJob>,
    notice: String,
}

async fn page(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    render_page(&state, params.get("job").map_or("", String::as_str), "").await
}

async fn render_page(state: &AppState, selected: &str, notice: &str) -> Html<String> {
    let (agent_up, agent_text) = match state.agent.status().await {
        AgentStatus::Up { .. } => (true, String::new()),
        AgentStatus::NotConfigured => (false, crate::i18n::t("portuale-agent non configurato")),
        AgentStatus::Down(why) => (
            false,
            crate::i18n::tf("portuale-agent non raggiungibile: {0}", &[&why]),
        ),
    };
    let mut jobs = Vec::new();
    let mut job_label = String::new();
    for job in state.jobs.list().into_iter().rev() {
        let attachable = matches!(job.kind.as_str(), "shell" | "interactive")
            || job.agent_job.is_some() && job.status == Status::Running;
        let chosen = job.id == selected;
        if !(attachable && !job.status.is_terminal() || chosen) {
            continue;
        }
        let label = format!(
            "{} · {}",
            job.argv
                .iter()
                .map(|a| a.rsplit('/').next().unwrap_or(a))
                .collect::<Vec<_>>()
                .join(" "),
            crate::api::status_name(job.status)
        );
        if chosen {
            job_label.clone_from(&label);
        }
        jobs.push(TermJob {
            id: job.id,
            label,
            selected: chosen,
        });
    }
    let job = if job_label.is_empty() {
        String::new()
    } else {
        selected.to_owned()
    };
    Html(render_html(TerminalPage {
        title: crate::i18n::t("Terminale"),
        active: "shell",
        agent_up,
        agent_text,
        job,
        job_label,
        jobs,
        notice: notice.to_owned(),
    }))
}

/// A job that needs the agent: refuse to start it anywhere else.
async fn start_interactive(state: &AppState, kind: &str, argv: Vec<String>) -> Response {
    if !matches!(state.agent.route(), Ok(Some(_))) {
        return render_page(
            state,
            "",
            &crate::i18n::t("Serve portuale-agent: non è configurato."),
        )
        .await
        .into_response();
    }
    let id = state.jobs.create(kind, argv);
    Redirect::to(&format!("/shell?job={id}")).into_response()
}

/// `POST /shell/root`: `<PONTE_SHELL_BIN> -l` as a job. The agent admits it
/// only when it runs with `--allow-root-shell`; otherwise the job fails with
/// the agent's reason.
async fn start_root_shell(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !same_origin(&headers) {
        return forbidden();
    }
    start_interactive(
        &state,
        "shell",
        vec![state.config.shell_bin(), "-l".to_owned()],
    )
    .await
}

#[derive(Deserialize)]
struct RunForm {
    program: String,
}

/// `POST /shell/run {program}`: `dispatch-conf` or `etc-update`, through
/// `sestante`, on the agent.
async fn start_program(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<RunForm>,
) -> Response {
    if !same_origin(&headers) {
        return forbidden();
    }
    if !matches!(form.program.as_str(), "dispatch-conf" | "etc-update") {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Html(format!(
                "<p class=\"error\">{}</p>",
                crate::i18n::tf("Programma non ammesso: {0}", &[&escape_html(&form.program)])
            )),
        )
            .into_response();
    }
    start_interactive(
        &state,
        "interactive",
        vec![state.config.sestante_bin.clone(), form.program],
    )
    .await
}

async fn websocket(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !same_origin(&headers) {
        return forbidden();
    }
    ws.on_upgrade(move |socket| session(state, id, socket))
}

async fn send_json(socket: &mut WebSocket, value: serde_json::Value) -> bool {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .is_ok()
}

fn state_name(state: portuale_agent_proto::JobState) -> serde_json::Value {
    serde_json::to_value(state).unwrap_or(serde_json::Value::Null)
}

async fn session(state: AppState, id: String, mut socket: WebSocket) {
    let Some(job) = state.jobs.get(&id) else {
        send_json(
            &mut socket,
            json!({"error": "not_found", "message": "job non trovato"}),
        )
        .await;
        return;
    };
    let Some(agent_job) = job.agent_job.clone() else {
        // Queued, or starting: the page asks again in a moment, unless the
        // job is already over.
        let (code, message) = if job.status.is_terminal() {
            (
                "finished",
                job.error.unwrap_or_else(|| "il job è finito".to_owned()),
            )
        } else {
            ("waiting", "il job non è ancora partito".to_owned())
        };
        send_json(&mut socket, json!({"error": code, "message": message})).await;
        return;
    };
    let Ok(Some(transport)) = state.agent.route() else {
        send_json(
            &mut socket,
            json!({"error": "agent", "message": "agent non configurato"}),
        )
        .await;
        return;
    };
    let (mut term, start) = match AttachSession::open(transport, JobId::new(agent_job)).await {
        Ok(opened) => opened,
        Err(AgentError::Agent(portuale_agent_proto::ProtocolError::Busy)) => {
            send_json(
                &mut socket,
                json!({"error": "busy", "message": "un'altra scheda controlla già questo terminale"}),
            )
            .await;
            return;
        }
        Err(e) => {
            send_json(
                &mut socket,
                json!({"error": "agent", "message": e.user_message()}),
            )
            .await;
            return;
        }
    };
    match start {
        Start::Ended(job_state) => {
            send_json(&mut socket, json!({"end": state_name(job_state)})).await;
            return;
        }
        Start::Screen { rows, cols, screen } => {
            let start = json!({"start": {"rows": rows, "cols": cols, "screen": screen}});
            if !send_json(&mut socket, start).await {
                term.detach().await;
                return;
            }
        }
    }
    loop {
        tokio::select! {
            incoming = socket.recv() => match incoming {
                None | Some(Err(_) | Ok(Message::Close(_))) => break,
                Some(Ok(Message::Binary(bytes))) => {
                    if term.input(&bytes).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    if let Some((rows, cols)) = parse_resize(text.as_str())
                        && term.resize(rows, cols).await.is_err()
                    {
                        break;
                    }
                }
                Some(Ok(_)) => {}
            },
            event = term.next() => match event {
                AttachEvent::Data(bytes) => {
                    if socket.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                AttachEvent::End(job_state) => {
                    send_json(&mut socket, json!({"end": state_name(job_state)})).await;
                    break;
                }
                AttachEvent::Refused(e) => {
                    let why = AgentError::Agent(e).user_message();
                    if !send_json(&mut socket, json!({"warn": why})).await {
                        break;
                    }
                }
                AttachEvent::Closed => {
                    send_json(&mut socket, json!({"error": "agent", "message": "connessione all'agent persa"})).await;
                    break;
                }
            },
        }
    }
    term.detach().await;
}

/// `GET /ws/log/{id}`: a read-only window on a job's output as the agent
/// decodes it (text and colours), for the log viewer. Frames out:
/// `{"frame": <ViewFrame>}`, `{"status": "<state>", "exit": N|null}` when the
/// job's state changes, `{"error": "not_on_agent"|"agent"|"busy", ...}`.
/// Frames in: `{"move": {"anchor": "tail" | {"line": N}, "rows": R}}` and
/// `{"rate": FPS}`. Nothing here can type into the job.
async fn log_websocket(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !same_origin(&headers) {
        return forbidden();
    }
    let rows = params
        .get("rows")
        .and_then(|r| r.parse::<u16>().ok())
        .map_or(40, |r| r.clamp(1, MAX_ROWS));
    ws.on_upgrade(move |socket| log_session(state, id, rows, socket))
}

/// Frame rate while the page is open and visible; the page lowers it.
const LOG_FPS: u16 = 4;

fn parse_anchor(value: &serde_json::Value) -> Option<Anchor> {
    if value.as_str() == Some("tail") {
        return Some(Anchor::Tail);
    }
    value.get("line")?.as_u64().map(Anchor::Line)
}

async fn log_session(state: AppState, id: String, rows: u16, mut socket: WebSocket) {
    let not_on_agent = || json!({"error": "not_on_agent", "message": "il job non gira sull'agent"});
    let Some(job) = state.jobs.get(&id) else {
        send_json(&mut socket, not_on_agent()).await;
        return;
    };
    let (Some(agent_job), Ok(Some(transport))) = (job.agent_job.clone(), state.agent.route())
    else {
        send_json(&mut socket, not_on_agent()).await;
        return;
    };
    let mut view = match ViewSession::open(
        transport,
        JobId::new(agent_job),
        Anchor::Tail,
        rows,
        LOG_FPS,
    )
    .await
    {
        Ok(view) => view,
        // The agent no longer knows the job (retention), or never did.
        Err(AgentError::Agent(portuale_agent_proto::ProtocolError::Invalid)) => {
            send_json(&mut socket, not_on_agent()).await;
            return;
        }
        Err(e) => {
            send_json(
                &mut socket,
                json!({"error": "agent", "message": e.user_message()}),
            )
            .await;
            return;
        }
    };
    let mut seen: Option<(Status, Option<i32>)> = None;
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        tokio::select! {
            incoming = socket.recv() => match incoming {
                None | Some(Err(_) | Ok(Message::Close(_))) => break,
                Some(Ok(Message::Text(text))) => {
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(text.as_str()) else {
                        continue;
                    };
                    if let Some(request) = value.get("move") {
                        let anchor = request.get("anchor").and_then(parse_anchor);
                        let rows = request
                            .get("rows")
                            .and_then(serde_json::Value::as_u64)
                            .map(|r| u16::try_from(r.clamp(1, u64::from(MAX_ROWS))).unwrap_or(MAX_ROWS));
                        if let (Some(anchor), Some(rows)) = (anchor, rows)
                            && view.move_to(anchor, rows).await.is_err()
                        {
                            break;
                        }
                    } else if let Some(fps) = value.get("rate").and_then(serde_json::Value::as_u64) {
                        let fps = u16::try_from(fps.min(u64::from(LOG_FPS))).unwrap_or(LOG_FPS);
                        if view.rate(fps).await.is_err() {
                            break;
                        }
                    }
                }
                Some(Ok(_)) => {}
            },
            event = view.next() => match event {
                ViewEvent::Frame(frame) => {
                    if !send_json(&mut socket, json!({"frame": frame})).await {
                        break;
                    }
                }
                ViewEvent::Refused(e) => {
                    let why = AgentError::Agent(e).user_message();
                    if !send_json(&mut socket, json!({"warn": why})).await {
                        break;
                    }
                }
                ViewEvent::Closed => {
                    send_json(&mut socket, json!({"error": "agent", "message": "connessione all'agent persa"})).await;
                    break;
                }
            },
            _ = tick.tick() => {
                if let Some(job) = state.jobs.get(&id) {
                    let now = Some((job.status, job.exit_code));
                    if now != seen {
                        seen = now;
                        let status = crate::api::status_name(job.status);
                        if !send_json(&mut socket, json!({"status": status, "exit": job.exit_code})).await {
                            break;
                        }
                    }
                }
            }
        }
    }
    view.close().await;
}

/// `{"resize":{"rows":R,"cols":C}}`, clamped to what the agent accepts.
fn parse_resize(text: &str) -> Option<(u16, u16)> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let size = value.get("resize")?;
    let get = |key: &str, max: u16| {
        let n = size.get(key)?.as_u64()?;
        Some(u16::try_from(n.clamp(1, u64::from(max))).unwrap_or(max))
    };
    Some((get("rows", MAX_ROWS)?, get("cols", MAX_COLS)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(origin: Option<&str>, host: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_str(host).unwrap());
        if let Some(o) = origin {
            h.insert(header::ORIGIN, HeaderValue::from_str(o).unwrap());
        }
        h
    }

    #[test]
    fn only_this_host_may_open_a_terminal() {
        assert!(same_origin(&headers(None, "10.0.0.1:8090")));
        assert!(same_origin(&headers(
            Some("http://10.0.0.1:8090"),
            "10.0.0.1:8090"
        )));
        assert!(!same_origin(&headers(
            Some("http://evil.example"),
            "10.0.0.1:8090"
        )));
        assert!(!same_origin(&headers(Some("null"), "10.0.0.1:8090")));
        assert!(!same_origin(&headers(
            Some("http://10.0.0.1:9999"),
            "10.0.0.1:8090"
        )));
    }

    #[test]
    fn resize_is_clamped_and_garbage_ignored() {
        assert_eq!(
            parse_resize(r#"{"resize":{"rows":40,"cols":120}}"#),
            Some((40, 120))
        );
        assert_eq!(
            parse_resize(r#"{"resize":{"rows":0,"cols":99999}}"#),
            Some((1, MAX_COLS))
        );
        assert_eq!(parse_resize(r#"{"resize":{"rows":40}}"#), None);
        assert_eq!(parse_resize("not json"), None);
        assert_eq!(parse_resize(r#"{"other":1}"#), None);
    }
}

//! The terminal WebSocket (`/ws/terminal/{job}`, backlog P40) against a fake
//! agent that implements `attach`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use ponte_daemon::agent::AgentLink;
use ponte_daemon::config::{AgentConfig, Config};
use ponte_daemon::jobs::JobManager;
use ponte_daemon::{AppState, app};
use portuale_agent_proto::{
    JobId, JobInfo, JobState, LogResponse, ProtocolError, Request, Response, base64, decode_json,
    encode_json, read_frame, write_frame,
};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

#[derive(Default)]
struct Fake {
    attached: AtomicBool,
    resizes: Mutex<Vec<(u16, u16)>>,
    typed: Mutex<Vec<Vec<u8>>>,
    detaches: AtomicUsize,
}

fn info(state: JobState) -> JobInfo {
    JobInfo {
        job: JobId::new("j1"),
        state,
        argv: vec![],
        user_extra: None,
        cols: 160,
        rows: 48,
        created_at_ms: 1,
        started_at_ms: None,
        ended_at_ms: None,
        exit: None,
        total_lines: 0,
        last_event: None,
    }
}

async fn serve_one(mut s: tokio::net::UnixStream, fake: Arc<Fake>) {
    let mut mine = false;
    while let Ok(payload) = read_frame(&mut s).await {
        let reply = match decode_json::<Request>(&payload).unwrap() {
            Request::Run(_) => Response::Run {
                job: JobId::new("j1"),
            },
            Request::Get { .. } => Response::Get {
                job: info(JobState::Running),
            },
            Request::Log(l) => Response::Log(LogResponse {
                from_byte: l.from_byte,
                total_bytes: 0,
                data: vec![],
            }),
            Request::SubscribeEvents { .. } => Response::SubscribeEvents,
            Request::List => Response::List { jobs: vec![] },
            Request::Attach { .. } => {
                if fake.attached.swap(true, Ordering::SeqCst) {
                    Response::Error(ProtocolError::Busy)
                } else {
                    mine = true;
                    Response::Attach {
                        rows: 24,
                        cols: 80,
                        screen: "$ ".to_owned(),
                    }
                }
            }
            Request::AttachInput { data } => {
                let bytes = base64::decode(&data).unwrap();
                fake.typed.lock().unwrap().push(bytes);
                // Echo, then the ack.
                let echo = encode_json(&Response::AttachData { data }).unwrap();
                write_frame(&mut s, &echo).await.unwrap();
                Response::Input {
                    job: JobId::new("j1"),
                }
            }
            Request::Resize { job, rows, cols } => {
                fake.resizes.lock().unwrap().push((rows, cols));
                Response::Resize { job, rows, cols }
            }
            Request::Detach => {
                fake.detaches.fetch_add(1, Ordering::SeqCst);
                fake.attached.store(false, Ordering::SeqCst);
                mine = false;
                Response::Detach
            }
            _ => Response::Error(ProtocolError::Invalid),
        };
        let bytes = encode_json(&reply).unwrap();
        if write_frame(&mut s, &bytes).await.is_err() {
            break;
        }
    }
    if mine {
        fake.attached.store(false, Ordering::SeqCst);
    }
}

struct Harness {
    host: String,
    jobs: JobManager,
    fake: Arc<Fake>,
}

async fn harness(tag: &str) -> Harness {
    let dir = std::env::temp_dir().join(format!("ponte-term-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("agent.sock");
    let _ = std::fs::remove_file(&sock);
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let fake = Arc::new(Fake::default());
    let served = fake.clone();
    tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            tokio::spawn(serve_one(s, served.clone()));
        }
    });
    let jobs = JobManager::new(dir.join("jobs"), 1);
    let state = AppState::new(Config::from_env(), jobs.clone()).with_agent(AgentLink::from_config(
        &AgentConfig {
            socket: Some(sock),
            ..AgentConfig::default()
        },
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, app(state)).await.unwrap() });
    Harness { host, jobs, fake }
}

async fn running_shell(h: &Harness) -> String {
    let id = h
        .jobs
        .create("shell", vec!["/bin/bash".into(), "-l".into()]);
    for _ in 0..100 {
        if h.jobs.get(&id).unwrap().agent_job.is_some() {
            return id;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("job never got an agent id");
}

async fn connect(
    h: &Harness,
    id: &str,
    origin: Option<&str>,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio_tungstenite::tungstenite::Error,
> {
    let mut request = format!("ws://{}/ws/terminal/{id}", h.host)
        .into_client_request()
        .unwrap();
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert("origin", origin.parse().unwrap());
    }
    tokio_tungstenite::connect_async(request)
        .await
        .map(|(s, _)| s)
}

async fn next_text(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> serde_json::Value {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("timeout")
            .expect("closed")
            .expect("ws error");
        if let Message::Text(t) = msg {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

#[tokio::test]
async fn keystrokes_output_and_resize_go_through() {
    let h = harness("io").await;
    let id = running_shell(&h).await;
    let mut ws = connect(&h, &id, Some(&format!("http://{}", h.host)))
        .await
        .unwrap();
    let start = next_text(&mut ws).await;
    assert_eq!(start["start"]["screen"], "$ ");
    assert_eq!(
        (
            start["start"]["rows"].as_u64(),
            start["start"]["cols"].as_u64()
        ),
        (Some(24), Some(80))
    );

    ws.send(Message::Binary(b"ls\n".to_vec().into()))
        .await
        .unwrap();
    loop {
        match ws.next().await.unwrap().unwrap() {
            Message::Binary(b) => {
                assert_eq!(&b[..], b"ls\n");
                break;
            }
            Message::Text(_) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    ws.send(Message::Text(r#"{"resize":{"rows":40,"cols":132}}"#.into()))
        .await
        .unwrap();
    for _ in 0..100 {
        if !h.fake.resizes.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(*h.fake.resizes.lock().unwrap(), [(40, 132)]);
    assert_eq!(*h.fake.typed.lock().unwrap(), [b"ls\n".to_vec()]);

    // Closing the page detaches; the job goes on.
    ws.close(None).await.unwrap();
    for _ in 0..100 {
        if h.fake.detaches.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(h.fake.detaches.load(Ordering::SeqCst), 1);
    assert!(!h.jobs.get(&id).unwrap().status.is_terminal());
}

#[tokio::test]
async fn second_terminal_on_the_same_job_is_told_it_is_busy() {
    let h = harness("busy").await;
    let id = running_shell(&h).await;
    let mut first = connect(&h, &id, None).await.unwrap();
    assert!(next_text(&mut first).await.get("start").is_some());
    let mut second = connect(&h, &id, None).await.unwrap();
    let refused = next_text(&mut second).await;
    assert_eq!(refused["error"], "busy");
}

#[tokio::test]
async fn cross_site_page_cannot_open_a_terminal() {
    let h = harness("origin").await;
    let id = running_shell(&h).await;
    let err = connect(&h, &id, Some("http://evil.example"))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, tokio_tungstenite::tungstenite::Error::Http(r) if r.status() == 403),
        "{err:?}"
    );
    assert!(!h.fake.attached.load(Ordering::SeqCst));
}

#[tokio::test]
async fn job_that_has_not_started_or_does_not_exist() {
    let h = harness("missing").await;
    let mut ws = connect(&h, "nope", None).await.unwrap();
    assert_eq!(next_text(&mut ws).await["error"], "not_found");
}

/// Raw `POST`/`GET`: status line code and body, with optional `Origin`.
async fn http(
    h: &Harness,
    method: &str,
    path: &str,
    body: &str,
    origin: Option<&str>,
) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(&h.host).await.unwrap();
    let origin = origin
        .map(|o| format!("Origin: {o}\r\n"))
        .unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n{origin}Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
        h.host,
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, body.to_owned())
}

#[tokio::test]
async fn forms_start_only_known_programs_from_this_site() {
    let h = harness("forms").await;
    let own = format!("http://{}", h.host);

    let (status, _) = http(
        &h,
        "POST",
        "/shell/run",
        "program=dispatch-conf",
        Some("http://evil.example"),
    )
    .await;
    assert_eq!(status, 403);
    let (status, _) = http(&h, "POST", "/shell/root", "", Some("http://evil.example")).await;
    assert_eq!(status, 403);
    assert!(
        h.jobs.list().is_empty(),
        "nothing started by a cross-site post"
    );

    let (status, body) = http(&h, "POST", "/shell/run", "program=rm", Some(&own)).await;
    assert_eq!(status, 422, "{body}");
    assert!(h.jobs.list().is_empty());

    let (status, _) = http(
        &h,
        "POST",
        "/shell/run",
        "program=dispatch-conf",
        Some(&own),
    )
    .await;
    assert_eq!(status, 303);
    let jobs = h.jobs.list();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].kind, "interactive");
    assert!(jobs[0].argv[0].ends_with("sestante") && jobs[0].argv[1] == "dispatch-conf");
}

#[tokio::test]
async fn root_shell_job_runs_the_configured_shell() {
    let h = harness("root").await;
    let own = format!("http://{}", h.host);
    let (status, _) = http(&h, "POST", "/shell/root", "", Some(&own)).await;
    assert_eq!(status, 303);
    let job = h.jobs.list().remove(0);
    assert_eq!(job.kind, "shell");
    assert_eq!(job.argv[1], "-l");
    // The page offers the running shell as a session and as a terminal.
    let id = running_shell_id(&h, &job.id).await;
    let (status, page) = http(&h, "GET", &format!("/shell?job={id}"), "", None).await;
    assert_eq!(status, 200);
    assert!(page.contains(&format!("job=\"{id}\"")), "{page}");
    assert!(page.contains("/shell/root"), "{page}");
    let (_, queue) = http(
        &h,
        "GET",
        &format!("/fragments/queue-job?job={id}"),
        "",
        None,
    )
    .await;
    assert!(
        queue.contains(&format!("href=\"/shell?job={id}\"")),
        "{queue}"
    );
}

async fn running_shell_id(h: &Harness, id: &str) -> String {
    for _ in 0..100 {
        if h.jobs.get(id).unwrap().agent_job.is_some() {
            return id.to_owned();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("shell job never started on the agent");
}

/// Against a real agent started with `--allow-root-shell` (it runs as the
/// calling user in a test): `PONTE_TEST_AGENT_SOCKET=/path PONTE_TEST_SHELL=
/// <EPREFIX>/bin/bash cargo test --test terminal_ws -- --ignored`.
#[tokio::test]
#[ignore = "needs a running portuale-agent --allow-root-shell"]
async fn real_agent_shell_echoes_a_command() {
    use ponte_daemon::agent::attach::{AttachEvent, AttachSession, Start};
    let sock = std::env::var("PONTE_TEST_AGENT_SOCKET").expect("PONTE_TEST_AGENT_SOCKET");
    let shell = std::env::var("PONTE_TEST_SHELL").expect("PONTE_TEST_SHELL");
    let dir = std::env::temp_dir().join(format!("ponte-term-real-{}", std::process::id()));
    let jobs = JobManager::new(dir.join("jobs"), 1);
    let link = Arc::new(AgentLink::from_config(&AgentConfig {
        socket: Some(sock.into()),
        ..AgentConfig::default()
    }));
    jobs.set_agent(link.clone());
    let id = jobs.create("shell", vec![shell, "-l".into()]);
    let mut agent_job = None;
    for _ in 0..100 {
        let job = jobs.get(&id).unwrap();
        if job.status.is_terminal() {
            panic!("shell job ended: {job:?}");
        }
        if let Some(a) = job.agent_job {
            agent_job = Some(a);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let transport = link.route().unwrap().unwrap();
    let (mut term, start) = AttachSession::open(transport, JobId::new(agent_job.unwrap()))
        .await
        .unwrap();
    assert!(matches!(start, Start::Screen { .. }), "{start:?}");
    term.resize(30, 100).await.unwrap();
    term.input(b"echo ponte-$((6*7))\n").await.unwrap();
    let mut seen = Vec::new();
    for _ in 0..100 {
        match tokio::time::timeout(Duration::from_millis(200), term.next()).await {
            Ok(AttachEvent::Data(b)) => seen.extend(b),
            Ok(other) => panic!("{other:?}"),
            Err(_) => {}
        }
        if String::from_utf8_lossy(&seen).contains("ponte-42") {
            break;
        }
    }
    assert!(
        String::from_utf8_lossy(&seen).contains("ponte-42"),
        "{seen:?}"
    );
    term.input(b"exit\n").await.unwrap();
    for _ in 0..100 {
        if jobs.get(&id).unwrap().status.is_terminal() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("shell did not end");
}

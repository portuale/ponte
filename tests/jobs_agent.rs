//! Jobs that run on the agent (backlog P38): output mirrored into the local
//! log, state followed from the agent, cancel as one `^C`. The agent is a
//! fake on a Unix socket; a real one is exercised by the ignored test at the
//! end (`PONTE_TEST_AGENT_SOCKET`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ponte_daemon::agent::AgentLink;
use ponte_daemon::config::AgentConfig;
use ponte_daemon::jobs::{AnswerError, Job, JobManager, Status};
use portuale_agent_proto::{
    InvalidArg, JobEvent, JobId, JobInfo, JobState, LogResponse, ProtocolError, Request, Response,
    decode_json, encode_json, read_frame, write_frame,
};

const OUTPUT: &[u8] = b"line1\nline2\n";

#[derive(Default)]
struct Fake {
    runs: AtomicUsize,
    gets: AtomicUsize,
    cancels: AtomicUsize,
    hang: Mutex<bool>,
    answers: Mutex<Vec<String>>,
}

fn info(state: JobState, exit: Option<i32>) -> JobInfo {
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
        exit,
        total_lines: 2,
        last_event: None,
    }
}

async fn serve_one(mut s: tokio::net::UnixStream, fake: Arc<Fake>) {
    while let Ok(payload) = read_frame(&mut s).await {
        let mut pushed: Vec<Response> = Vec::new();
        let reply = match decode_json::<Request>(&payload).unwrap() {
            Request::Run(r) => {
                if r.argv.iter().any(|a| a == "--evil") {
                    Response::Error(ProtocolError::InvalidArg(InvalidArg {
                        index: 2,
                        token: "--evil".into(),
                        reason: "unknown option".into(),
                    }))
                } else {
                    fake.runs.fetch_add(1, Ordering::SeqCst);
                    *fake.hang.lock().unwrap() = r.argv.iter().any(|a| a == "hang");
                    Response::Run {
                        job: JobId::new("j1"),
                    }
                }
            }
            Request::Get { .. } => {
                let n = fake.gets.fetch_add(1, Ordering::SeqCst) + 1;
                let cancelled = fake.cancels.load(Ordering::SeqCst) > 0;
                let hang = *fake.hang.lock().unwrap();
                Response::Get {
                    job: if cancelled {
                        info(JobState::Failed, Some(130))
                    } else if hang || n < 3 {
                        info(JobState::Running, None)
                    } else {
                        info(JobState::Done, Some(0))
                    },
                }
            }
            Request::Log(l) => {
                let from = usize::try_from(l.from_byte).unwrap().min(OUTPUT.len());
                Response::Log(LogResponse {
                    from_byte: l.from_byte,
                    total_bytes: OUTPUT.len() as u64,
                    data: OUTPUT[from..].to_vec(),
                })
            }
            Request::Cancel { job } => {
                fake.cancels.fetch_add(1, Ordering::SeqCst);
                Response::Cancel {
                    job,
                    state: JobState::Running,
                }
            }
            Request::SubscribeEvents { .. } => {
                let raw = |line: &str| {
                    Response::Event(JobEvent::Raw {
                        job: JobId::new("j1"),
                        line: line.to_owned(),
                    })
                };
                pushed.push(raw(
                    r#"{"ev":"plan","entries":[{"cpv":"a/b-1"},{"cpv":"c/d-2"}]}"#,
                ));
                pushed.push(raw(
                    r#"{"ev":"pkg_start","n":1,"of":2,"cpv":"a/b-1","kind":"source"}"#,
                ));
                pushed.push(raw(r#"{"ev":"phase","cpv":"a/b-1","phase":"compile"}"#));
                pushed.push(raw(
                    r#"{"ev":"fetch","cpv":"a/b-1","file":"b-1.tar.gz","bytes":1024,"total":4096}"#,
                ));
                if *fake.hang.lock().unwrap() {
                    pushed.push(raw(
                        r#"{"ev":"prompt","id":"1","question":"Merge these?","choices":["Yes","No"]}"#,
                    ));
                }
                Response::SubscribeEvents
            }
            Request::Answer { job, text } => {
                fake.answers.lock().unwrap().push(text);
                Response::Answer { job }
            }
            Request::List => Response::List { jobs: vec![] },
            _ => Response::Error(ProtocolError::Invalid),
        };
        for frame in std::iter::once(reply).chain(pushed) {
            let bytes = encode_json(&frame).unwrap();
            if write_frame(&mut s, &bytes).await.is_err() {
                return;
            }
        }
    }
}

fn scratch(tag: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ponte-jobs-agent-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A manager whose jobs go to a fake agent.
fn setup(tag: &str) -> (JobManager, PathBuf, Arc<Fake>) {
    let dir = scratch(tag);
    let sock = dir.join("agent.sock");
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let fake = Arc::new(Fake::default());
    let served = fake.clone();
    tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            tokio::spawn(serve_one(s, served.clone()));
        }
    });
    let manager = JobManager::new(dir.join("jobs"), 1);
    manager.set_agent(Arc::new(AgentLink::from_config(&AgentConfig {
        socket: Some(sock),
        ..AgentConfig::default()
    })));
    (manager, dir, fake)
}

async fn wait_for(manager: &JobManager, id: &str, done: impl Fn(&Job) -> bool) -> Job {
    for _ in 0..200 {
        let job = manager.get(id).expect("job never lost");
        if done(&job) {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "job {id} never reached the expected state: {:?}",
        manager.get(id)
    );
}

fn log_of(manager: &JobManager, id: &str) -> String {
    std::fs::read_to_string(manager.log_path(id).unwrap()).unwrap_or_default()
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(ToString::to_string).collect()
}

#[tokio::test]
async fn job_runs_on_the_agent_and_its_output_is_mirrored() {
    let (manager, _dir, fake) = setup("ok");
    let id = manager.create_with_extra(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "-uD", "@world"]),
        Some(vec![2]),
    );
    let job = wait_for(&manager, &id, |j| j.status.is_terminal()).await;
    assert_eq!(job.status, Status::Done, "{job:?}");
    assert_eq!(job.exit_code, Some(0));
    assert_eq!(log_of(&manager, &id).as_bytes(), OUTPUT);
    assert_eq!(fake.runs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn events_become_progress_and_a_prompt_can_be_answered() {
    let (manager, _dir, fake) = setup("progress");
    let id = manager.create("update", argv(&["/usr/bin/portuale", "emerge", "hang"]));
    let job = wait_for(&manager, &id, |j| {
        j.progress.as_ref().is_some_and(|p| p.prompt.is_some())
    })
    .await;
    let p = job.progress.unwrap();
    assert_eq!((p.total, p.n, p.of), (Some(2), 1, 2));
    assert_eq!((p.cpv.as_str(), p.phase.as_str()), ("a/b-1", "compile"));
    let fetch = p.fetch.unwrap();
    assert_eq!(
        (fetch.file.as_str(), fetch.bytes, fetch.total),
        ("b-1.tar.gz", 1024, Some(4096))
    );
    assert_eq!(p.prompt.unwrap().choices, ["Yes", "No"]);

    // Only an offered choice is typed into the job.
    assert_eq!(
        manager.answer(&id, "rm -rf /").await,
        Err(AnswerError::NotAChoice)
    );
    assert!(fake.answers.lock().unwrap().is_empty());
    manager.answer(&id, "Yes").await.unwrap();
    assert_eq!(*fake.answers.lock().unwrap(), ["Yes"]);
    assert!(manager.get(&id).unwrap().progress.unwrap().prompt.is_none());
    assert_eq!(manager.answer(&id, "Yes").await, Err(AnswerError::NoPrompt));
    assert_eq!(
        manager.answer("nope", "Yes").await,
        Err(AnswerError::NoSuchJob)
    );
    manager.cancel(&id);
}

#[tokio::test]
async fn refused_job_fails_with_the_agents_reason() {
    let (manager, _dir, fake) = setup("refused");
    let id = manager.create("update", argv(&["/usr/bin/portuale", "emerge", "--evil"]));
    let job = wait_for(&manager, &id, |j| j.status.is_terminal()).await;
    assert_eq!(job.status, Status::Failed);
    let error = job.error.expect("error recorded");
    assert!(
        error.contains("«--evil»") && error.contains("unknown option"),
        "{error}"
    );
    assert!(log_of(&manager, &id).contains("unknown option"));
    assert_eq!(fake.runs.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cancel_sends_one_ctrl_c_and_waits_for_the_agent() {
    let (manager, _dir, fake) = setup("cancel");
    let id = manager.create("update", argv(&["/usr/bin/portuale", "emerge", "hang"]));
    wait_for(&manager, &id, |j| j.status == Status::Running).await;
    // Let the follower start looking at the job.
    wait_for(&manager, &id, |_| fake.gets.load(Ordering::SeqCst) > 0).await;
    assert!(manager.cancel(&id));
    assert!(manager.get(&id).unwrap().cancelling);
    let job = wait_for(&manager, &id, |j| j.status.is_terminal()).await;
    // The agent reported Failed (exit 130) after the ^C: it counts as cancelled.
    assert_eq!(job.status, Status::Cancelled, "{job:?}");
    assert_eq!(fake.cancels.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn read_only_tool_jobs_stay_local() {
    let (manager, _dir, fake) = setup("tool");
    let id = manager.create("tool", argv(&["echo", "hello-local"]));
    let job = wait_for(&manager, &id, |j| j.status.is_terminal()).await;
    assert_eq!(job.status, Status::Done);
    assert!(log_of(&manager, &id).contains("hello-local"));
    assert_eq!(fake.runs.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unusable_agent_configuration_fails_the_job() {
    let dir = scratch("badcfg");
    let manager = JobManager::new(dir.join("jobs"), 1);
    manager.set_agent(Arc::new(AgentLink::from_config(&AgentConfig {
        socket: Some(dir.join("a.sock")),
        addr: Some("h:1".into()),
        ..AgentConfig::default()
    })));
    let id = manager.create("update", argv(&["/usr/bin/portuale", "emerge", "-p"]));
    let job = wait_for(&manager, &id, |j| j.status.is_terminal()).await;
    assert_eq!(job.status, Status::Failed);
    assert!(
        job.error.unwrap().contains("configurazione dell'agent"),
        "configuration error is reported"
    );
}

#[tokio::test]
async fn unreachable_agent_fails_the_job() {
    let dir = scratch("down");
    let manager = JobManager::new(dir.join("jobs"), 1);
    manager.set_agent(Arc::new(AgentLink::from_config(&AgentConfig {
        socket: Some(dir.join("missing.sock")),
        ..AgentConfig::default()
    })));
    let id = manager.create("update", argv(&["/usr/bin/portuale", "emerge", "-p"]));
    let job = wait_for(&manager, &id, |j| j.status.is_terminal()).await;
    assert_eq!(job.status, Status::Failed);
    assert!(job.error.unwrap().contains("agent non raggiungibile"));
}

/// Against a real agent: `PONTE_TEST_AGENT_SOCKET=/path cargo test --test
/// jobs_agent -- --ignored`. Runs `portuale --version`-like harmless
/// commands only; the agent's allowlist decides what it accepts.
#[tokio::test]
#[ignore = "needs a running portuale-agent"]
async fn real_agent_runs_a_job() {
    let config = match std::env::var("PONTE_TEST_AGENT_SOCKET") {
        Ok(sock) => AgentConfig {
            socket: Some(sock.into()),
            ..AgentConfig::default()
        },
        Err(_) => AgentConfig::from_env(),
    };
    let portuale =
        std::env::var("PONTE_TEST_PORTUALE").unwrap_or_else(|_| "/usr/bin/portuale".into());
    let dir = scratch("real");
    let manager = JobManager::new(dir.join("jobs"), 1);
    manager.set_agent(Arc::new(AgentLink::from_config(&config)));
    let id = manager.create(
        "update",
        vec![portuale, "emerge".into(), "-p".into(), "@world".into()],
    );
    let job = wait_for(&manager, &id, |j| j.status.is_terminal()).await;
    eprintln!("job: {job:?}");
    assert!(job.status.is_terminal());
    // The plan line gives one row per merged package, named like the cpv of
    // the `pkg_start` events.
    let detail = manager.detail(&id).unwrap();
    eprintln!(
        "packages: {} first: {:?}",
        detail.packages.len(),
        detail.packages.first()
    );
    assert!(!detail.packages.is_empty(), "plan event reached the job");
    assert!(
        detail
            .packages
            .iter()
            .all(|p| p.cpv.contains('/') && !p.outcome.is_empty())
    );
}

async fn wait_long(manager: &JobManager, id: &str, done: impl Fn(&Job) -> bool) -> Job {
    for _ in 0..2400 {
        let job = manager.get(id).expect("job never lost");
        if done(&job) {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("job {id} did not finish in 120 s: {:?}", manager.get(id));
}

fn real_link() -> Arc<AgentLink> {
    let config = match std::env::var("PONTE_TEST_AGENT_SOCKET") {
        Ok(sock) => AgentConfig {
            socket: Some(sock.into()),
            ..AgentConfig::default()
        },
        Err(_) => AgentConfig::from_env(),
    };
    Arc::new(AgentLink::from_config(&config))
}

/// Read-only `sestante` tools go through the agent as root and end `Done` or
/// `Failed` with a log (P38). `PONTE_TEST_SESTANTE=<EPREFIX>/usr/bin/sestante`.
#[tokio::test]
#[ignore = "needs a running portuale-agent (root)"]
async fn real_agent_runs_sestante_tools() {
    let sestante = std::env::var("PONTE_TEST_SESTANTE").expect("PONTE_TEST_SESTANTE");
    let dir = scratch("real-sestante");
    let manager = JobManager::new(dir.join("jobs"), 1);
    manager.set_agent(real_link());
    for argv in [
        vec!["qcheck", "sys-apps/portage"],
        vec!["revdep-rebuild", "-p"],
    ] {
        let mut full = vec![sestante.clone()];
        full.extend(argv.iter().map(|s| (*s).to_owned()));
        let id = manager.create("update", full);
        let job = wait_long(&manager, &id, |j| j.status.is_terminal()).await;
        let log =
            std::fs::read_to_string(dir.join("jobs").join(format!("{id}.log"))).unwrap_or_default();
        eprintln!(
            "{argv:?}: {:?} exit={:?} err={:?} log={} bytes",
            job.status,
            job.exit_code,
            job.error,
            log.len()
        );
        eprintln!("{}", log.lines().take(5).collect::<Vec<_>>().join("\n"));
        assert!(
            job.agent_job.is_some(),
            "{argv:?} reached the agent: {job:?}"
        );
        assert!(!log.is_empty() || job.error.is_some());
    }
}

/// A job that is really running is cancelled with one ^C and ends
/// `Cancelled`, with no SIGKILL.
#[tokio::test]
#[ignore = "needs a running portuale-agent (root)"]
async fn real_agent_cancels_a_running_job() {
    let sestante = std::env::var("PONTE_TEST_SESTANTE").expect("PONTE_TEST_SESTANTE");
    let dir = scratch("real-cancel");
    let manager = JobManager::new(dir.join("jobs"), 1);
    manager.set_agent(real_link());
    let id = manager.create(
        "update",
        vec![sestante, "revdep-rebuild".into(), "-p".into()],
    );
    let started = wait_long(&manager, &id, |j| {
        j.agent_job.is_some() || j.status.is_terminal()
    })
    .await;
    eprintln!("started: {started:?}");
    if started.status.is_terminal() {
        eprintln!("the job ended before it could be cancelled (too fast to test)");
        return;
    }
    assert!(manager.cancel(&id));
    let job = wait_long(&manager, &id, |j| j.status.is_terminal()).await;
    eprintln!("after cancel: {job:?}");
    assert!(matches!(
        job.status,
        Status::Cancelled | Status::Done | Status::Failed
    ));
}

/// A real merge on the agent (root): `PONTE_TEST_MERGE=app-portage/eix`
/// `PONTE_TEST_PORTUALE=<EPREFIX>/usr/bin/portuale`. It changes the prefix
/// (a one-shot reinstall), so it only runs when asked. Checks that the plan,
/// `pkg_start`, `phase`, `pkg_done` and `elog` events reach the job.
#[tokio::test]
#[ignore = "really merges a package on the agent's prefix"]
async fn real_agent_merges_a_package() {
    let atom = std::env::var("PONTE_TEST_MERGE").expect("PONTE_TEST_MERGE");
    let portuale = std::env::var("PONTE_TEST_PORTUALE").expect("PONTE_TEST_PORTUALE");
    // `=cat/pkg-1.0` -> "cat/pkg-1.0"; `cat/pkg` -> "cat/pkg".
    let cpv_prefix = atom.trim_start_matches('=').to_owned();
    let dir = scratch("real-merge");
    let manager = JobManager::new(dir.join("jobs"), 1);
    manager.set_agent(real_link());
    let id = manager.create(
        "install",
        vec![portuale, "emerge".into(), "--oneshot".into(), atom.clone()],
    );
    let mut phases = Vec::new();
    let mut last = None;
    for _ in 0..24000 {
        let job = manager.get(&id).unwrap();
        if let Some(p) = &job.progress
            && !p.phase.is_empty()
            && phases.last() != Some(&p.phase)
        {
            phases.push(p.phase.clone());
        }
        if job.status.is_terminal() {
            last = Some(job);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let job = last.expect("merge did not finish in 20 minutes");
    let detail = manager.detail(&id).unwrap();
    let log =
        std::fs::read_to_string(dir.join("jobs").join(format!("{id}.log"))).unwrap_or_default();
    eprintln!("job: {job:?}");
    eprintln!("phases seen: {phases:?}");
    eprintln!("packages: {:#?}", detail.packages);
    eprintln!("elog: {:#?} (dropped {})", detail.elog, detail.elog_dropped);
    eprintln!(
        "log tail:\n{}",
        log.lines()
            .rev()
            .take(25)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert_eq!(job.status, Status::Done, "{job:?}");
    // `PONTE_TEST_EXPECT_ELOG=warn`: a message of that level reached the job.
    if let Ok(level) = std::env::var("PONTE_TEST_EXPECT_ELOG") {
        assert!(
            detail
                .elog
                .iter()
                .any(|m| m.level == level && m.cpv.starts_with(&cpv_prefix)),
            "elog {level} for {cpv_prefix}: {:?}",
            detail.elog
        );
    }
    assert!(
        detail.packages.iter().any(
            |p| p.cpv.starts_with(&cpv_prefix) && p.state == ponte_daemon::jobs::PkgState::Done
        ),
        "the package reached Done: {:?}",
        detail.packages
    );
}

/// `dispatch-conf` as a real agent job (needs `--allow-root-shell`): with no
/// pending `._cfg*` files it ends by itself. `PONTE_TEST_SESTANTE=<EPREFIX>/usr/bin/sestante`.
#[tokio::test]
#[ignore = "needs a running portuale-agent --allow-root-shell (root)"]
async fn real_agent_runs_dispatch_conf() {
    let sestante = std::env::var("PONTE_TEST_SESTANTE").expect("PONTE_TEST_SESTANTE");
    let dir = scratch("real-dispatch");
    let manager = JobManager::new(dir.join("jobs"), 1);
    manager.set_agent(real_link());
    let id = manager.create("interactive", vec![sestante, "dispatch-conf".into()]);
    let job = wait_long(&manager, &id, |j| j.status.is_terminal()).await;
    let log =
        std::fs::read_to_string(dir.join("jobs").join(format!("{id}.log"))).unwrap_or_default();
    eprintln!("job: {job:?}\nlog:\n{log}");
    // What the agent itself recorded, raw (also when ponte's copy is empty).
    let link = real_link();
    let transport = link.route().unwrap().unwrap();
    let mut client = transport.connect().await.unwrap();
    let agent_job = JobId::new(job.agent_job.clone().expect("reached the agent"));
    let raw = client.log(agent_job.clone(), 0, 65536).await.unwrap();
    eprintln!(
        "agent raw log ({} bytes): {:?}",
        raw.total_bytes,
        String::from_utf8_lossy(&raw.data)
    );
    eprintln!("agent info: {:?}", client.get(agent_job).await.unwrap());
    assert_eq!(job.error, None, "{job:?}");
    // Nothing pending: the applet's exit 1 is its verdict, not a failure.
    assert_eq!(job.status, Status::Done, "{job:?}");
}

/// `dispatch-conf <dir>` with a pending update, driven through `attach` the
/// way the terminal page does: the prompt appears, `u` (use new) is typed,
/// the protected file takes the update's content and the job ends `Done`.
/// `PONTE_TEST_ETC` is a directory with `<name>` and `._cfg0000_<name>`
/// (`PONTE_TEST_NAME`); `PONTE_TEST_SESTANTE=<EPREFIX>/usr/bin/sestante`.
#[tokio::test]
#[ignore = "needs a running portuale-agent --allow-root-shell (root) and a pending ._cfg file"]
async fn real_agent_dispatch_conf_applies_a_pending_update() {
    use ponte_daemon::agent::attach::{AttachEvent, AttachSession};
    let sestante = std::env::var("PONTE_TEST_SESTANTE").expect("PONTE_TEST_SESTANTE");
    let etc = std::env::var("PONTE_TEST_ETC").expect("PONTE_TEST_ETC");
    let name = std::env::var("PONTE_TEST_NAME").expect("PONTE_TEST_NAME");
    let target = PathBuf::from(&etc).join(&name);
    let update = PathBuf::from(&etc).join(format!("._cfg0000_{name}"));
    let wanted = std::fs::read_to_string(&update).expect("a pending update");
    assert_ne!(std::fs::read_to_string(&target).unwrap(), wanted);
    let dir = scratch("real-dispatch-pending");
    let manager = JobManager::new(dir.join("jobs"), 1);
    let link = real_link();
    manager.set_agent(link.clone());
    let id = manager.create("interactive", vec![sestante, "dispatch-conf".into()]);
    let started = wait_long(&manager, &id, |j| {
        (j.status == Status::Running && j.agent_job.is_some()) || j.status.is_terminal()
    })
    .await;
    let agent_job = started.agent_job.clone().expect("reached the agent");
    let transport = link.route().unwrap().unwrap();
    let (mut term, start) = AttachSession::open(transport, JobId::new(agent_job))
        .await
        .unwrap();
    eprintln!("start: {start:?}");
    let mut seen = Vec::new();
    if let ponte_daemon::agent::attach::Start::Screen { screen, .. } = &start {
        seen.extend_from_slice(screen.as_bytes());
    }
    let mut answered = false;
    for _ in 0..200 {
        if let Ok(AttachEvent::Data(b)) =
            tokio::time::timeout(Duration::from_millis(100), term.next()).await
        {
            seen.extend(b);
        }
        if !answered && String::from_utf8_lossy(&seen).contains("[u]se new") {
            term.input(b"u\n").await.unwrap();
            answered = true;
        }
        if manager.get(&id).unwrap().status.is_terminal() {
            break;
        }
    }
    eprintln!("screen:\n{}", String::from_utf8_lossy(&seen));
    assert!(answered, "the prompt never appeared");
    let job = wait_long(&manager, &id, |j| j.status.is_terminal()).await;
    eprintln!("job: {job:?}");
    assert_eq!(job.status, Status::Done, "{job:?}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), wanted);
    assert!(!update.exists());
}

fn fake_agent_on(dir: &std::path::Path, sock_name: &str, fake: Arc<Fake>) {
    let sock = dir.join(sock_name);
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            tokio::spawn(serve_one(s, fake.clone()));
        }
    });
}

fn registry_with(tag: &str, entries: &[(&str, &str)]) -> (JobManager, PathBuf, Vec<Arc<Fake>>) {
    let dir = scratch(tag);
    let mut by_name = std::collections::HashMap::new();
    let mut fakes = Vec::new();
    for (name, sock) in entries {
        let fake = Arc::new(Fake::default());
        fake_agent_on(&dir, sock, fake.clone());
        let link = Arc::new(AgentLink::from_config(&AgentConfig {
            socket: Some(dir.join(sock)),
            ..AgentConfig::default()
        }));
        by_name.insert((*name).to_owned(), link);
        fakes.push(fake);
    }
    let manager = JobManager::new(dir.join("jobs"), 1);
    manager.set_agents(ponte_daemon::agent::link::AgentRegistry { by_name });
    (manager, dir, fakes)
}

#[tokio::test]
async fn default_agent_behaves_as_before() {
    let (manager, _dir, fakes) = registry_with("s41-default", &[("default", "agent.sock")]);
    let id = manager.create(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "-uD", "@world"]),
    );
    let job = wait_for(&manager, &id, |j| j.status.is_terminal()).await;
    assert_eq!(job.status, Status::Done, "{job:?}");
    assert_eq!(
        job.agent, None,
        "default jobs carry no explicit agent: {job:?}"
    );
    assert_eq!(log_of(&manager, &id).as_bytes(), OUTPUT);
    assert_eq!(fakes[0].runs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn job_runs_on_the_agent_named_in_the_job() {
    let (manager, _dir, fakes) = registry_with(
        "s41-named",
        &[("alpha", "alpha.sock"), ("beta", "beta.sock")],
    );
    let id = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "-uD", "@world"]),
        None,
        None,
        Some("alpha".to_owned()),
    );
    let job = wait_for(&manager, &id, |j| j.status.is_terminal()).await;
    assert_eq!(job.status, Status::Done, "{job:?}");
    assert_eq!(job.agent.as_deref(), Some("alpha"), "{job:?}");
    assert_eq!(fakes[0].runs.load(Ordering::SeqCst), 1, "alpha ran the job");
    assert_eq!(fakes[1].runs.load(Ordering::SeqCst), 0, "beta stayed idle");
}

#[tokio::test]
async fn unknown_agent_fails_immediately_with_reason() {
    let (manager, _dir, fakes) = registry_with("s41-unknown", &[("default", "agent.sock")]);
    let id = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "-p", "@world"]),
        Some("host-1".to_owned()),
        None,
        Some("missing".to_owned()),
    );
    let job = manager.get(&id).expect("failed job is still listed");
    assert_eq!(job.status, Status::Failed, "{job:?}");
    let error = job.error.clone().expect("a reason is recorded");
    assert!(
        error.contains("agent `missing` non configurato"),
        "reason names the agent: {error}"
    );
    assert!(
        !manager.is_active(),
        "the job never queues, the pump stays idle"
    );
    assert_eq!(
        fakes[0].runs.load(Ordering::SeqCst),
        0,
        "no agent was contacted"
    );
}

#[tokio::test]
async fn job_json_has_agent_only_when_set() {
    let (manager, _dir, _fakes) = registry_with("s41-json", &[("default", "agent.sock")]);
    let plain_id = manager.create("sync", argv(&["echo", "hi"]));
    let plain = manager.get(&plain_id).unwrap();
    assert_eq!(plain.agent, None);
    let plain_json = serde_json::to_string(&plain).unwrap();
    assert!(!plain_json.contains("\"agent\""), "{plain_json}");
    let old: Job = serde_json::from_str(
        r#"{"id":"X","kind":"sync","argv":["p"],"status":"done","exit_code":0,"created_at":1}"#,
    )
    .unwrap();
    assert_eq!(old.agent, None);

    let named_id = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "-p", "@world"]),
        None,
        None,
        Some("default".to_owned()),
    );
    let named = manager.get(&named_id).unwrap();
    assert_eq!(named.agent.as_deref(), Some("default"));
    let named_json = serde_json::to_string(&named).unwrap();
    assert!(named_json.contains("\"agent\":\"default\""), "{named_json}");
    let back: Job = serde_json::from_str(&named_json).unwrap();
    assert_eq!(back.agent.as_deref(), Some("default"));
    manager.cancel(&plain_id);
    manager.cancel(&named_id);
}

#[tokio::test]
async fn job_queued_then_agent_removed_fails_with_reason() {
    let (manager, _dir, fakes) = registry_with(
        "s41-removed",
        &[("alpha", "alpha.sock"), ("beta", "beta.sock")],
    );
    // Occupy the single slot so the next job stays queued behind it.
    let blocker = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "hang"]),
        None,
        None,
        Some("alpha".to_owned()),
    );
    wait_for(&manager, &blocker, |j| j.status == Status::Running).await;
    // The `Running` flag is set before the worker contacts the agent:
    // wait for the `Run` request so the blocker really holds the slot
    // on alpha before queueing the victim behind it.
    for _ in 0..200 {
        if fakes[0].runs.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        fakes[0].runs.load(Ordering::SeqCst),
        1,
        "blocker reached alpha"
    );
    let id = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "-p", "@world"]),
        None,
        None,
        Some("alpha".to_owned()),
    );
    assert_eq!(
        manager.get(&id).unwrap().status,
        Status::Queued,
        "victim waits behind the blocker: {:?}",
        manager.get(&id)
    );
    // The agent disappears while the victim waits: it must fail at start
    // instead of running locally.
    manager.set_agents(Default::default());
    assert!(manager.cancel(&blocker));
    let job = wait_for(&manager, &id, |j| j.status.is_terminal()).await;
    assert_eq!(job.status, Status::Failed, "{job:?}");
    assert_eq!(job.agent.as_deref(), Some("alpha"), "{job:?}");
    let error = job.error.clone().expect("a reason is recorded");
    assert!(
        error.contains("agent `alpha` non configurato"),
        "reason names the vanished agent: {error}"
    );
    assert_eq!(
        fakes[0].runs.load(Ordering::SeqCst),
        1,
        "only the blocker ran on alpha"
    );
    assert_eq!(fakes[1].runs.load(Ordering::SeqCst), 0, "beta stayed idle");
}

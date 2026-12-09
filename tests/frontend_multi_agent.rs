//! Interfaccia multi-agent (S43): elenco unificato, dock, sidebar.
//!
//! Con un solo agent l'HTML non cambia (nessun nome mostrato); con due o
//! piu` agent la coda e il dock mostrano il nome accanto al job, la sidebar
//! una riga per agent e il lotto una riga per host con l'agent.

#![allow(clippy::await_holding_lock)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use ponte_daemon::clients::Client;
use ponte_daemon::config::Config;
use ponte_daemon::jobs::{JobManager, Status};
use ponte_daemon::{AppState, app};
use portuale_agent_proto::{
    JobId, JobInfo, JobState, LogResponse, Request, Response, decode_json, encode_json, read_frame,
    write_frame,
};

static ENV_LOCK: Mutex<()> = Mutex::new(());

const KEYS: &[&str] = &[
    "PONTE_LISTEN",
    "PONTE_PORTUALE_BIN",
    "PONTE_SESTANTE_BIN",
    "PONTE_MAX_JOBS",
    "PONTE_JOB_DIR",
    "PONTE_EIX_CACHE",
    "PONTE_WORLD_FILE",
    "PONTE_USE_FILE",
    "PONTE_KEYWORDS_FILE",
    "PONTE_MASK_FILE",
    "PONTE_UNMASK_FILE",
    "PONTE_MAKE_CONF",
    "PONTE_MAKE_PROFILE",
    "PONTE_CLIENTS_FILE",
    "PONTE_STATE_DIR",
    "PONTE_AGENT_SOCKET",
    "PONTE_AGENT_ADDR",
    "PONTE_AGENT_CA",
    "PONTE_AGENT_CERT",
    "PONTE_AGENT_KEY",
    "PONTE_AGENT_SERVER_NAME",
    "PONTE_AGENTS",
    "PONTE_AGENT_ALPHA_SOCKET",
    "PONTE_AGENT_BETA_SOCKET",
];

struct TestApp {
    base: String,
    jobs: JobManager,
    state: AppState,
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<String>)>,
}

impl Drop for TestApp {
    fn drop(&mut self) {
        // SAFETY: the lock is still held during drop.
        unsafe {
            for (k, v) in self.saved.drain(..) {
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
            }
        }
    }
}

fn write_exec(path: &PathBuf, body: &str) {
    std::fs::write(path, body).expect("write stub");
    let mut perms = std::fs::metadata(path).expect("meta").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).expect("chmod");
}

/// Fake agent with a `block` flag (argv containing `block` blocks it);
/// `List` answers empty so the sidebar probe sees `Up`.
struct Fake {
    runs: AtomicUsize,
    gets: AtomicUsize,
    cancels: AtomicUsize,
    block: Mutex<bool>,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            runs: AtomicUsize::new(0),
            gets: AtomicUsize::new(0),
            cancels: AtomicUsize::new(0),
            block: Mutex::new(false),
        }
    }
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
        total_lines: 0,
        last_event: None,
    }
}

async fn serve_one(mut s: tokio::net::UnixStream, fake: Arc<Fake>) {
    while let Ok(payload) = read_frame(&mut s).await {
        let reply = match decode_json::<Request>(&payload).unwrap() {
            Request::Run(r) => {
                fake.runs.fetch_add(1, Ordering::SeqCst);
                *fake.block.lock().unwrap() = r.argv.iter().any(|a| a == "block");
                Response::Run {
                    job: JobId::new("j1"),
                }
            }
            Request::Get { .. } => {
                let n = fake.gets.fetch_add(1, Ordering::SeqCst) + 1;
                let cancelled = fake.cancels.load(Ordering::SeqCst) > 0;
                let blocked = *fake.block.lock().unwrap();
                Response::Get {
                    job: if cancelled {
                        info(JobState::Failed, Some(130))
                    } else if blocked || n < 3 {
                        info(JobState::Running, None)
                    } else {
                        info(JobState::Done, Some(0))
                    },
                }
            }
            Request::Log(l) => Response::Log(LogResponse {
                from_byte: l.from_byte,
                total_bytes: 0,
                data: vec![],
            }),
            Request::Cancel { job } => {
                fake.cancels.fetch_add(1, Ordering::SeqCst);
                Response::Cancel {
                    job,
                    state: JobState::Running,
                }
            }
            Request::SubscribeEvents { .. } => Response::SubscribeEvents,
            Request::List => Response::List { jobs: vec![] },
            _ => Response::SubscribeEvents,
        };
        let bytes = encode_json(&reply).unwrap();
        if write_frame(&mut s, &bytes).await.is_err() {
            return;
        }
    }
}

async fn setup_base() -> TestApp {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-multi-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let stub = dir.join("portuale");
    write_exec(&stub, "#!/bin/sh\nexit 0\n");
    // SAFETY: env is locked for the whole test body via the guard.
    unsafe {
        for k in KEYS {
            std::env::remove_var(k);
        }
        std::env::set_var("PONTE_JOB_DIR", dir.join("jobs").to_str().unwrap());
        std::env::set_var(
            "PONTE_CLIENTS_FILE",
            dir.join("clients.json").to_str().unwrap(),
        );
        std::env::set_var("PONTE_PORTUALE_BIN", stub.to_str().unwrap());
    }
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let state = AppState::new(config, jobs.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = state.clone();
    tokio::spawn(async move {
        axum::serve(listener, app(served)).await.unwrap();
    });
    TestApp {
        base: format!("http://{addr}"),
        jobs,
        state,
        _lock: lock,
        saved,
    }
}

/// Two configured agents without servers (dummy sockets): jobs fail fast
/// but keep their agent names; the sidebar shows `Down` rows. The agents
/// come from the `PONTE_AGENTS` environment through `AppState::new` (the
/// production path), never from `set_agents`.
async fn setup_two_dummy() -> TestApp {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-multi-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let stub = dir.join("portuale");
    write_exec(&stub, "#!/bin/sh\nexit 0\n");
    // SAFETY: env is locked for the whole test body via the guard.
    unsafe {
        for k in KEYS {
            std::env::remove_var(k);
        }
        std::env::set_var("PONTE_JOB_DIR", dir.join("jobs").to_str().unwrap());
        std::env::set_var(
            "PONTE_CLIENTS_FILE",
            dir.join("clients.json").to_str().unwrap(),
        );
        std::env::set_var("PONTE_PORTUALE_BIN", stub.to_str().unwrap());
        std::env::set_var("PONTE_AGENTS", "alpha,beta");
        std::env::set_var(
            "PONTE_AGENT_ALPHA_SOCKET",
            dir.join("alpha.sock").to_str().unwrap(),
        );
        std::env::set_var(
            "PONTE_AGENT_BETA_SOCKET",
            dir.join("beta.sock").to_str().unwrap(),
        );
    }
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let state = AppState::new(config, jobs.clone());
    assert_eq!(
        state.agent_names(),
        vec!["alpha".to_owned(), "beta".to_owned()],
        "AppState::new registers PONTE_AGENTS"
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = state.clone();
    tokio::spawn(async move {
        axum::serve(listener, app(served)).await.unwrap();
    });
    TestApp {
        base: format!("http://{addr}"),
        jobs,
        state,
        _lock: lock,
        saved,
    }
}

/// One named agent without a server (`PONTE_AGENTS=alpha`, dummy socket):
/// jobs fail fast but keep their agent name; the sidebar must probe the
/// configured `alpha` link instead of reporting «non configurato».
async fn setup_single_dummy() -> TestApp {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-multi-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let stub = dir.join("portuale");
    write_exec(&stub, "#!/bin/sh\nexit 0\n");
    // SAFETY: env is locked for the whole test body via the guard.
    unsafe {
        for k in KEYS {
            std::env::remove_var(k);
        }
        std::env::set_var("PONTE_JOB_DIR", dir.join("jobs").to_str().unwrap());
        std::env::set_var(
            "PONTE_CLIENTS_FILE",
            dir.join("clients.json").to_str().unwrap(),
        );
        std::env::set_var("PONTE_PORTUALE_BIN", stub.to_str().unwrap());
        std::env::set_var("PONTE_AGENTS", "alpha");
        std::env::set_var(
            "PONTE_AGENT_ALPHA_SOCKET",
            dir.join("alpha.sock").to_str().unwrap(),
        );
    }
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let state = AppState::new(config, jobs.clone());
    assert_eq!(
        state.agent_names(),
        vec!["alpha".to_owned()],
        "AppState::new registers the single PONTE_AGENTS entry"
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = state.clone();
    tokio::spawn(async move {
        axum::serve(listener, app(served)).await.unwrap();
    });
    TestApp {
        base: format!("http://{addr}"),
        jobs,
        state,
        _lock: lock,
        saved,
    }
}

/// Invalid `PONTE_AGENTS` (a listed agent without endpoint):
/// `AppState::new` keeps the single `default` entry instead of panicking
/// (production fallback, S43 giro 4).
async fn setup_invalid_agents() -> TestApp {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-multi-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let stub = dir.join("portuale");
    write_exec(&stub, "#!/bin/sh\nexit 0\n");
    // SAFETY: env is locked for the whole test body via the guard.
    unsafe {
        for k in KEYS {
            std::env::remove_var(k);
        }
        std::env::set_var("PONTE_JOB_DIR", dir.join("jobs").to_str().unwrap());
        std::env::set_var(
            "PONTE_CLIENTS_FILE",
            dir.join("clients.json").to_str().unwrap(),
        );
        std::env::set_var("PONTE_PORTUALE_BIN", stub.to_str().unwrap());
        // Listed but without `PONTE_AGENT_ALPHA_SOCKET/ADDR`: the registry
        // fails, the daemon falls back to the single default agent.
        std::env::set_var("PONTE_AGENTS", "alpha");
    }
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let state = AppState::new(config, jobs.clone());
    assert!(
        state.agent_names().is_empty(),
        "invalid list falls back to no configured agent: {:?}",
        state.agent_names()
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = state.clone();
    tokio::spawn(async move {
        axum::serve(listener, app(served)).await.unwrap();
    });
    TestApp {
        base: format!("http://{addr}"),
        jobs,
        state,
        _lock: lock,
        saved,
    }
}

async fn setup_two_blocking() -> (TestApp, Vec<Arc<Fake>>) {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-multi-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let stub = dir.join("portuale");
    write_exec(&stub, "#!/bin/sh\nexit 0\n");
    let mut fakes = Vec::new();
    let mut listeners = Vec::new();
    for name in ["alpha", "beta"] {
        let fake = Arc::new(Fake::default());
        let sock = dir.join(format!("{name}.sock"));
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        listeners.push((listener, fake.clone()));
        fakes.push(fake);
    }
    // SAFETY: env is locked for the whole test body via the guard.
    unsafe {
        for k in KEYS {
            std::env::remove_var(k);
        }
        std::env::set_var("PONTE_JOB_DIR", dir.join("jobs").to_str().unwrap());
        std::env::set_var(
            "PONTE_CLIENTS_FILE",
            dir.join("clients.json").to_str().unwrap(),
        );
        std::env::set_var("PONTE_PORTUALE_BIN", stub.to_str().unwrap());
        std::env::set_var("PONTE_AGENTS", "alpha,beta");
        std::env::set_var(
            "PONTE_AGENT_ALPHA_SOCKET",
            dir.join("alpha.sock").to_str().unwrap(),
        );
        std::env::set_var(
            "PONTE_AGENT_BETA_SOCKET",
            dir.join("beta.sock").to_str().unwrap(),
        );
    }
    for (listener, fake) in listeners {
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(serve_one(s, fake.clone()));
            }
        });
    }
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let state = AppState::new(config, jobs.clone());
    assert_eq!(
        state.agent_names(),
        vec!["alpha".to_owned(), "beta".to_owned()],
        "AppState::new registers PONTE_AGENTS"
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = state.clone();
    tokio::spawn(async move {
        axum::serve(listener, app(served)).await.unwrap();
    });
    (
        TestApp {
            base: format!("http://{addr}"),
            jobs,
            state,
            _lock: lock,
            saved,
        },
        fakes,
    )
}

/// One blocking agent on the legacy `default` name (`PONTE_AGENT_SOCKET`):
/// a `block` job stays `Running` until released, so the dock and the list
/// render their running sections with a single agent configured.
async fn setup_one_blocking() -> (TestApp, Arc<Fake>) {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-multi-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let stub = dir.join("portuale");
    write_exec(&stub, "#!/bin/sh\nexit 0\n");
    let fake = Arc::new(Fake::default());
    let sock = dir.join("default.sock");
    let agent_listener = tokio::net::UnixListener::bind(&sock).unwrap();
    // SAFETY: env is locked for the whole test body via the guard.
    unsafe {
        for k in KEYS {
            std::env::remove_var(k);
        }
        std::env::set_var("PONTE_JOB_DIR", dir.join("jobs").to_str().unwrap());
        std::env::set_var(
            "PONTE_CLIENTS_FILE",
            dir.join("clients.json").to_str().unwrap(),
        );
        std::env::set_var("PONTE_PORTUALE_BIN", stub.to_str().unwrap());
        std::env::set_var("PONTE_AGENT_SOCKET", sock.to_str().unwrap());
    }
    let served_fake = fake.clone();
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = agent_listener.accept().await else {
                return;
            };
            tokio::spawn(serve_one(s, served_fake.clone()));
        }
    });
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let state = AppState::new(config, jobs.clone());
    assert_eq!(
        state.agent_names(),
        vec!["default".to_owned()],
        "legacy socket registers the single default agent"
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = state.clone();
    tokio::spawn(async move {
        axum::serve(listener, app(served)).await.unwrap();
    });
    (
        TestApp {
            base: format!("http://{addr}"),
            jobs,
            state,
            _lock: lock,
            saved,
        },
        fake,
    )
}

/// Mixed `default` + named agent, both blocking: `PONTE_AGENT_SOCKET`
/// plus `PONTE_AGENTS=alpha`. The queue, the dock and the batch page must
/// name the `default` lane `default` when more than one agent is
/// configured (S43 giro 5, difetto 2); the scheduler lane does not change
/// (`Job.agent` of a `default` job stays `None`).
async fn setup_mixed_blocking() -> (TestApp, Vec<Arc<Fake>>) {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-multi-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let stub = dir.join("portuale");
    write_exec(&stub, "#!/bin/sh\nexit 0\n");
    let default_fake = Arc::new(Fake::default());
    let alpha_fake = Arc::new(Fake::default());
    let default_sock = dir.join("default.sock");
    let alpha_sock = dir.join("alpha.sock");
    let default_listener = tokio::net::UnixListener::bind(&default_sock).unwrap();
    let alpha_listener = tokio::net::UnixListener::bind(&alpha_sock).unwrap();
    // SAFETY: env is locked for the whole test body via the guard.
    unsafe {
        for k in KEYS {
            std::env::remove_var(k);
        }
        std::env::set_var("PONTE_JOB_DIR", dir.join("jobs").to_str().unwrap());
        std::env::set_var(
            "PONTE_CLIENTS_FILE",
            dir.join("clients.json").to_str().unwrap(),
        );
        std::env::set_var("PONTE_PORTUALE_BIN", stub.to_str().unwrap());
        std::env::set_var("PONTE_AGENT_SOCKET", default_sock.to_str().unwrap());
        std::env::set_var("PONTE_AGENTS", "alpha");
        std::env::set_var("PONTE_AGENT_ALPHA_SOCKET", alpha_sock.to_str().unwrap());
    }
    for (listener, fake) in [
        (default_listener, default_fake.clone()),
        (alpha_listener, alpha_fake.clone()),
    ] {
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(serve_one(s, fake.clone()));
            }
        });
    }
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let state = AppState::new(config, jobs.clone());
    assert_eq!(
        state.agent_names(),
        vec!["alpha".to_owned(), "default".to_owned()],
        "mixed setup registers default and alpha"
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = state.clone();
    tokio::spawn(async move {
        axum::serve(listener, app(served)).await.unwrap();
    });
    (
        TestApp {
            base: format!("http://{addr}"),
            jobs,
            state,
            _lock: lock,
            saved,
        },
        vec![default_fake, alpha_fake],
    )
}

struct Resp {
    status: u16,
    body: String,
}

async fn get(base: &str, path: &str) -> Resp {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let host = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut raw))
        .await
        .expect("read timeout")
        .unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("head/body");
    let status = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    Resp {
        status,
        body: body.to_owned(),
    }
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(ToString::to_string).collect()
}

async fn wait_terminal(jobs: &JobManager, id: &str) -> Status {
    for _ in 0..200 {
        let job = jobs.get(id).expect("job never lost");
        if job.status.is_terminal() {
            return job.status;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("job {id} never finished: {:?}", jobs.get(id));
}

async fn wait_status(jobs: &JobManager, id: &str, want: Status) {
    for _ in 0..200 {
        if jobs.get(id).expect("job never lost").status == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("job {id} never became {want:?}: {:?}", jobs.get(id));
}

async fn wait_runs(fake: &Arc<Fake>, n: usize) {
    for _ in 0..200 {
        if fake.runs.load(Ordering::SeqCst) >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("fake never reached {n} runs");
}

fn client_named(name: &str, agent: &str) -> Client {
    Client {
        name: name.to_owned(),
        agent: agent.to_owned(),
        host: format!("{name}.example.lan"),
        user: None,
        port: None,
        key_file: None,
        strict_host_key: None,
        root: None,
        etc_portage: None,
        vdb: None,
        edb: None,
        portuale_dir: None,
        ssh_args: None,
        portuale_binary: None,
        timeout: None,
        max_clock_skew: None,
        require_ledger_match: false,
        note: None,
        last_check: None,
    }
}

#[tokio::test]
async fn single_agent_html_unchanged() {
    // Phase 1: legacy `default` agent, finished jobs show no name.
    {
        let t = setup_base().await;
        // A job on `default` plus a plain local job: with one agent neither
        // shows a name.
        let named = t.jobs.create_remote_with_agent(
            "update",
            argv(&["echo", "hi-default"]),
            None,
            None,
            Some("default".to_owned()),
        );
        let plain = t.jobs.create("sync", argv(&["echo", "hi-plain"]));
        wait_terminal(&t.jobs, &named).await;
        wait_terminal(&t.jobs, &plain).await;
        let list = get(&t.base, "/fragments/queue-list").await;
        assert_eq!(list.status, 200, "{}", list.body);
        assert!(
            list.body.contains("hi-default"),
            "named job listed: {}",
            list.body
        );
        assert!(
            list.body.contains("hi-plain"),
            "local job listed: {}",
            list.body
        );
        assert!(
            !list.body.contains("ops-agent"),
            "single agent shows no name: {}",
            list.body
        );
        let dock = get(&t.base, "/fragments/queue-dock").await;
        assert_eq!(dock.status, 200, "{}", dock.body);
        assert!(
            !dock.body.contains("dock-agent"),
            "single agent dock shows no name: {}",
            dock.body
        );
        let side = get(&t.base, "/fragments/sidebar-status").await;
        assert_eq!(side.status, 200, "{}", side.body);
        assert_eq!(
            side.body.matches("status-line").count(),
            1,
            "single agent has one status row: {}",
            side.body
        );
        assert!(
            !side.body.contains("alpha") && !side.body.contains("beta"),
            "no other agent names: {}",
            side.body
        );
        assert!(
            !side.body.contains("default:"),
            "single row has no agent prefix: {}",
            side.body
        );
    }
    // Phase 2: one `default` agent with a job still running: the dock and
    // the list render their running sections, yet still show no agent
    // name (without the single-agent gate both would name `default`).
    {
        let (t, fake) = setup_one_blocking().await;
        let running = t.jobs.create_remote_with_agent(
            "update",
            argv(&["/usr/bin/portuale", "emerge", "block"]),
            None,
            None,
            Some("default".to_owned()),
        );
        wait_status(&t.jobs, &running, Status::Running).await;
        wait_runs(&fake, 1).await;
        let list = get(&t.base, "/fragments/queue-list").await;
        assert_eq!(list.status, 200, "{}", list.body);
        assert!(
            list.body.contains("block"),
            "running job listed: {}",
            list.body
        );
        assert!(
            !list.body.contains("ops-agent"),
            "single agent shows no name while running: {}",
            list.body
        );
        let dock = get(&t.base, "/fragments/queue-dock").await;
        assert_eq!(dock.status, 200, "{}", dock.body);
        assert!(
            dock.body.contains("In esecuzione"),
            "dock shows the running job: {}",
            dock.body
        );
        assert!(
            !dock.body.contains("dock-agent"),
            "single agent dock shows no name while running: {}",
            dock.body
        );
        let side = get(&t.base, "/fragments/sidebar-status").await;
        assert_eq!(side.status, 200, "{}", side.body);
        assert_eq!(
            side.body.matches("status-line").count(),
            1,
            "single agent has one status row while running: {}",
            side.body
        );
        assert!(
            !side.body.contains("default:"),
            "single row has no agent prefix while running: {}",
            side.body
        );
        assert!(
            side.body.contains("raggiungibile"),
            "single agent is reachable: {}",
            side.body
        );
        assert!(
            !side.body.contains("non raggiungibile"),
            "single agent is Up, not Down: {}",
            side.body
        );
        // Release so the background worker can settle.
        *fake.block.lock().unwrap() = false;
        wait_terminal(&t.jobs, &running).await;
    }
    // Phase 3: a single non-default agent (`PONTE_AGENTS=alpha`): the
    // sidebar follows the only configured link instead of reporting
    // «non configurato», still as one row without a name prefix.
    // `state.agent` stays the unconfigured `default` link on purpose, so
    // the terminal gate and the `default` lane agree on it.
    {
        let t = setup_single_dummy().await;
        assert_eq!(
            t.state.agent_names(),
            vec!["alpha".to_owned()],
            "single named agent registered"
        );
        let snapshot = t.state.agent_snapshot();
        assert_eq!(
            snapshot.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(),
            vec!["alpha".to_owned()],
            "snapshot holds the single named agent"
        );
        assert!(
            matches!(t.state.agent.route(), Ok(None)),
            "`state.agent` stays the unconfigured default link"
        );
        let preview = vec![
            "/p".to_owned(),
            "emerge".to_owned(),
            "-puDN".to_owned(),
            "@world".to_owned(),
            "--json".to_owned(),
        ];
        assert_eq!(
            t.state.for_agent_parity(preview.clone()),
            preview,
            "no parity flag without a default agent"
        );
        let side = get(&t.base, "/fragments/sidebar-status").await;
        assert_eq!(side.status, 200, "{}", side.body);
        assert_eq!(
            side.body.matches("status-line").count(),
            1,
            "single named agent has one status row: {}",
            side.body
        );
        assert!(
            !side.body.contains("non configurato"),
            "sidebar probes the configured agent: {}",
            side.body
        );
        assert!(
            side.body.contains("non raggiungibile"),
            "dummy socket is down: {}",
            side.body
        );
        assert!(
            !side.body.contains("alpha:"),
            "single row has no agent prefix: {}",
            side.body
        );
    }
    // Phase 4: an invalid `PONTE_AGENTS` list falls back to the single
    // default agent instead of panicking: no configured agent, no names.
    {
        let t = setup_invalid_agents().await;
        let list = get(&t.base, "/fragments/queue-list").await;
        assert_eq!(list.status, 200, "{}", list.body);
        assert!(
            !list.body.contains("ops-agent"),
            "fallback shows no agent name: {}",
            list.body
        );
        let dock = get(&t.base, "/fragments/queue-dock").await;
        assert_eq!(dock.status, 200, "{}", dock.body);
        assert!(
            !dock.body.contains("dock-agent"),
            "fallback dock shows no agent name: {}",
            dock.body
        );
        let side = get(&t.base, "/fragments/sidebar-status").await;
        assert_eq!(side.status, 200, "{}", side.body);
        assert_eq!(
            side.body.matches("status-line").count(),
            1,
            "fallback has one status row: {}",
            side.body
        );
        assert!(
            side.body.contains("non configurato"),
            "fallback probes the unconfigured default: {}",
            side.body
        );
        assert!(
            !side.body.contains("alpha:"),
            "fallback row has no agent prefix: {}",
            side.body
        );
    }
}

#[tokio::test]
async fn queue_shows_agent_name_when_several() {
    // Scoped: `TestApp` holds `ENV_LOCK` until drop, so the first setup
    // must end before `setup_mixed_blocking()` below locks it again.
    {
        let (t, fakes) = setup_two_blocking().await;
        let a = t.jobs.create_remote_with_agent(
            "update",
            argv(&["/usr/bin/portuale", "emerge", "-p", "@world"]),
            None,
            None,
            Some("alpha".to_owned()),
        );
        let b = t.jobs.create_remote_with_agent(
            "update",
            argv(&["/usr/bin/portuale", "emerge", "-p", "@world"]),
            None,
            None,
            Some("beta".to_owned()),
        );
        wait_terminal(&t.jobs, &a).await;
        wait_terminal(&t.jobs, &b).await;
        assert_eq!(fakes[0].runs.load(Ordering::SeqCst), 1, "alpha ran its job");
        assert_eq!(fakes[1].runs.load(Ordering::SeqCst), 1, "beta ran its job");
        let list = get(&t.base, "/fragments/queue-list").await;
        assert_eq!(list.status, 200, "{}", list.body);
        assert!(
            list.body.contains("<span class=\"ops-agent\">alpha</span>"),
            "alpha shown with marker: {}",
            list.body
        );
        assert!(
            list.body.contains("<span class=\"ops-agent\">beta</span>"),
            "beta shown with marker: {}",
            list.body
        );
        assert!(
            list.body.matches("ops-agent").count() >= 2,
            "one marker per job: {}",
            list.body
        );
        // The batch page lists one row per host with the agent the job
        // actually runs on: `BatchManager::start` binds each job to the
        // agent of its client, so with two fake agents both counters move.
        let clients = [
            client_named("host-a1", "alpha"),
            client_named("host-b1", "beta"),
        ];
        for c in &clients {
            t.state.clients.create(c.clone()).expect("client stored");
        }
        let program = vec![t.state.config.portuale_bin.clone(), "mrg".to_owned()];
        let before = [
            fakes[0].runs.load(Ordering::SeqCst),
            fakes[1].runs.load(Ordering::SeqCst),
        ];
        let batch = t
            .state
            .batches
            .start(
                "install",
                &program,
                &clients,
                &["sys-apps/portage".to_owned()],
                false,
                false,
            )
            .expect("batch starts");
        for item in &batch.items {
            wait_terminal(&t.jobs, &item.job_id).await;
        }
        for item in &batch.items {
            let want = if item.client == "host-a1" {
                "alpha"
            } else {
                "beta"
            };
            assert_eq!(
                t.jobs
                    .get(&item.job_id)
                    .expect("batch job kept")
                    .agent
                    .as_deref(),
                Some(want),
                "batch job runs on the agent of its client"
            );
        }
        assert!(
            fakes[0].runs.load(Ordering::SeqCst) > before[0],
            "alpha ran its batch job"
        );
        assert!(
            fakes[1].runs.load(Ordering::SeqCst) > before[1],
            "beta ran its batch job"
        );
        let page = get(&t.base, &format!("/batches/{}", batch.id)).await;
        assert_eq!(page.status, 200, "{}", page.body);
        assert!(
            page.body
                .contains("host-a1 <span class=\"ops-agent\">alpha</span>"),
            "host-a1 shows alpha: {}",
            page.body
        );
        assert!(
            page.body
                .contains("host-b1 <span class=\"ops-agent\">beta</span>"),
            "host-b1 shows beta: {}",
            page.body
        );
        // Mixed `default` + `alpha`: a `default` job carries no `Job.agent`
        // (the `default` lane), yet the queue, the dock and the batch page
        // name it `default` when more than one agent is configured.
    }
    {
        let (t, fakes) = setup_mixed_blocking().await;
        let default_running = t.jobs.create_remote(
            "update",
            argv(&["/usr/bin/portuale", "emerge", "block"]),
            None,
            None,
        );
        let alpha_running = t.jobs.create_remote_with_agent(
            "update",
            argv(&["/usr/bin/portuale", "emerge", "block"]),
            None,
            None,
            Some("alpha".to_owned()),
        );
        wait_status(&t.jobs, &default_running, Status::Running).await;
        wait_status(&t.jobs, &alpha_running, Status::Running).await;
        wait_runs(&fakes[0], 1).await;
        wait_runs(&fakes[1], 1).await;
        // The scheduler lane does not change: the `default` job stays
        // unbound (`None`), it only displays as `default`.
        assert_eq!(
            t.jobs
                .get(&default_running)
                .expect("job kept")
                .agent
                .as_deref(),
            None,
            "default job keeps the default lane"
        );
        let list = get(&t.base, "/fragments/queue-list").await;
        assert_eq!(list.status, 200, "{}", list.body);
        assert!(
            list.body
                .contains("<span class=\"ops-agent\">default</span>"),
            "default shown with marker: {}",
            list.body
        );
        assert!(
            list.body.contains("<span class=\"ops-agent\">alpha</span>"),
            "alpha shown with marker: {}",
            list.body
        );
        let queued_default = t.jobs.create_remote(
            "update",
            argv(&["/usr/bin/portuale", "emerge", "-p", "@world"]),
            None,
            None,
        );
        let queued_alpha = t.jobs.create_remote_with_agent(
            "update",
            argv(&["/usr/bin/portuale", "emerge", "-p", "@world"]),
            None,
            None,
            Some("alpha".to_owned()),
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(t.jobs.get(&queued_default).unwrap().status, Status::Queued);
        assert_eq!(t.jobs.get(&queued_alpha).unwrap().status, Status::Queued);
        let dock = get(&t.base, "/fragments/queue-dock").await;
        assert_eq!(dock.status, 200, "{}", dock.body);
        assert!(
            dock.body.contains("2 in coda"),
            "queued counts both agents: {}",
            dock.body
        );
        assert!(
            dock.body
                .contains("<span class=\"dock-agent\">default</span>"),
            "dock names the oldest running job (default): {}",
            dock.body
        );
        // Release so the background workers can settle.
        *fakes[0].block.lock().unwrap() = false;
        *fakes[1].block.lock().unwrap() = false;
        wait_terminal(&t.jobs, &default_running).await;
        wait_terminal(&t.jobs, &alpha_running).await;
        wait_terminal(&t.jobs, &queued_default).await;
        wait_terminal(&t.jobs, &queued_alpha).await;
        let clients = [
            client_named("host-d1", "default"),
            client_named("host-a2", "alpha"),
        ];
        for c in &clients {
            t.state.clients.create(c.clone()).expect("client stored");
        }
        let program = vec![t.state.config.portuale_bin.clone(), "mrg".to_owned()];
        let batch = t
            .state
            .batches
            .start(
                "install",
                &program,
                &clients,
                &["sys-apps/portage".to_owned()],
                false,
                false,
            )
            .expect("batch starts");
        for item in &batch.items {
            wait_terminal(&t.jobs, &item.job_id).await;
        }
        for item in &batch.items {
            if item.client == "host-d1" {
                assert_eq!(
                    t.jobs
                        .get(&item.job_id)
                        .expect("batch job kept")
                        .agent
                        .as_deref(),
                    None,
                    "default batch job keeps the default lane"
                );
            } else {
                assert_eq!(
                    t.jobs
                        .get(&item.job_id)
                        .expect("batch job kept")
                        .agent
                        .as_deref(),
                    Some("alpha"),
                    "alpha batch job runs on alpha"
                );
            }
        }
        let page = get(&t.base, &format!("/batches/{}", batch.id)).await;
        assert_eq!(page.status, 200, "{}", page.body);
        assert!(
            page.body
                .contains("host-d1 <span class=\"ops-agent\">default</span>"),
            "host-d1 shows default: {}",
            page.body
        );
        assert!(
            page.body
                .contains("host-a2 <span class=\"ops-agent\">alpha</span>"),
            "host-a2 shows alpha: {}",
            page.body
        );
    }
}

#[tokio::test]
async fn sidebar_lists_each_agent_status() {
    let t = setup_two_dummy().await;
    let side = get(&t.base, "/fragments/sidebar-status").await;
    assert_eq!(side.status, 200, "{}", side.body);
    assert!(side.body.contains("alpha"), "alpha row: {}", side.body);
    assert!(side.body.contains("beta"), "beta row: {}", side.body);
    assert_eq!(
        side.body.matches("status-line").count(),
        2,
        "one status row per agent: {}",
        side.body
    );
}

#[tokio::test]
async fn dock_counts_jobs_of_all_agents() {
    let (t, fakes) = setup_two_blocking().await;
    // One blocked running job per agent, then one queued job behind each.
    let a1 = t.jobs.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        None,
        None,
        Some("alpha".to_owned()),
    );
    let b1 = t.jobs.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        None,
        None,
        Some("beta".to_owned()),
    );
    wait_status(&t.jobs, &a1, Status::Running).await;
    wait_status(&t.jobs, &b1, Status::Running).await;
    wait_runs(&fakes[0], 1).await;
    wait_runs(&fakes[1], 1).await;
    let a2 = t.jobs.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "-p", "@world"]),
        None,
        None,
        Some("alpha".to_owned()),
    );
    let b2 = t.jobs.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "-p", "@world"]),
        None,
        None,
        Some("beta".to_owned()),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(t.jobs.get(&a2).unwrap().status, Status::Queued);
    assert_eq!(t.jobs.get(&b2).unwrap().status, Status::Queued);
    let dock = get(&t.base, "/fragments/queue-dock").await;
    assert_eq!(dock.status, 200, "{}", dock.body);
    assert!(
        dock.body.contains("2 in coda"),
        "queued counts both agents: {}",
        dock.body
    );
    // The oldest running job (`a1` on `alpha`) is the one the dock shows:
    // the exact name matters, not just any agent.
    assert!(
        dock.body
            .contains("<span class=\"dock-agent\">alpha</span>"),
        "running job shows alpha: {}",
        dock.body
    );
    // Release so the background workers can settle.
    *fakes[0].block.lock().unwrap() = false;
    *fakes[1].block.lock().unwrap() = false;
    wait_terminal(&t.jobs, &a1).await;
    wait_terminal(&t.jobs, &b1).await;
}

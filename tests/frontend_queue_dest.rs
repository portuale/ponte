//! T21: badge del client in coda e nel dock, filtro `?dest=`.

#![allow(clippy::await_holding_lock)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use ponte_daemon::clients::Client;
use ponte_daemon::config::Config;
use ponte_daemon::jobs::{JobManager, Status};
use ponte_daemon::{AppState, app};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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
        // SAFETY: il lock e' tenuto per tutto il corpo del test.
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

async fn setup() -> TestApp {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-qdest-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let stub = dir.join("portuale");
    write_exec(&stub, "#!/bin/sh\nexit 0\n");
    // SAFETY: env bloccato dal guard per tutto il corpo del test.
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

fn client_named(name: &str) -> Client {
    Client {
        name: name.to_owned(),
        agent: "default".to_owned(),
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

struct Resp {
    status: u16,
    body: String,
}

async fn get(base: &str, path: &str) -> Resp {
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

#[tokio::test]
async fn queue_row_shows_client_badge() {
    let t = setup().await;
    t.state
        .clients
        .create(client_named("client-a"))
        .expect("client stored");
    let remote = t.jobs.create_remote(
        "update",
        argv(&["echo", "hello-client-a"]),
        Some("client-a".to_owned()),
        None,
    );
    wait_terminal(&t.jobs, &remote).await;
    let list = get(&t.base, "/fragments/queue-list").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        list.body.contains("hello-client-a"),
        "remote job listed: {}",
        list.body
    );
    assert!(
        list.body
            .contains("<span class=\"ops-dest\">client-a</span>"),
        "badge with the client name: {}",
        list.body
    );
    let page = get(&t.base, "/queue").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body
            .contains("<span class=\"ops-dest\">client-a</span>"),
        "badge also on the page: {}",
        page.body
    );
}

#[tokio::test]
async fn local_job_has_no_badge() {
    let t = setup().await;
    let local = t.jobs.create("sync", argv(&["echo", "hello-local"]));
    wait_terminal(&t.jobs, &local).await;
    let list = get(&t.base, "/fragments/queue-list").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        list.body.contains("hello-local"),
        "local job listed: {}",
        list.body
    );
    assert!(
        !list.body.contains("ops-dest"),
        "no destination badge for a local job: {}",
        list.body
    );
    let dock = get(&t.base, "/fragments/queue-dock").await;
    assert_eq!(dock.status, 200, "{}", dock.body);
    assert!(
        !dock.body.contains("dock-dest"),
        "no destination badge in the dock without a running remote job: {}",
        dock.body
    );
}

#[tokio::test]
async fn dest_filter_keeps_only_that_client() {
    let t = setup().await;
    for name in ["web", "web-2"] {
        t.state
            .clients
            .create(client_named(name))
            .expect("client stored");
    }
    // `web` is a strict prefix of `web-2`: a `contains` comparison would
    // match both, only `==` keeps the one asked for.
    let a = t.jobs.create_remote(
        "update",
        argv(&["echo", "AAA-web"]),
        Some("web".to_owned()),
        None,
    );
    let b = t.jobs.create_remote(
        "update",
        argv(&["echo", "BBB-web2"]),
        Some("web-2".to_owned()),
        None,
    );
    let local = t.jobs.create("sync", argv(&["echo", "CCC-local"]));
    wait_terminal(&t.jobs, &a).await;
    wait_terminal(&t.jobs, &b).await;
    wait_terminal(&t.jobs, &local).await;
    let page = get(&t.base, "/queue?dest=web").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("AAA-web"), "kept: {}", page.body);
    assert!(
        !page.body.contains("BBB-web2"),
        "the other client is filtered out: {}",
        page.body
    );
    assert!(
        !page.body.contains("CCC-local"),
        "local jobs are filtered out: {}",
        page.body
    );
    assert!(
        page.body.contains("<option value=\"web\" selected>"),
        "the selector keeps the choice: {}",
        page.body
    );
    assert!(
        page.body.contains("<option value=\"web-2\""),
        "the other client stays offered: {}",
        page.body
    );
    let frag = get(&t.base, "/fragments/queue-list?dest=web").await;
    assert_eq!(frag.status, 200, "{}", frag.body);
    assert!(frag.body.contains("AAA-web"), "kept: {}", frag.body);
    assert!(
        !frag.body.contains("BBB-web2"),
        "the other client is filtered out: {}",
        frag.body
    );
    assert!(
        !frag.body.contains("CCC-local"),
        "local jobs are filtered out: {}",
        frag.body
    );
}

#[tokio::test]
async fn dest_local_keeps_only_local_jobs() {
    let t = setup().await;
    t.state
        .clients
        .create(client_named("client-a"))
        .expect("client stored");
    let remote = t.jobs.create_remote(
        "update",
        argv(&["echo", "AAA-remote"]),
        Some("client-a".to_owned()),
        None,
    );
    let local = t.jobs.create("sync", argv(&["echo", "CCC-local"]));
    wait_terminal(&t.jobs, &remote).await;
    wait_terminal(&t.jobs, &local).await;
    let page = get(&t.base, "/queue?dest=_local").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("CCC-local"), "kept: {}", page.body);
    assert!(
        !page.body.contains("AAA-remote"),
        "remote jobs are filtered out: {}",
        page.body
    );
    assert!(
        !page.body.contains("<span class=\"ops-dest\">"),
        "no badge among local jobs: {}",
        page.body
    );
    let frag = get(&t.base, "/fragments/queue-list?dest=_local").await;
    assert_eq!(frag.status, 200, "{}", frag.body);
    assert!(frag.body.contains("CCC-local"), "kept: {}", frag.body);
    assert!(
        !frag.body.contains("AAA-remote"),
        "remote jobs are filtered out: {}",
        frag.body
    );
}

#[tokio::test]
async fn dest_unknown_is_an_empty_list_with_200() {
    let t = setup().await;
    t.state
        .clients
        .create(client_named("client-a"))
        .expect("client stored");
    let remote = t.jobs.create_remote(
        "update",
        argv(&["echo", "AAA-remote"]),
        Some("client-a".to_owned()),
        None,
    );
    wait_terminal(&t.jobs, &remote).await;
    let page = get(&t.base, "/queue?dest=no-such-client").await;
    assert_eq!(
        page.status, 200,
        "unknown dest is not an error: {}",
        page.body
    );
    assert!(
        page.body.contains("Nessun job in esecuzione."),
        "empty active group: {}",
        page.body
    );
    assert!(
        page.body.contains("Nessun job in attesa."),
        "empty queued group: {}",
        page.body
    );
    assert!(
        page.body.contains("Ancora nessun job concluso."),
        "empty history group: {}",
        page.body
    );
    assert!(
        !page.body.contains("AAA-remote"),
        "nothing leaks through: {}",
        page.body
    );
    let frag = get(&t.base, "/fragments/queue-list?dest=no-such-client").await;
    assert_eq!(
        frag.status, 200,
        "unknown dest is not an error: {}",
        frag.body
    );
    assert!(
        !frag.body.contains("AAA-remote"),
        "nothing leaks through: {}",
        frag.body
    );
}

#[tokio::test]
async fn dock_shows_client_badge() {
    let t = setup().await;
    t.state
        .clients
        .create(client_named("client-a"))
        .expect("client stored");
    let running = t.jobs.create_remote(
        "update",
        argv(&["sleep", "30"]),
        Some("client-a".to_owned()),
        None,
    );
    wait_status(&t.jobs, &running, Status::Running).await;
    let dock = get(&t.base, "/fragments/queue-dock").await;
    assert_eq!(dock.status, 200, "{}", dock.body);
    assert!(
        dock.body.contains("In esecuzione"),
        "the running job is shown: {}",
        dock.body
    );
    assert!(
        dock.body
            .contains("<span class=\"dock-dest\">client-a</span>"),
        "badge with the client name in the dock: {}",
        dock.body
    );
    t.jobs.cancel(&running);
}

#[tokio::test]
async fn unfiltered_queue_html_unchanged_for_local_jobs() {
    let t = setup().await;
    let local = t.jobs.create("sync", argv(&["echo", "hello-local"]));
    wait_terminal(&t.jobs, &local).await;
    let frag = get(&t.base, "/fragments/queue-list").await;
    assert_eq!(frag.status, 200, "{}", frag.body);
    assert!(
        frag.body.contains("hello-local"),
        "local job listed: {}",
        frag.body
    );
    assert!(
        !frag.body.contains("ops-dest"),
        "no badge markup without a filter: {}",
        frag.body
    );
    assert!(
        !frag.body.contains("dest="),
        "no filter residue in the row links: {}",
        frag.body
    );
    let page = get(&t.base, "/queue").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        !page.body.contains("<span class=\"ops-dest\">"),
        "no badge markup on the unfiltered page: {}",
        page.body
    );
}

#[tokio::test]
async fn fragment_keeps_the_filter() {
    let t = setup().await;
    t.state
        .clients
        .create(client_named("client-a"))
        .expect("client stored");
    let remote = t.jobs.create_remote(
        "update",
        argv(&["echo", "AAA-remote"]),
        Some("client-a".to_owned()),
        None,
    );
    wait_terminal(&t.jobs, &remote).await;
    let frag = get(
        &t.base,
        &format!("/fragments/queue-list?dest=client-a&job={remote}"),
    )
    .await;
    assert_eq!(frag.status, 200, "{}", frag.body);
    assert!(
        frag.body.contains("AAA-remote"),
        "the filtered job stays: {}",
        frag.body
    );
    assert!(
        frag.body.contains("dest=client-a"),
        "the row links keep the filter for the next reload: {}",
        frag.body
    );
    assert!(
        frag.body
            .contains("<span class=\"ops-dest\">client-a</span>"),
        "badge kept with the filter: {}",
        frag.body
    );
}

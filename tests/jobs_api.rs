//! Integration tests for the write API: `POST /api/v1/operations/*`,
//! `GET /api/v1/jobs*`, `POST /api/v1/jobs/{id}/cancel`,
//! `GET /api/v1/jobs/{id}/log`, `GET /api/v1/events?job=`.
//!
//! The real axum app is booted on an ephemeral port and spoken to over
//! plain HTTP/1.1 (no test-only HTTP client dependency, same as
//! `tests/read_api.rs`). The privileged `portuale` CLI is replaced by a
//! stub shell script (shell only in tests, never in product code): slow
//! atoms sleep so cancel always wins the race, everything else prints two
//! stdout lines plus one stderr line and exits 0.
//!
//! Env vars are process-global: every test holds `ENV_LOCK` for its whole
//! body and restores the previous values on drop (the `EnvGuard` pattern
//! from `src/config.rs`).

// The mutex serialises process-global env mutation across parallel tests;
// holding it across `.await` is the whole point, so the lint is silenced
// for this test-only file.
#![allow(clippy::await_holding_lock)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use ponte_daemon::{AppState, app, config::Config, jobs::JobManager};
use serde_json::Value;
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
];

struct TestApp {
    base: String,
    dir: PathBuf,
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<String>)>,
}

impl Drop for TestApp {
    fn drop(&mut self) {
        // SAFETY: the lock is still held during drop, same as `config.rs`.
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

/// Boot the app with a stub `portuale`; return the base URL.
async fn setup() -> TestApp {
    // Recover from poisoning: a failed sibling test panics while holding
    // the lock, but `setup` re-establishes every key below, so the state
    // is deterministic either way.
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-jobs-api-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");

    // Fake `portuale`: `sys-apps/slow` sleeps (cancel wins) via `exec`
    // so no grandchild outlives the kill and holds the log pipes open
    // (that would block the worker's stream drains past the timeout);
    // depclean pretend prints the real removal-document shape
    // (`{"removal":[...],"preserved":[...]}` amid text lines, as
    // `print_removal_json` does), everything else merges fake lines.
    let stub = r#"#!/bin/bash
if [[ "$*" == *sys-apps/slow* ]]; then exec sleep 30
elif [[ "$*" == *sys-apps/stubborn* ]]; then trap '' INT TERM; sleep 3; echo "package completed"; exit 0
elif [[ "$*" == *--depclean* && "$*" == *--pretend* ]]; then
  echo "Calculating removal order..."
  echo '{"removal":[{"category":"sys-apps","package":"old","version":"1.0","slot":"0","needed_libraries":[],"preserve_libs":false}],"preserved":[]}'
  echo "Number to remove: 1"
  exit 0
elif [[ "$*" == *--sync* ]]; then echo "sync ok"; exit 0
elif [[ "$*" == *--unmerge* ]]; then echo "unmerged $*"; exit 0
else echo "fake merge line 1"; echo "fake merge err" >&2; echo "fake merge line 2"; exit 0
fi
"#;
    let bin = dir.join("portuale");
    std::fs::write(&bin, stub).expect("write stub");
    let mut perms = std::fs::metadata(&bin)
        .expect("stub metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&bin, perms).expect("chmod stub");

    let job_dir = dir.join("jobs");
    // SAFETY: env is locked for the whole test body via the returned guard.
    unsafe {
        for k in KEYS {
            std::env::remove_var(k);
        }
        std::env::set_var("PONTE_PORTUALE_BIN", bin.to_str().unwrap());
        std::env::set_var("PONTE_JOB_DIR", job_dir.to_str().unwrap());
        std::env::set_var("PONTE_WORLD_FILE", dir.join("world").to_str().unwrap());
        std::env::set_var("PONTE_USE_FILE", dir.join("package.use").to_str().unwrap());
        std::env::set_var(
            "PONTE_KEYWORDS_FILE",
            dir.join("package.keywords").to_str().unwrap(),
        );
        std::env::set_var(
            "PONTE_MASK_FILE",
            dir.join("package.mask").to_str().unwrap(),
        );
        std::env::set_var(
            "PONTE_UNMASK_FILE",
            dir.join("package.unmask").to_str().unwrap(),
        );
        std::env::set_var("PONTE_MAKE_CONF", dir.join("make.conf").to_str().unwrap());
    }
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(listener, app(AppState::new(config, jobs)))
            .await
            .expect("serve test app");
    });
    TestApp {
        base: format!("http://{addr}"),
        dir,
        _lock: lock,
        saved,
    }
}

/// Minimal HTTP/1.1 request; returns `(status, headers, raw_body)`.
async fn request(
    base: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> (u16, Vec<(String, String)>, String) {
    let host = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host)
        .await
        .expect("connect test app");
    let body = body.unwrap_or("");
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), stream.read_to_end(&mut raw))
        .await
        .expect("read timeout")
        .expect("read body");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("response has head/body");
    let status: u16 = head
        .lines()
        .next()
        .expect("status line")
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");
    let headers: Vec<(String, String)> = head
        .lines()
        .skip(1)
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_owned()))
        })
        .collect();
    (status, headers, body.to_owned())
}

async fn post_json(base: &str, path: &str, body: &str) -> (u16, Value) {
    let (status, _, raw) = request(base, "POST", path, Some(body)).await;
    let json: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    (status, json)
}

async fn get_json(base: &str, path: &str) -> (u16, Value) {
    let (status, _, raw) = request(base, "GET", path, None).await;
    let json: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    (status, json)
}

/// Poll `GET /api/v1/jobs/{id}` until the status leaves queued/running.
async fn wait_terminal(base: &str, id: &str) -> Value {
    for _ in 0..100 {
        let (status, body) = get_json(base, &format!("/api/v1/jobs/{id}")).await;
        assert_eq!(status, 200, "job {id} must stay visible: {body}");
        let st = body["status"].as_str().unwrap_or("");
        if !matches!(st, "queued" | "running") {
            return body;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("job {id} never reached a terminal status");
}

#[tokio::test]
async fn install_returns_202_with_job_id() {
    let t = setup().await;
    let (status, body) = post_json(
        &t.base,
        "/api/v1/operations/install",
        r#"{"atom":"sys-apps/hello"}"#,
    )
    .await;
    assert_eq!(status, 202, "install must be async: {body}");
    let id = body["job_id"].as_str().expect("202 carries job_id");
    assert!(!id.is_empty());
    let job = wait_terminal(&t.base, id).await;
    assert_eq!(job["status"], "done");
    assert_eq!(job["exit_code"], 0);
    assert_eq!(job["kind"], "install");
}

#[tokio::test]
async fn cancel_vs_finish_is_consistent() {
    let t = setup().await;
    let (status, body) = post_json(
        &t.base,
        "/api/v1/operations/install",
        r#"{"atom":"sys-apps/slow"}"#,
    )
    .await;
    assert_eq!(status, 202);
    let id = body["job_id"]
        .as_str()
        .expect("202 carries job_id")
        .to_owned();
    // Cancel immediately after spawn: the job must not be lost.
    let (status, body) = post_json(&t.base, &format!("/api/v1/jobs/{id}/cancel"), "{}").await;
    assert_eq!(status, 200, "cancel must succeed: {body}");
    let job = wait_terminal(&t.base, &id).await;
    assert_eq!(job["status"], "cancelled", "cancel must win over the sleep");
    // Still listed, never dropped from the map.
    let (status, body) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200);
    assert!(
        body.as_array().unwrap().iter().any(|j| j["id"] == id),
        "cancelled job stays listed"
    );
}

#[tokio::test]
async fn log_offset_paginates() {
    let t = setup().await;
    let (status, body) = post_json(
        &t.base,
        "/api/v1/operations/install",
        r#"{"atom":"sys-apps/hello"}"#,
    )
    .await;
    assert_eq!(status, 202);
    let id = body["job_id"]
        .as_str()
        .expect("202 carries job_id")
        .to_owned();
    wait_terminal(&t.base, &id).await;
    let (status, first) = get_json(&t.base, &format!("/api/v1/jobs/{id}/log?offset=0")).await;
    assert_eq!(status, 200, "log must be served: {first}");
    let bytes = first["bytes"].as_str().expect("log carries bytes");
    assert!(
        bytes.contains("fake merge line 1"),
        "stdout is logged: {bytes:?}"
    );
    assert!(
        bytes.contains("fake merge err"),
        "stderr is logged: {bytes:?}"
    );
    let next = first["next_offset"]
        .as_u64()
        .expect("log carries next_offset");
    assert!(next > 0);
    assert_eq!(first["done"], true);
    // Second page continues where the first stopped.
    let (status, second) = get_json(&t.base, &format!("/api/v1/jobs/{id}/log?offset={next}")).await;
    assert_eq!(status, 200);
    assert_eq!(second["next_offset"].as_u64().unwrap(), next);
    assert_eq!(second["bytes"].as_str().unwrap(), "");
}

#[tokio::test]
async fn install_rejects_bad_atom_without_spawn() {
    let t = setup().await;
    let (status, body) = post_json(
        &t.base,
        "/api/v1/operations/install",
        r#"{"atom":"; rm -rf /"}"#,
    )
    .await;
    assert_eq!(status, 422);
    assert_eq!(body["error"]["code"], "invalid_atom");
}

#[tokio::test]
async fn update_world_target_creates_job() {
    let t = setup().await;
    let (status, body) = post_json(
        &t.base,
        "/api/v1/operations/update",
        r#"{"target":"world"}"#,
    )
    .await;
    assert_eq!(status, 202, "update must be async: {body}");
    let id = body["job_id"].as_str().expect("202 carries job_id");
    let job = wait_terminal(&t.base, id).await;
    assert_eq!(job["status"], "done");
    assert!(
        job["argv"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "@world")
    );
}

#[tokio::test]
async fn depclean_without_apply_is_inline() {
    let t = setup().await;
    let (status, body) =
        post_json(&t.base, "/api/v1/operations/depclean", r#"{"apply":false}"#).await;
    assert_eq!(status, 200, "pretend depclean is inline: {body}");
    let removal = body["removal"]
        .as_array()
        .expect("inline pretend carries removal entries");
    assert_eq!(removal.len(), 1);
    assert_eq!(removal[0]["package"], "old");
    assert_eq!(body["count"], 1);
    // No job was created for the inline path.
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200);
    assert_eq!(jobs.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn events_stream_log_chunks() {
    let t = setup().await;
    let (status, body) = post_json(
        &t.base,
        "/api/v1/operations/install",
        r#"{"atom":"sys-apps/hello"}"#,
    )
    .await;
    assert_eq!(status, 202);
    let id = body["job_id"]
        .as_str()
        .expect("202 carries job_id")
        .to_owned();
    wait_terminal(&t.base, &id).await;
    let (status, headers, raw) =
        request(&t.base, "GET", &format!("/api/v1/events?job={id}"), None).await;
    assert_eq!(status, 200, "events must stream: {raw}");
    assert!(
        headers
            .iter()
            .any(|(k, v)| k == "content-type" && v.contains("text/event-stream")),
        "SSE content type: {headers:?}"
    );
    assert!(
        raw.contains("data:") && raw.contains("fake merge line 1"),
        "SSE carries log: {raw}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn config_value_files_in_same_dir_stay_distinct() {
    // Regression: the atomic-edit tmp path must not collapse
    // `package.use`, `package.keywords`, and `package.mask` onto one
    // file (as `with_extension` did). All three live in the same dir,
    // so the edits run concurrently to collide on any shared tmp.
    let t = setup().await;
    let (r_use, r_kw, r_mask) = tokio::join!(
        post_json(
            &t.base,
            "/api/v1/config/use",
            r#"{"atom":"sys-apps/hello","value":"-server"}"#
        ),
        post_json(
            &t.base,
            "/api/v1/config/keywords",
            r#"{"atom":"sys-apps/hello","value":"~amd64"}"#
        ),
        post_json(
            &t.base,
            "/api/v1/config/mask",
            r#"{"atom":"sys-apps/hello","value":"-9999"}"#
        ),
    );
    for (route, (status, body)) in [("use", r_use), ("keywords", r_kw), ("mask", r_mask)] {
        assert_eq!(status, 202, "{route} edit is async: {body}");
    }
    for (file, value) in [
        ("package.use", "-server"),
        ("package.keywords", "~amd64"),
        ("package.mask", "-9999"),
    ] {
        let content = std::fs::read_to_string(t.dir.join(file)).expect("{file} exists");
        assert_eq!(
            content,
            format!("sys-apps/hello {value}\n"),
            "{file} intact"
        );
    }
    // No stray tmp file may survive beside the edited files.
    assert!(
        !t.dir.join("package.ponte-tmp").exists(),
        "no shared with_extension tmp file"
    );
}

async fn get_text(base: &str, path: &str) -> (u16, String) {
    let (status, _, raw) = request(base, "GET", path, None).await;
    (status, raw)
}

#[tokio::test]
async fn cancel_of_signal_ignoring_job_shows_cancelling_until_exit() {
    let t = setup().await;
    let (_, body) = post_json(
        &t.base,
        "/api/v1/operations/install",
        r#"{"atom":"sys-apps/stubborn"}"#,
    )
    .await;
    let id = body["job_id"].as_str().expect("job_id").to_owned();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (_, job) = get_json(&t.base, &format!("/api/v1/jobs/{id}")).await;
    assert_eq!(job["status"], "running");
    assert_eq!(job["cancelling"], false);
    assert!(job["cancel_requested_at"].is_null());

    let (status, body) = post_json(&t.base, &format!("/api/v1/jobs/{id}/cancel"), "{}").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["status"], "running", "not cancelled until it exits");
    tokio::time::sleep(Duration::from_millis(700)).await;

    let (_, job) = get_json(&t.base, &format!("/api/v1/jobs/{id}")).await;
    assert_eq!(job["status"], "running", "the process ignores SIGINT");
    assert_eq!(job["cancelling"], true);
    let at = job["cancel_requested_at"].as_u64().expect("timestamp");

    // Second cancel: accepted, nothing changes.
    let (status, _) = post_json(&t.base, &format!("/api/v1/jobs/{id}/cancel"), "{}").await;
    assert_eq!(status, 200);
    let (_, job) = get_json(&t.base, &format!("/api/v1/jobs/{id}")).await;
    assert_eq!(job["cancel_requested_at"].as_u64(), Some(at));

    // Pages: queue job fragment, queue list, dock.
    let (_, frag) = get_text(&t.base, &format!("/fragments/queue-job?job={id}")).await;
    assert!(frag.contains("Annullamento in corso"), "{frag}");
    assert!(frag.contains("Il processo termina quando il pacchetto in corso"));
    assert!(
        frag.contains("hx-trigger=\"every 2s\""),
        "polling continues"
    );
    assert!(
        !frag.contains("action=\"/queue/"),
        "no Annulla form: {frag}"
    );
    let (_, list) = get_text(&t.base, &format!("/fragments/queue-list?job={id}")).await;
    assert!(list.contains("annullamento in corso"), "{list}");
    let (_, dock) = get_text(&t.base, "/fragments/queue-dock").await;
    assert!(dock.contains("Annullamento in corso"), "{dock}");

    let job = wait_terminal(&t.base, &id).await;
    assert_eq!(job["status"], "cancelled");
    assert_eq!(job["cancelling"], false);
    assert_eq!(job["cancel_requested_at"].as_u64(), Some(at));
    let (_, frag) = get_text(&t.base, &format!("/fragments/queue-job?job={id}")).await;
    assert!(!frag.contains("every 2s"), "polling stops when terminal");
    assert!(frag.contains("Annullato"));

    // Cancel of a finished job: 409, field untouched.
    let (status, _) = post_json(&t.base, &format!("/api/v1/jobs/{id}/cancel"), "{}").await;
    assert_eq!(status, 409);
}

#[tokio::test]
async fn cancel_of_finished_job_leaves_cancel_fields_empty() {
    let t = setup().await;
    let (_, body) = post_json(
        &t.base,
        "/api/v1/operations/install",
        r#"{"atom":"sys-apps/hello"}"#,
    )
    .await;
    let id = body["job_id"].as_str().expect("job_id").to_owned();
    let job = wait_terminal(&t.base, &id).await;
    assert_eq!(job["status"], "done");
    let (status, _) = post_json(&t.base, &format!("/api/v1/jobs/{id}/cancel"), "{}").await;
    assert_eq!(status, 409);
    let (_, job) = get_json(&t.base, &format!("/api/v1/jobs/{id}")).await;
    assert!(job["cancel_requested_at"].is_null());
    assert_eq!(job["cancelling"], false);
}

#[test]
fn old_job_json_without_new_fields_still_loads() {
    let old =
        r#"{"id":"X","kind":"sync","argv":["p"],"status":"done","exit_code":0,"created_at":1}"#;
    let job: ponte_daemon::jobs::Job = serde_json::from_str(old).expect("old file loads");
    assert_eq!(job.target_host, None);
    assert_eq!(job.batch_id, None);
    assert_eq!(job.id, "X");
}

#[tokio::test]
async fn new_fields_roundtrip() {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-remote-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let manager = JobManager::new(dir, 1);
    let id = manager.create_remote(
        "install",
        vec!["true".to_owned()],
        Some("client-a".to_owned()),
        Some("batch-1".to_owned()),
    );
    let job = manager.get(&id).expect("job exists");
    assert_eq!(job.target_host, Some("client-a".to_owned()));
    assert_eq!(job.batch_id, Some("batch-1".to_owned()));
    let json = serde_json::to_string(&job).expect("serializes");
    assert!(json.contains("\"target_host\":\"client-a\""), "{json}");
    assert!(json.contains("\"batch_id\":\"batch-1\""), "{json}");
    let back: ponte_daemon::jobs::Job = serde_json::from_str(&json).expect("reloads");
    assert_eq!(back.target_host, Some("client-a".to_owned()));
    assert_eq!(back.batch_id, Some("batch-1".to_owned()));
}

#[tokio::test]
async fn new_fields_absent_in_json_when_none() {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-remote-plain-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let manager = JobManager::new(dir, 1);
    let id = manager.create("sync", vec!["true".to_owned()]);
    let job = manager.get(&id).expect("job exists");
    assert_eq!(job.target_host, None);
    assert_eq!(job.batch_id, None);
    let value = serde_json::to_value(&job).expect("to value");
    assert!(value.get("target_host").is_none(), "{value}");
    assert!(value.get("batch_id").is_none(), "{value}");
}

#[tokio::test]
async fn existing_create_with_extra_unchanged() {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-remote-extra-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let manager = JobManager::new(dir, 1);
    let id = manager.create_with_extra(
        "update",
        vec!["p".to_owned(), "emerge".to_owned()],
        Some(vec![1]),
    );
    let job = manager.get(&id).expect("job exists");
    assert_eq!(job.kind, "update");
    assert_eq!(job.argv, vec!["p".to_owned(), "emerge".to_owned()]);
    assert_eq!(job.user_extra, Some(vec![1]));
    assert_eq!(job.target_host, None);
    assert_eq!(job.batch_id, None);
}

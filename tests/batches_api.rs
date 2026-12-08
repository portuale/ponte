//! Integration tests for the S13 batch API: `POST /api/v1/batches`,
//! `GET /api/v1/batches/{id}`, `POST /api/v1/batches/{id}/cancel`.
//!
//! The real axum app is booted on an ephemeral port and spoken to over
//! plain HTTP/1.1 (no test-only HTTP client dependency, same as
//! `tests/clients_api.rs`). The privileged `portuale` CLI is replaced by
//! a stub script (shell only in tests, never in product code): hostnames
//! with `slow` sleep so cancel wins the race, hostnames with `fail` exit 1,
//! everything else exits 0 (the hostname always reaches the probe inside
//! `--remote-hostname=`).
//!
//! Env vars are process-global: every test holds `ENV_LOCK` for its whole
//! body and restores the previous values on drop.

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
    "PONTE_MAKE_PROFILE",
    "PONTE_CLIENTS_FILE",
    "PONTE_STATE_DIR",
];

struct TestApp {
    base: String,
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

/// Boot the app with an empty client registry and a stub `portuale`.
async fn setup() -> TestApp {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved: Vec<(&'static str, Option<String>)> =
        KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-batches-api-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    // Fake `portuale mrg`: hostnames decide the fate, so every client has
    // its own destiny without SSH. `exec` keeps no grandchild alive past
    // the cancel signal.
    let probe = r#"#!/bin/bash
if [[ "$*" == *slow* ]]; then exec sleep 30
elif [[ "$*" == *fail* ]]; then echo "remote failed"; exit 1
else echo "remote ok"; exit 0
fi
"#;
    let bin = dir.join("portuale");
    std::fs::write(&bin, probe).expect("write probe");
    let mut perms = std::fs::metadata(&bin)
        .expect("probe metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&bin, perms).expect("chmod probe");
    // SAFETY: env is locked for the whole test body via the returned guard.
    unsafe {
        for k in KEYS {
            std::env::remove_var(k);
        }
        std::env::set_var("PONTE_JOB_DIR", dir.join("jobs").to_str().unwrap());
        std::env::set_var(
            "PONTE_CLIENTS_FILE",
            dir.join("clients.json").to_str().unwrap(),
        );
        std::env::set_var("PONTE_PORTUALE_BIN", bin.to_str().unwrap());
        std::env::set_var("PONTE_WORLD_FILE", dir.join("world").to_str().unwrap());
        std::fs::write(dir.join("world"), "# test world\n").expect("world file");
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
        _lock: lock,
        saved,
    }
}

/// Minimal HTTP/1.1 request; returns `(status, raw_body)`.
async fn request(base: &str, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let host = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host)
        .await
        .expect("connect test app");
    let body = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(req.as_bytes())
        .await
        .expect("write request");
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut raw))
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
    (status, body.to_owned())
}

async fn get_json(base: &str, path: &str) -> (u16, Value) {
    let (status, raw) = request(base, "GET", path, None).await;
    let json: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    (status, json)
}

async fn post_json(base: &str, path: &str, body: &Value) -> (u16, Value) {
    let (status, raw) = request(base, "POST", path, Some(&body.to_string())).await;
    let json: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    (status, json)
}

async fn register(base: &str, name: &str) {
    let (status, body) = post_json(
        base,
        "/api/v1/clients",
        &serde_json::json!({"name": name, "host": format!("{name}.example.lan")}),
    )
    .await;
    assert_eq!(status, 201, "register {name}: {body}");
}

async fn jobs_of(base: &str) -> Vec<Value> {
    let (status, body) = get_json(base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "jobs list: {body}");
    body.as_array().cloned().unwrap_or_default()
}

/// Poll `GET /api/v1/batches/{id}` until `status` is `want`.
async fn wait_batch_status(base: &str, id: &str, want: &str) -> Value {
    for _ in 0..200 {
        let (status, body) = get_json(base, &format!("/api/v1/batches/{id}")).await;
        assert_eq!(status, 200, "batch {id}: {body}");
        if body["status"] == want {
            return body;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("batch {id} never became {want}");
}

#[tokio::test]
async fn post_batch_creates_n_jobs() {
    let t = setup().await;
    register(&t.base, "api-a-01").await;
    register(&t.base, "api-b-01").await;
    let (status, body) = post_json(
        &t.base,
        "/api/v1/batches",
        &serde_json::json!({"clients": ["api-a-01", "api-b-01"], "atoms": ["sys-apps/portage"]}),
    )
    .await;
    assert_eq!(status, 201, "batch create is 201: {body}");
    let id = body["id"].as_str().expect("batch id");
    assert!(!id.is_empty(), "batch id is not empty: {body}");
    let items = body["items"].as_array().expect("items array");
    assert_eq!(items.len(), 2, "one job per client: {body}");
    assert_eq!(items[0]["client"], "api-a-01", "request order kept: {body}");
    assert_eq!(items[1]["client"], "api-b-01", "request order kept: {body}");
    let first_job = items[0]["job_id"].as_str().expect("first job id");
    assert!(!first_job.is_empty(), "job ids are not empty: {body}");
    // Every job carries its batch and its host.
    let (status, job) = get_json(&t.base, &format!("/api/v1/jobs/{first_job}")).await;
    assert_eq!(status, 200, "job is served: {job}");
    assert_eq!(job["batch_id"], id, "job knows its batch: {job}");
    assert_eq!(job["target_host"], "api-a-01", "job knows its host: {job}");
    // The batch itself reports the same items.
    let done = wait_batch_status(&t.base, id, "done").await;
    assert_eq!(done["items"].as_array().expect("items").len(), 2);
    assert!(
        done["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["status"] == "done"),
        "fast probe completes every job: {done}"
    );
}

#[tokio::test]
async fn post_batch_with_unknown_client_is_422() {
    let t = setup().await;
    register(&t.base, "known-01").await;
    assert!(
        jobs_of(&t.base).await.is_empty(),
        "no jobs before the batch"
    );
    let (status, body) = post_json(
        &t.base,
        "/api/v1/batches",
        &serde_json::json!({"clients": ["known-01", "ghost-01"], "atoms": ["sys-apps/portage"]}),
    )
    .await;
    assert_eq!(status, 422, "unknown client is 422: {body}");
    assert_eq!(
        body["error"]["code"], "unknown_client",
        "error code: {body}"
    );
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("ghost-01"),
        "the message names the unknown client: {body}"
    );
    assert!(
        jobs_of(&t.base).await.is_empty(),
        "nothing is created when a client is unknown"
    );
}

#[tokio::test]
async fn post_batch_with_no_atoms_is_422_for_install() {
    let t = setup().await;
    register(&t.base, "noatom-01").await;
    let (status, body) = post_json(
        &t.base,
        "/api/v1/batches",
        &serde_json::json!({"clients": ["noatom-01"], "atoms": []}),
    )
    .await;
    assert_eq!(status, 422, "install without atoms is 422: {body}");
    assert_eq!(body["error"]["code"], "missing_atoms", "error code: {body}");
    assert!(
        jobs_of(&t.base).await.is_empty(),
        "nothing is created without atoms"
    );
}

#[tokio::test]
async fn post_batch_with_empty_clients_is_422() {
    let t = setup().await;
    register(&t.base, "empty-01").await;
    assert!(
        jobs_of(&t.base).await.is_empty(),
        "no jobs before the batch"
    );
    let (status, body) = post_json(
        &t.base,
        "/api/v1/batches",
        &serde_json::json!({"clients": [], "atoms": ["sys-apps/portage"]}),
    )
    .await;
    assert_eq!(status, 422, "empty clients is 422: {body}");
    assert_eq!(
        body["error"]["code"], "missing_clients",
        "error code: {body}"
    );
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("at least one client"),
        "the message names the missing clients: {body}"
    );
    assert!(
        jobs_of(&t.base).await.is_empty(),
        "nothing is created without clients"
    );
}

#[tokio::test]
async fn post_batch_with_invalid_atom_is_422() {
    let t = setup().await;
    register(&t.base, "badatom-01").await;
    assert!(
        jobs_of(&t.base).await.is_empty(),
        "no jobs before the batch"
    );
    let (status, body) = post_json(
        &t.base,
        "/api/v1/batches",
        &serde_json::json!({"clients": ["badatom-01"], "atoms": ["not-an-atom"]}),
    )
    .await;
    assert_eq!(status, 422, "invalid atom is 422: {body}");
    assert_eq!(body["error"]["code"], "invalid_atom", "error code: {body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("not-an-atom"),
        "the message names the bad atom: {body}"
    );
    assert!(
        jobs_of(&t.base).await.is_empty(),
        "nothing is created with an invalid atom"
    );
}

#[tokio::test]
async fn cancel_endpoint() {
    let t = setup().await;
    register(&t.base, "c-slow-01").await;
    register(&t.base, "c-slow-02").await;
    let (status, body) = post_json(
        &t.base,
        "/api/v1/batches",
        &serde_json::json!({"clients": ["c-slow-01", "c-slow-02"], "atoms": ["sys-apps/portage"]}),
    )
    .await;
    assert_eq!(status, 201, "batch create is 201: {body}");
    let id = body["id"].as_str().expect("batch id").to_owned();
    // Wait until the first job runs: the second is still queued behind it
    // (single-flight queue), so the cancel hits both states.
    for _ in 0..200 {
        let (_, batch) = get_json(&t.base, &format!("/api/v1/batches/{id}")).await;
        if batch["status"] == "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The cancel route takes no body.
    let (status, raw) = request(
        &t.base,
        "POST",
        &format!("/api/v1/batches/{id}/cancel"),
        None,
    )
    .await;
    let body: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    assert_eq!(status, 200, "cancel is 200: {body}");
    assert_eq!(body["id"], id.as_str(), "cancel answers its batch: {body}");
    let done = wait_batch_status(&t.base, &id, "cancelled").await;
    let items = done["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    assert!(
        items.iter().all(|i| i["status"] == "cancelled"),
        "queued is cancelled at once, running follows SIGINT: {done}"
    );
    let (status, body) = get_json(&t.base, "/api/v1/batches/01UNKNOWN-BATCH").await;
    assert_eq!(status, 404, "unknown batch cancel reads 404: {body}");
    let (status, _) = request(
        &t.base,
        "POST",
        "/api/v1/batches/01UNKNOWN-BATCH/cancel",
        None,
    )
    .await;
    assert_eq!(status, 404, "unknown batch cancel posts 404");
}

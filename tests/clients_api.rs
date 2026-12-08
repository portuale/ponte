//! Integration tests for the Task S03 clients API: `GET|POST
//! /api/v1/clients`, `GET|PUT|DELETE /api/v1/clients/{name}`.
//!
//! The real axum app is booted on an ephemeral port and spoken to over
//! plain HTTP/1.1 (no test-only HTTP client dependency, same as
//! `tests/config_api.rs`). No command is ever launched by these routes:
//! the registry file (`PONTE_CLIENTS_FILE`) lives in a scratch dir.
//!
//! Env vars are process-global: every test holds `ENV_LOCK` for its whole
//! body and restores the previous values on drop.

// The mutex serialises process-global env mutation across parallel tests;
// holding it across `.await` is the whole point, so the lint is silenced
// for this test-only file.
#![allow(clippy::await_holding_lock)]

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

/// Boot the app with an empty client registry in a scratch dir.
async fn setup() -> TestApp {
    // Recover from poisoning: a failed sibling test panics while holding
    // the lock, but `setup` re-establishes every key below, so the state
    // is deterministic either way.
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved: Vec<(&'static str, Option<String>)> =
        KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-clients-api-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let job_dir = dir.join("jobs");
    // SAFETY: env is locked for the whole test body via the returned guard.
    unsafe {
        for k in KEYS {
            std::env::remove_var(k);
        }
        std::env::set_var("PONTE_JOB_DIR", job_dir.to_str().unwrap());
        std::env::set_var(
            "PONTE_CLIENTS_FILE",
            dir.join("clients.json").to_str().unwrap(),
        );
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
        dir,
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
    (status, body.to_owned())
}

async fn get_json(base: &str, path: &str) -> (u16, Value) {
    let (status, raw) = request(base, "GET", path, None).await;
    let json: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    (status, json)
}

async fn send_json(base: &str, method: &str, path: &str, body: &str) -> (u16, Value) {
    let (status, raw) = request(base, method, path, Some(body)).await;
    let json: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    (status, json)
}

#[tokio::test]
async fn list_empty() {
    let t = setup().await;
    let (status, body) = get_json(&t.base, "/api/v1/clients").await;
    assert_eq!(status, 200, "empty list is 200: {body}");
    let clients = body["clients"].as_array().expect("clients array");
    assert!(clients.is_empty(), "registry starts empty: {body}");
    assert_eq!(body["count"], 0);
    let _ = &t.dir;
}

#[tokio::test]
async fn create_get_roundtrip() {
    let t = setup().await;
    let (status, body) = send_json(
        &t.base,
        "POST",
        "/api/v1/clients",
        r#"{"name":"client-01","host":"192.168.1.10"}"#,
    )
    .await;
    assert_eq!(status, 201, "create is 201: {body}");
    assert_eq!(body["name"], "client-01");
    assert_eq!(body["host"], "192.168.1.10");
    let (status, one) = get_json(&t.base, "/api/v1/clients/client-01").await;
    assert_eq!(status, 200, "get one is 200: {one}");
    assert_eq!(one["name"], "client-01");
    assert_eq!(one["host"], "192.168.1.10");
    let (status, list) = get_json(&t.base, "/api/v1/clients").await;
    assert_eq!(status, 200);
    let clients = list["clients"].as_array().expect("clients array");
    assert_eq!(clients.len(), 1);
    assert_eq!(clients[0]["name"], "client-01");
    assert_eq!(list["count"], 1);
}

#[tokio::test]
async fn create_invalid_returns_422_with_field_names() {
    let t = setup().await;
    let (status, body) = send_json(
        &t.base,
        "POST",
        "/api/v1/clients",
        r#"{"name":"BAD NAME","host":"not ok/host"}"#,
    )
    .await;
    assert_eq!(status, 422, "invalid client is 422: {body}");
    assert_eq!(body["error"]["code"], "invalid");
    let fields = body["error"]["fields"].as_array().expect("fields array");
    assert!(!fields.is_empty(), "fields must not be empty: {body}");
    let names: Vec<&str> = fields.iter().filter_map(|f| f["field"].as_str()).collect();
    assert!(names.contains(&"name"), "name field listed: {body}");
    assert!(names.contains(&"host"), "host field listed: {body}");
    for f in fields {
        assert!(
            !f["message"].as_str().unwrap_or("").is_empty(),
            "every field carries a message: {body}"
        );
    }
    // Nothing was stored.
    let (status, list) = get_json(&t.base, "/api/v1/clients").await;
    assert_eq!(status, 200);
    assert_eq!(list["count"], 0);
}

#[tokio::test]
async fn duplicate_returns_409() {
    let t = setup().await;
    let (status, _) = send_json(
        &t.base,
        "POST",
        "/api/v1/clients",
        r#"{"name":"dup-01","host":"10.0.0.1"}"#,
    )
    .await;
    assert_eq!(status, 201);
    let (status, body) = send_json(
        &t.base,
        "POST",
        "/api/v1/clients",
        r#"{"name":"dup-01","host":"10.0.0.2"}"#,
    )
    .await;
    assert_eq!(status, 409, "duplicate is 409: {body}");
    assert_eq!(body["error"]["code"], "duplicate");
    // The first entry wins.
    let (status, one) = get_json(&t.base, "/api/v1/clients/dup-01").await;
    assert_eq!(status, 200);
    assert_eq!(one["host"], "10.0.0.1");
}

#[tokio::test]
async fn put_changes_host() {
    let t = setup().await;
    let (status, _) = send_json(
        &t.base,
        "POST",
        "/api/v1/clients",
        r#"{"name":"put-01","host":"10.0.0.1"}"#,
    )
    .await;
    assert_eq!(status, 201);
    let (status, body) = send_json(
        &t.base,
        "PUT",
        "/api/v1/clients/put-01",
        r#"{"name":"put-01","host":"10.0.0.99"}"#,
    )
    .await;
    assert_eq!(status, 200, "put is 200: {body}");
    assert_eq!(body["host"], "10.0.0.99");
    let (status, one) = get_json(&t.base, "/api/v1/clients/put-01").await;
    assert_eq!(status, 200);
    assert_eq!(one["host"], "10.0.0.99", "host changed: {one}");
    // Unknown name is 404, not a silent insert.
    let (status, body) = send_json(
        &t.base,
        "PUT",
        "/api/v1/clients/nope",
        r#"{"name":"nope","host":"10.0.0.9"}"#,
    )
    .await;
    assert_eq!(status, 404, "put on unknown is 404: {body}");
    assert_eq!(body["error"]["code"], "not_found");
}

#[tokio::test]
async fn delete_then_404() {
    let t = setup().await;
    let (status, _) = send_json(
        &t.base,
        "POST",
        "/api/v1/clients",
        r#"{"name":"del-01","host":"10.0.0.1"}"#,
    )
    .await;
    assert_eq!(status, 201);
    let (status, _) = send_json(&t.base, "DELETE", "/api/v1/clients/del-01", "").await;
    // DELETE with an empty body still carries a JSON content-length of 0;
    // the route itself takes no body.
    assert!(
        status == 200,
        "delete is 200, got {status} (empty-body DELETE)"
    );
    let (status, body) = get_json(&t.base, "/api/v1/clients/del-01").await;
    assert_eq!(status, 404, "deleted client is gone: {body}");
    assert_eq!(body["error"]["code"], "not_found");
    let (status, missing) = send_json(&t.base, "DELETE", "/api/v1/clients/nope", "").await;
    assert_eq!(status, 404, "second delete is 404: {missing}");
    assert_eq!(missing["error"]["code"], "not_found");
}

#[tokio::test]
async fn openapi_lists_clients_paths() {
    let t = setup().await;
    let (status, body) = get_json(&t.base, "/api/v1/openapi.json").await;
    assert_eq!(status, 200, "openapi is served: {body}");
    let paths = body["paths"].as_object().expect("paths object");
    assert!(
        paths.contains_key("/api/v1/clients"),
        "openapi lists /api/v1/clients"
    );
    assert!(
        paths.contains_key("/api/v1/clients/{name}"),
        "openapi lists /api/v1/clients/{{name}}"
    );
}

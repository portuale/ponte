//! T12: badge di stato dei client e contatore nella sidebar.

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
    "PONTE_CLIENTS_FILE",
    "PONTE_STATE_DIR",
    "PONTE_CLIENT_CHECK_MAX_AGE",
];

struct TestApp {
    base: String,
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

async fn setup_with_preload(preload: Option<&str>) -> TestApp {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved: Vec<(&'static str, Option<String>)> =
        KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-badges-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    if let Some(content) = preload {
        std::fs::write(dir.join("clients.json"), content).expect("preload clients");
    }
    let probe = r#"#!/bin/bash
if [[ "$*" == *slow* ]]; then exec sleep 30
elif [[ "$*" == *unreachable* ]]; then exit 255
elif [[ "$*" == *gatefail* ]]; then echo "mrg: remote preflight gatefail failed:"; echo "mrg:   root-writable: not writable"; exit 1
else
  host=$(echo "$*" | grep -o -- '--remote-hostname=[^ ]*' | cut -d= -f2)
  for c in bash-version tool-floor root-writable workdir-usable vdb-present clock-skew; do echo "mrg:   $c: ok fine"; done
  echo ">>> Remote preflight $host: ok"
  exit 0
fi
"#;
    let bin = dir.join("portuale");
    std::fs::write(&bin, probe).expect("write probe");
    let mut perms = std::fs::metadata(&bin)
        .expect("probe metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&bin, perms).expect("chmod probe");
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

async fn setup() -> TestApp {
    setup_with_preload(None).await
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

struct Resp {
    status: u16,
    body: String,
}

async fn request(base: &str, method: &str, path: &str, ctype: &str, body: &str) -> Resp {
    let host = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host)
        .await
        .expect("connect test app");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\r\n{body}",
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
    Resp {
        status,
        body: body.to_owned(),
    }
}

async fn get(base: &str, path: &str) -> Resp {
    request(base, "GET", path, "text/plain", "").await
}

async fn post_form(base: &str, path: &str, body: &str) -> Resp {
    request(
        base,
        "POST",
        path,
        "application/x-www-form-urlencoded",
        body,
    )
    .await
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(b));
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

async fn register(base: &str, name: &str, host: &str) {
    let body = format!("name={}&host={}", enc(name), enc(host));
    let r = post_form(base, "/clients", &body).await;
    assert_eq!(r.status, 303, "register {name}: {}", r.body);
}

async fn get_json(base: &str, path: &str) -> (u16, Value) {
    let r = get(base, path).await;
    let v: Value = serde_json::from_str(&r.body).unwrap_or(Value::Null);
    (r.status, v)
}

async fn wait_terminal(base: &str, id: &str) -> Value {
    for _ in 0..200 {
        let (status, body) = get_json(base, &format!("/api/v1/jobs/{id}")).await;
        assert_eq!(status, 200, "job {id} must stay visible: {body}");
        if !matches!(body["status"].as_str(), Some("queued" | "running")) {
            return body;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("job {id} never reached a terminal status");
}

fn check_jobs_for(body: &Value, host: &str) -> Vec<Value> {
    body.as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|j| j["kind"] == "client-check" && j["target_host"] == host)
        .collect()
}

async fn run_check(base: &str, name: &str) -> String {
    let r = post_form(base, &format!("/clients/{name}/check"), "").await;
    assert_eq!(r.status, 303, "start check {name}: {}", r.body);
    let (status, jobs) = get_json(base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "{jobs}");
    let mine = check_jobs_for(&jobs, name);
    assert_eq!(mine.len(), 1, "{jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let job = wait_terminal(base, &id).await;
    assert_eq!(job["status"], "done", "check {name} finisce done: {job}");
    // La registrazione avviene alla resa di `/clients`.
    let list = get(base, "/clients").await;
    assert_eq!(list.status, 200, "{}", list.body);
    id
}

async fn run_check_expect_failed(base: &str, name: &str) -> String {
    let r = post_form(base, &format!("/clients/{name}/check"), "").await;
    assert_eq!(r.status, 303, "start check {name}: {}", r.body);
    let (status, jobs) = get_json(base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "{jobs}");
    let mine = check_jobs_for(&jobs, name);
    assert_eq!(mine.len(), 1, "{jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let job = wait_terminal(base, &id).await;
    assert_eq!(job["status"], "failed", "check {name} fallisce: {job}");
    let list = get(base, "/clients").await;
    assert_eq!(list.status, 200, "{}", list.body);
    id
}

#[tokio::test]
async fn never_checked_shows_grey_badge() {
    let t = setup().await;
    register(&t.base, "mai-01", "mai-01.example.lan").await;
    let list = get(&t.base, "/clients").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        list.body.contains("mai verificato"),
        "etichetta mai verificato: {}",
        list.body
    );
    assert!(
        list.body.contains("badge d"),
        "badge grigio per mai verificato: {}",
        list.body
    );
    assert!(
        !list.body.contains("badge b-ok") && !list.body.contains("badge k-ma"),
        "nessun badge verde o rosso per mai verificato: {}",
        list.body
    );
    let edit = get(&t.base, "/clients/mai-01").await;
    assert_eq!(edit.status, 200, "{}", edit.body);
    assert!(
        edit.body.contains("mai verificato"),
        "anche la modifica mostra mai verificato: {}",
        edit.body
    );
    assert!(
        edit.body.contains("badge d"),
        "anche la modifica ha il badge grigio: {}",
        edit.body
    );
}

#[tokio::test]
async fn ok_recent_is_green_with_date() {
    let t = setup().await;
    register(&t.base, "ok-01", "ok-01.example.lan").await;
    let _ = run_check(&t.base, "ok-01").await;
    let list = get(&t.base, "/clients").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        list.body.contains("verificato"),
        "etichetta verificato: {}",
        list.body
    );
    assert!(
        list.body.contains("badge b-ok"),
        "badge verde per ok recente: {}",
        list.body
    );
    assert!(
        list.body.contains("UTC"),
        "la data UTC e' accanto a verificato: {}",
        list.body
    );
    let edit = get(&t.base, "/clients/ok-01").await;
    assert_eq!(edit.status, 200, "{}", edit.body);
    assert!(
        edit.body.contains("badge b-ok") && edit.body.contains("verificato"),
        "anche la modifica mostra il badge verde: {}",
        edit.body
    );
}

#[tokio::test]
async fn ok_older_than_max_age_is_stale_yellow() {
    let at = now_secs().saturating_sub(3600);
    let preload = serde_json::json!({
        "version": 1,
        "clients": [{
            "name": "vecchio-01",
            "agent": "default",
            "host": "vecchio-01.example.lan",
            "last_check": {"at": at, "ok": true, "reason": null}
        }]
    })
    .to_string();
    let t = setup_with_preload(Some(&preload)).await;
    // SAFETY: il lock del TestApp e' tenuto per tutto il test.
    unsafe {
        std::env::set_var("PONTE_CLIENT_CHECK_MAX_AGE", "60");
    }
    let list = get(&t.base, "/clients").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        list.body.contains("verifica scaduta"),
        "etichetta scaduta oltre max_age: {}",
        list.body
    );
    assert!(
        list.body.contains("badge b-upd"),
        "badge giallo per verifica scaduta: {}",
        list.body
    );
    assert!(
        list.body.contains("UTC"),
        "la data UTC e' accanto a verifica scaduta: {}",
        list.body
    );
    let edit = get(&t.base, "/clients/vecchio-01").await;
    assert_eq!(edit.status, 200, "{}", edit.body);
    assert!(
        edit.body.contains("verifica scaduta") && edit.body.contains("badge b-upd"),
        "anche la modifica mostra lo scaduto: {}",
        edit.body
    );
}

#[tokio::test]
async fn failed_is_red_with_reason() {
    let t = setup().await;
    register(&t.base, "gatefail-01", "gatefail.example.lan").await;
    let _ = run_check_expect_failed(&t.base, "gatefail-01").await;
    let list = get(&t.base, "/clients").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        list.body.contains("verifica fallita"),
        "etichetta fallita: {}",
        list.body
    );
    assert!(
        list.body.contains("k-ma"),
        "badge rosso per verifica fallita: {}",
        list.body
    );
    assert!(
        list.body.contains("root-writable: not writable"),
        "motivo visibile nella riga: {}",
        list.body
    );
    assert!(
        list.body.contains("title=\"root-writable: not writable\""),
        "motivo nel title del badge: {}",
        list.body
    );
}

#[tokio::test]
async fn failed_old_stays_failed() {
    let at = now_secs().saturating_sub(3600);
    let preload = serde_json::json!({
        "version": 1,
        "clients": [{
            "name": "rotto-01",
            "agent": "default",
            "host": "rotto-01.example.lan",
            "last_check": {"at": at, "ok": false, "reason": "vecchia diagnosi"}
        }]
    })
    .to_string();
    let t = setup_with_preload(Some(&preload)).await;
    // SAFETY: il lock del TestApp e' tenuto per tutto il test.
    unsafe {
        std::env::set_var("PONTE_CLIENT_CHECK_MAX_AGE", "60");
    }
    let list = get(&t.base, "/clients").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        list.body.contains("verifica fallita"),
        "una fallita vecchia resta fallita: {}",
        list.body
    );
    assert!(
        !list.body.contains("verifica scaduta"),
        "una fallita vecchia non diventa scaduta: {}",
        list.body
    );
    assert!(
        list.body.contains("k-ma"),
        "badge rosso anche se vecchia: {}",
        list.body
    );
}

#[tokio::test]
async fn sidebar_counts_clients_to_check() {
    let t = setup().await;
    register(&t.base, "side-ok", "side-ok.example.lan").await;
    register(&t.base, "side-mai", "side-mai.example.lan").await;
    let _ = run_check(&t.base, "side-ok").await;
    let side = get(&t.base, "/fragments/sidebar-status").await;
    assert_eq!(side.status, 200, "{}", side.body);
    assert!(
        side.body.contains("Client da verificare: 1"),
        "un solo client da verificare: {}",
        side.body
    );
    assert!(
        side.body.contains("href=\"/clients\""),
        "il contatore porta a /clients: {}",
        side.body
    );
}

#[tokio::test]
async fn sidebar_hides_row_without_clients() {
    let t = setup().await;
    let side = get(&t.base, "/fragments/sidebar-status").await;
    assert_eq!(side.status, 200, "{}", side.body);
    assert!(
        !side.body.contains("Client da verificare"),
        "nessuna riga senza client registrati: {}",
        side.body
    );
}

#[tokio::test]
async fn sidebar_zero_when_all_ok() {
    let t = setup().await;
    register(&t.base, "solo-ok", "solo-ok.example.lan").await;
    let _ = run_check(&t.base, "solo-ok").await;
    let side = get(&t.base, "/fragments/sidebar-status").await;
    assert_eq!(side.status, 200, "{}", side.body);
    assert!(
        side.body.contains("Client da verificare: 0"),
        "zero quando tutto e' ok: {}",
        side.body
    );
    assert!(
        side.body.contains("muted"),
        "lo zero e' attenuato: {}",
        side.body
    );
}

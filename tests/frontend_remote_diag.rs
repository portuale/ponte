//! S31: la diagnosi di un job remoto fallito, nella pagina del job e del lotto.
//!
//! La app reale gira su una porta effimera; `portuale` e' uno stub che
//! decide l'esito dal nome host: `unreachable` stampa una riga nota alla
//! diagnosi, `mergefail` un'altra, `fail` un log ignoto, gli altri ok.
//! Le variabili d'ambiente sono globali: ogni test tiene `ENV_LOCK`.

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

async fn setup() -> TestApp {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved: Vec<(&'static str, Option<String>)> =
        KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-remote-diag-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    // Lo stub decide dal nome host dentro `--remote-hostname=...`: due
    // righe note a `remote_diag`, una ignota, il resto ok. `okwarn` esce 0
    // ma scrive una riga nota (il successo non mostra mai la diagnosi);
    // `failpkg` fallisce con una riga nota ma e' un job locale (il job
    // locale non cambia mai): cosi' i test negativi cadrebbero se il
    // controllo su stato o su `target_host` saltasse.
    let probe = r#"#!/bin/bash
if [[ "$*" == *slow* ]]; then exec sleep 30
elif [[ "$*" == *unreachable* ]]; then echo "mrg: client unreachable: connection refused" >&2; exit 1
elif [[ "$*" == *mergefail* ]]; then echo "mrg: client merge failed: emerge exited 1"; exit 1
elif [[ "$*" == *okwarn* ]]; then echo "warning: earlier unreachable attempt ignored"; echo "remote ok"; exit 0
elif [[ "$*" == *failpkg* ]]; then echo "mrg: client merge failed: boom locale"; exit 1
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

async fn post_json(base: &str, path: &str, body: &Value) -> (u16, Value) {
    let (status, raw) = request(base, "POST", path, Some(&body.to_string())).await;
    let json: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    (status, json)
}

async fn get_json(base: &str, path: &str) -> (u16, Value) {
    let (status, raw) = request(base, "GET", path, None).await;
    let json: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    (status, json)
}

async fn get_text(base: &str, path: &str) -> (u16, String) {
    request(base, "GET", path, None).await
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

/// Poll finche' il job lascia queued/running.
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

/// Poll finche' il lotto arriva allo stato voluto.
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

async fn start_batch(base: &str, clients: &[&str]) -> (String, Vec<String>) {
    let (status, body) = post_json(
        base,
        "/api/v1/batches",
        &serde_json::json!({"clients": clients, "atoms": ["sys-apps/portage"]}),
    )
    .await;
    assert_eq!(status, 201, "batch create is 201: {body}");
    let id = body["id"].as_str().expect("batch id").to_owned();
    let jobs = body["items"]
        .as_array()
        .expect("items array")
        .iter()
        .map(|i| i["job_id"].as_str().expect("job id").to_owned())
        .collect();
    (id, jobs)
}

#[tokio::test]
async fn failed_remote_job_shows_cause_and_remedy() {
    let t = setup().await;
    register(&t.base, "unreachable-01").await;
    let (_, jobs) = start_batch(&t.base, &["unreachable-01"]).await;
    let job = wait_terminal(&t.base, &jobs[0]).await;
    assert_eq!(job["status"], "failed", "the stub exits 1: {job}");
    assert_eq!(
        job["target_host"], "unreachable-01",
        "the job knows its host: {job}"
    );
    let (status, page) = get_text(&t.base, &format!("/queue?job={}", jobs[0])).await;
    assert_eq!(status, 200, "job page: {page}");
    assert!(page.contains("Causa"), "the cause box: {page}");
    assert!(
        page.contains("Il client non risponde: la connessione SSH si è interrotta."),
        "the diagnosis message: {page}"
    );
    assert!(
        page.contains("Controlla che il client sia acceso e raggiungibile in rete, poi riprova."),
        "the remedy: {page}"
    );
    assert!(
        page.contains("<ponte-log"),
        "the log stays visible next to the cause: {page}"
    );
    assert!(
        page.contains("Scarica log"),
        "the log download stays: {page}"
    );
}

#[tokio::test]
async fn successful_remote_job_shows_no_diagnosis() {
    let t = setup().await;
    // `okwarn` esce 0 ma il suo log contiene una riga nota: la pagina non
    // mostra la diagnosi perche' il job non e' fallito.
    register(&t.base, "okwarn-01").await;
    let (_, jobs) = start_batch(&t.base, &["okwarn-01"]).await;
    let job = wait_terminal(&t.base, &jobs[0]).await;
    assert_eq!(job["status"], "done", "ok stub exits 0: {job}");
    assert_eq!(
        job["target_host"], "okwarn-01",
        "the check runs on a remote job: {job}"
    );
    let (status, page) = get_text(&t.base, &format!("/queue?job={}", jobs[0])).await;
    assert_eq!(status, 200, "job page: {page}");
    assert!(page.contains("Completato"), "done badge: {page}");
    assert!(
        !page.contains("Causa"),
        "a done job shows no cause box: {page}"
    );
}

#[tokio::test]
async fn local_failed_job_unchanged() {
    let t = setup().await;
    let (status, body) = post_json(
        &t.base,
        "/api/v1/operations/install",
        &serde_json::json!({"atom": "sys-apps/failpkg"}),
    )
    .await;
    assert_eq!(status, 202, "install must be async: {body}");
    let id = body["job_id"].as_str().expect("202 carries job_id");
    let job = wait_terminal(&t.base, id).await;
    assert_eq!(job["status"], "failed", "the stub exits 1: {job}");
    assert!(
        job.get("target_host").is_none(),
        "a local job has no host: {job}"
    );
    let (status, page) = get_text(&t.base, &format!("/queue?job={id}")).await;
    assert_eq!(status, 200, "job page: {page}");
    assert!(page.contains("Fallito"), "failed badge: {page}");
    assert!(
        !page.contains("Causa"),
        "a local failure shows no diagnosis: {page}"
    );
}

#[tokio::test]
async fn batch_page_shows_cause_per_host() {
    let t = setup().await;
    register(&t.base, "unreachable-02").await;
    register(&t.base, "mergefail-01").await;
    let (id, _) = start_batch(&t.base, &["unreachable-02", "mergefail-01"]).await;
    let batch = wait_batch_status(&t.base, &id, "failed").await;
    assert_eq!(batch["items"].as_array().expect("items").len(), 2);
    let (status, page) = get_text(&t.base, &format!("/batches/{id}")).await;
    assert_eq!(status, 200, "batch page: {page}");
    assert!(page.contains("unreachable-02"), "first host: {page}");
    assert!(page.contains("mergefail-01"), "second host: {page}");
    assert!(
        page.contains("Il client non risponde: la connessione SSH si è interrotta."),
        "the cause of the first host: {page}"
    );
    assert!(
        page.contains("installazione di un pacchetto sul client è fallita"),
        "the cause of the second host: {page}"
    );
    assert!(
        page.contains("Leggi il log qui sotto, correggi"),
        "the remedy of the second host: {page}"
    );
    let (status, frag) = get_text(&t.base, &format!("/fragments/batch/{id}")).await;
    assert_eq!(status, 200, "batch fragment: {frag}");
    assert!(
        frag.contains("Il client non risponde: la connessione SSH si è interrotta."),
        "the fragment carries the cause too: {frag}"
    );
}

#[tokio::test]
async fn unknown_failure_shows_only_the_log() {
    let t = setup().await;
    register(&t.base, "dg-fail-01").await;
    let (_, jobs) = start_batch(&t.base, &["dg-fail-01"]).await;
    let job = wait_terminal(&t.base, &jobs[0]).await;
    assert_eq!(job["status"], "failed", "the stub exits 1: {job}");
    let (status, page) = get_text(&t.base, &format!("/queue?job={}", jobs[0])).await;
    assert_eq!(status, 200, "job page: {page}");
    assert!(page.contains("Fallito"), "failed badge: {page}");
    assert!(
        !page.contains("Causa"),
        "an unknown failure shows no cause box: {page}"
    );
    assert!(page.contains("<ponte-log"), "only the log is shown: {page}");
}

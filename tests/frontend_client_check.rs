//! T11: avvio e registrazione della verifica di un client (`client-check`).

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
    setup_with_preload(None).await
}

async fn setup_with_preload(preload: Option<&str>) -> TestApp {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved: Vec<(&'static str, Option<String>)> =
        KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-client-check-{}-{}",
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
    // Stub di `portuale mrg`: decide l'esito dal nome host dentro
    // `--remote-hostname=...`. `slow` dorme (per il test di dedup),
    // `unreachable` esce 255 senza altro, `gatefail` stampa l'intestazione
    // e un dettaglio ed esce 1, gli altri stampano le sei righe ok e la
    // riga di riepilogo ed escono 0.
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

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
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
    let headers = head
        .lines()
        .skip(1)
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_owned()))
        .collect();
    Resp {
        status,
        headers,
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

async fn register_with_agent(base: &str, name: &str, host: &str, agent: &str) {
    let body = format!("name={}&host={}&agent={}", enc(name), enc(host), enc(agent));
    let r = post_form(base, "/clients", &body).await;
    assert_eq!(r.status, 303, "register {name}: {}", r.body);
}

async fn get_json(base: &str, path: &str) -> (u16, Value) {
    let r = get(base, path).await;
    (r.status, r.json())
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

#[tokio::test]
async fn check_button_creates_client_check_job_with_check_argv() {
    let t = setup().await;
    register(&t.base, "ok-01", "ok-01.example.lan").await;
    let list = get(&t.base, "/clients").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        list.body.contains("action=\"/clients/ok-01/check\""),
        "il pulsante Verifica e' in ogni riga: {}",
        list.body
    );
    assert!(list.body.contains("Verifica"), "{}", list.body);
    let edit = get(&t.base, "/clients/ok-01").await;
    assert_eq!(edit.status, 200, "{}", edit.body);
    assert!(
        edit.body.contains("action=\"/clients/ok-01/check\""),
        "il pulsante Verifica e' nella pagina di modifica: {}",
        edit.body
    );
    let r = post_form(&t.base, "/clients/ok-01/check", "").await;
    assert_eq!(r.status, 303, "{}", r.body);
    assert_eq!(r.header("location"), Some("/clients"));
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "{jobs}");
    let mine = check_jobs_for(&jobs, "ok-01");
    assert_eq!(mine.len(), 1, "un solo job di verifica: {jobs}");
    let argv = mine[0]["argv"].as_array().expect("job argv");
    let words: Vec<&str> = argv.iter().filter_map(|v| v.as_str()).collect();
    assert_eq!(words.get(1), Some(&"mrg"), "il programma e' mrg: {words:?}");
    assert!(
        words.contains(&"--remote-hostname=ok-01.example.lan"),
        "l'hostname del client e' nell'argv: {words:?}"
    );
    assert!(
        !words.iter().any(|w| w.contains("sys-apps")),
        "niente atomi nella verifica: {words:?}"
    );
}

#[tokio::test]
async fn check_unknown_client_is_404() {
    let t = setup().await;
    let r = post_form(&t.base, "/clients/nope/check", "").await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert!(
        r.body.contains("Client non trovato."),
        "la forma delle altre pagine: {}",
        r.body
    );
}

#[tokio::test]
async fn second_check_while_running_is_not_duplicated() {
    let t = setup().await;
    register(&t.base, "slow-01", "slow-01.example.lan").await;
    let first = post_form(&t.base, "/clients/slow-01/check", "").await;
    assert_eq!(first.status, 303, "{}", first.body);
    let second = post_form(&t.base, "/clients/slow-01/check", "").await;
    assert_eq!(second.status, 303, "{}", second.body);
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "{jobs}");
    let mine = check_jobs_for(&jobs, "slow-01");
    assert_eq!(
        mine.len(),
        1,
        "la seconda verifica mentre corre non crea un altro job: {jobs}"
    );
    let id = mine[0]["id"].as_str().expect("job id");
    let _ = post_form(&t.base, &format!("/api/v1/jobs/{id}/cancel"), "").await;
}

#[tokio::test]
async fn ok_check_is_recorded_on_the_client() {
    let t = setup().await;
    register(&t.base, "ok-02", "ok-02.example.lan").await;
    let r = post_form(&t.base, "/clients/ok-02/check", "").await;
    assert_eq!(r.status, 303, "{}", r.body);
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "{jobs}");
    let mine = check_jobs_for(&jobs, "ok-02");
    assert_eq!(mine.len(), 1, "{jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let job = wait_terminal(&t.base, &id).await;
    assert_eq!(job["status"], "done", "la verifica ok finisce done: {job}");
    let list = get(&t.base, "/clients").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        list.body.contains("verificato"),
        "l'esito ok e' sul client: {}",
        list.body
    );
    let (status, client) = get_json(&t.base, "/api/v1/clients/ok-02").await;
    assert_eq!(status, 200, "{client}");
    assert_eq!(client["last_check"]["ok"], true, "{client}");
    assert!(
        client["last_check"]["reason"].is_null(),
        "ok non ha motivo: {client}"
    );
}

#[tokio::test]
async fn unreachable_255_is_recorded_with_reason() {
    let t = setup().await;
    register(&t.base, "unreachable-01", "unreachable.example.lan").await;
    let r = post_form(&t.base, "/clients/unreachable-01/check", "").await;
    assert_eq!(r.status, 303, "{}", r.body);
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "{jobs}");
    let mine = check_jobs_for(&jobs, "unreachable-01");
    assert_eq!(mine.len(), 1, "{jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let job = wait_terminal(&t.base, &id).await;
    assert_eq!(job["status"], "failed", "255 e' fallito: {job}");
    assert_eq!(job["exit_code"], 255, "{job}");
    let _ = get(&t.base, "/clients").await;
    let (status, client) = get_json(&t.base, "/api/v1/clients/unreachable-01").await;
    assert_eq!(status, 200, "{client}");
    assert_eq!(client["last_check"]["ok"], false, "{client}");
    assert_eq!(
        client["last_check"]["reason"], "client irraggiungibile",
        "{client}"
    );
}

#[tokio::test]
async fn failed_gate_is_recorded_with_first_failure() {
    let t = setup().await;
    register(&t.base, "gatefail-01", "gatefail.example.lan").await;
    let r = post_form(&t.base, "/clients/gatefail-01/check", "").await;
    assert_eq!(r.status, 303, "{}", r.body);
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "{jobs}");
    let mine = check_jobs_for(&jobs, "gatefail-01");
    assert_eq!(mine.len(), 1, "{jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let job = wait_terminal(&t.base, &id).await;
    assert_eq!(job["status"], "failed", "{job}");
    let _ = get(&t.base, "/clients").await;
    let (status, client) = get_json(&t.base, "/api/v1/clients/gatefail-01").await;
    assert_eq!(status, 200, "{client}");
    assert_eq!(client["last_check"]["ok"], false, "{client}");
    assert_eq!(
        client["last_check"]["reason"], "root-writable: not writable",
        "il primo errore del gate: {client}"
    );
}

#[tokio::test]
async fn cancelled_check_is_not_recorded() {
    let t = setup().await;
    register(&t.base, "slow-02", "slow-02.example.lan").await;
    let r = post_form(&t.base, "/clients/slow-02/check", "").await;
    assert_eq!(r.status, 303, "{}", r.body);
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "{jobs}");
    let mine = check_jobs_for(&jobs, "slow-02");
    assert_eq!(mine.len(), 1, "{jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let cancel = post_form(&t.base, &format!("/api/v1/jobs/{id}/cancel"), "").await;
    assert_eq!(cancel.status, 200, "{}", cancel.body);
    let job = wait_terminal(&t.base, &id).await;
    assert_eq!(job["status"], "cancelled", "{job}");
    let list = get(&t.base, "/clients").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        list.body.contains("mai verificato"),
        "annullata non si registra: {}",
        list.body
    );
    let (status, client) = get_json(&t.base, "/api/v1/clients/slow-02").await;
    assert_eq!(status, 200, "{client}");
    assert!(
        client.get("last_check").is_none_or(|v| v.is_null()),
        "nessuna registrazione dopo l'annullo: {client}"
    );
}

#[tokio::test]
async fn recording_is_idempotent() {
    let t = setup().await;
    register(&t.base, "ok-03", "ok-03.example.lan").await;
    let r = post_form(&t.base, "/clients/ok-03/check", "").await;
    assert_eq!(r.status, 303, "{}", r.body);
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "{jobs}");
    let mine = check_jobs_for(&jobs, "ok-03");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let _ = wait_terminal(&t.base, &id).await;
    let _ = get(&t.base, "/clients").await;
    let (_, first) = get_json(&t.base, "/api/v1/clients/ok-03").await;
    let at = first["last_check"]["at"].as_u64().expect("at");
    let _ = get(&t.base, "/clients").await;
    let _ = get(&t.base, "/clients/ok-03").await;
    let (_, second) = get_json(&t.base, "/api/v1/clients/ok-03").await;
    assert_eq!(
        second["last_check"]["at"], at,
        "richiamata non cambia nulla: {second}"
    );
    assert_eq!(second["last_check"]["ok"], true, "{second}");
}

#[tokio::test]
async fn editing_a_client_keeps_its_last_check() {
    let t = setup().await;
    register(&t.base, "ok-04", "ok-04.example.lan").await;
    let r = post_form(&t.base, "/clients/ok-04/check", "").await;
    assert_eq!(r.status, 303, "{}", r.body);
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "{jobs}");
    let mine = check_jobs_for(&jobs, "ok-04");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let _ = wait_terminal(&t.base, &id).await;
    let _ = get(&t.base, "/clients").await;
    let (_, before) = get_json(&t.base, "/api/v1/clients/ok-04").await;
    assert_eq!(before["last_check"]["ok"], true, "{before}");
    let edit = post_form(
        &t.base,
        "/clients/ok-04",
        &format!(
            "name={}&host={}&note={}",
            enc("ok-04"),
            enc("ok-04.example.lan"),
            enc("nota nuova")
        ),
    )
    .await;
    assert_eq!(edit.status, 303, "{}", edit.body);
    let (_, after) = get_json(&t.base, "/api/v1/clients/ok-04").await;
    assert_eq!(
        after["last_check"], before["last_check"],
        "la modifica tiene l'ultima verifica: {after}"
    );
    assert_eq!(after["note"], "nota nuova", "{after}");
}

#[tokio::test]
async fn check_job_runs_on_the_clients_agent_name() {
    let t = setup().await;
    register_with_agent(&t.base, "ag-01", "ag-01.example.lan", "team-a").await;
    let r = post_form(&t.base, "/clients/ag-01/check", "").await;
    assert_eq!(r.status, 303, "{}", r.body);
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "{jobs}");
    let mine = check_jobs_for(&jobs, "ag-01");
    assert_eq!(mine.len(), 1, "{jobs}");
    assert_eq!(
        mine[0]["agent"], "team-a",
        "il job corre sull'agent del client: {}",
        mine[0]
    );
}

#[tokio::test]
async fn newer_last_check_is_not_overwritten_by_older_job() {
    let preload = serde_json::json!({
        "version": 1,
        "clients": [{
            "name": "pre-01",
            "agent": "default",
            "host": "pre-01.example.lan",
            "last_check": {"at": 9999999999u64, "ok": false, "reason": "vecchia diagnosi"}
        }]
    })
    .to_string();
    let t = setup_with_preload(Some(&preload)).await;
    let r = post_form(&t.base, "/clients/pre-01/check", "").await;
    assert_eq!(r.status, 303, "{}", r.body);
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "{jobs}");
    let mine = check_jobs_for(&jobs, "pre-01");
    assert_eq!(mine.len(), 1, "{jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let job = wait_terminal(&t.base, &id).await;
    assert_eq!(job["status"], "done", "la verifica ok finisce done: {job}");
    let _ = get(&t.base, "/clients").await;
    let (status, client) = get_json(&t.base, "/api/v1/clients/pre-01").await;
    assert_eq!(status, 200, "{client}");
    assert_eq!(
        client["last_check"]["at"].as_u64(),
        Some(9999999999u64),
        "il valore più nuovo non si sovrascrive con quello del job: {client}"
    );
    assert_eq!(client["last_check"]["ok"], false, "{client}");
    assert_eq!(
        client["last_check"]["reason"], "vecchia diagnosi",
        "resta la diagnosi più nuova: {client}"
    );
}

#[tokio::test]
async fn running_check_is_not_recorded_until_it_finishes() {
    let t = setup().await;
    register(&t.base, "slow-03", "slow-03.example.lan").await;
    let r = post_form(&t.base, "/clients/slow-03/check", "").await;
    assert_eq!(r.status, 303, "{}", r.body);
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200, "{jobs}");
    let mine = check_jobs_for(&jobs, "slow-03");
    assert_eq!(mine.len(), 1, "{jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    assert!(
        matches!(mine[0]["status"].as_str(), Some("queued" | "running")),
        "il job è ancora in corso: {}",
        mine[0]
    );
    let list = get(&t.base, "/clients").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        list.body.contains("mai verificato"),
        "finché corre non si registra nulla: {}",
        list.body
    );
    let (status, client) = get_json(&t.base, "/api/v1/clients/slow-03").await;
    assert_eq!(status, 200, "{client}");
    assert!(
        client.get("last_check").is_none_or(|v| v.is_null()),
        "nessuna registrazione prima della fine: {client}"
    );
    let cancel = post_form(&t.base, &format!("/api/v1/jobs/{id}/cancel"), "").await;
    assert_eq!(cancel.status, 200, "{}", cancel.body);
}

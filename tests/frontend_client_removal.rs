//! P63/P64: rimozione su un client (anteprima, poi esecuzione) e ledger
//! letto dal client. `portuale` è uno stub.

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
    "PONTE_CLIENT_INSTALLED_TTL",
    "PONTE_AGENT_SOCKET",
    "PONTE_AGENT_ADDR",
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
        "ponte-client-removal-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let probe = r#"#!/bin/bash
if [[ "$*" == *--remote-list-ledger* ]]; then
  echo '[{"ts":1700000000,"repo":"gentoo","commit":"0a1b2c","cpv":"dev-libs/alpha-1.2"}]'
elif [[ "$*" == *--depclean* && "$*" == *--pretend* ]]; then
  echo "would unmerge 0 package(s)"
elif [[ "$*" == *--pretend* ]]; then
  echo "would unmerge dev-libs/alpha-1.2"; echo "would unmerge 1 package(s)"
else echo ">>> Remote unmerged dev-libs/alpha-1.2"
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

async fn request(
    base: &str,
    method: &str,
    path: &str,
    ctype: &str,
    body: &str,
) -> (u16, Vec<(String, String)>, String) {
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
    let (head, body) = text.split_once("\r\n\r\n").expect("head/body");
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
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_owned()))
        .collect();
    (status, headers, body.to_owned())
}

async fn get_text(base: &str, path: &str) -> (u16, String) {
    let (st, _, body) = request(base, "GET", path, "text/plain", "").await;
    (st, body)
}

async fn register(base: &str, name: &str, host: &str) {
    let body = serde_json::json!({"name": name, "host": host}).to_string();
    let (st, _, raw) = request(base, "POST", "/api/v1/clients", "application/json", &body).await;
    assert_eq!(st, 201, "register {name}: {raw}");
}

async fn post_form(base: &str, path: &str, body: &str) -> (u16, String, String) {
    let (status, headers, body) = request(
        base,
        "POST",
        path,
        "application/x-www-form-urlencoded",
        body,
    )
    .await;
    let location = headers
        .iter()
        .find(|(k, _)| k == "location")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    (status, location, body)
}

/// Rilegge la pagina finché contiene `wanted`.
async fn wait_for(base: &str, path: &str, wanted: &str) -> String {
    for _ in 0..200 {
        let (status, body) = get_text(base, path).await;
        assert_eq!(status, 200, "{path}: {body}");
        if body.contains(wanted) {
            return body;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{path}: manca {wanted:?}");
}

#[tokio::test]
async fn removal_runs_only_after_its_preview_and_only_once() {
    let t = setup().await;
    register(&t.base, "client-01", "client-01.example.lan").await;

    let (status, _, body) =
        post_form(&t.base, "/clients/client-01/remove/run", "preview=nope").await;
    assert_eq!(status, 409, "{body}");

    let (status, location, body) = post_form(
        &t.base,
        "/clients/client-01/remove",
        "action=unmerge&atoms=dev-libs%2Falpha",
    )
    .await;
    assert_eq!(status, 303, "{body}");
    let page = wait_for(&t.base, &location, "Rimuovi dal client (1)").await;
    assert!(page.contains("dev-libs/alpha-1.2"), "{page}");

    let id = location.split("preview=").nth(1).expect("id");
    let form = format!("preview={id}");
    let (status, queue, body) = post_form(&t.base, "/clients/client-01/remove/run", &form).await;
    assert_eq!(status, 303, "{body}");
    assert!(queue.starts_with("/queue?job="), "{queue}");
    let (status, _, body) = post_form(&t.base, "/clients/client-01/remove/run", &form).await;
    assert_eq!(status, 409, "una sola esecuzione: {body}");

    let (_, jobs) = get_text(&t.base, "/api/v1/jobs").await;
    let jobs: Value = serde_json::from_str(&jobs).expect("json");
    let run = jobs
        .as_array()
        .expect("jobs")
        .iter()
        .find(|j| j["kind"] == "client-removal")
        .expect("job di rimozione")
        .to_string();
    assert!(run.contains("--unmerge") && !run.contains("--pretend"), "{run}");
}

#[tokio::test]
async fn empty_depclean_preview_cannot_be_run() {
    let t = setup().await;
    register(&t.base, "client-01", "client-01.example.lan").await;
    let (status, location, body) =
        post_form(&t.base, "/clients/client-01/remove", "action=depclean&atoms=").await;
    assert_eq!(status, 303, "{body}");
    wait_for(&t.base, &location, "Nessun pacchetto da rimuovere.").await;
    let id = location.split("preview=").nth(1).expect("id");
    let (status, _, body) = post_form(
        &t.base,
        "/clients/client-01/remove/run",
        &format!("preview={id}"),
    )
    .await;
    assert_eq!(status, 409, "{body}");

    let (status, _, body) =
        post_form(&t.base, "/clients/client-01/remove", "action=unmerge&atoms=").await;
    assert_eq!(status, 422, "{body}");
}

#[tokio::test]
async fn client_page_shows_the_ledger_read_from_the_client() {
    let t = setup().await;
    register(&t.base, "client-01", "client-01.example.lan").await;
    let page = wait_for(&t.base, "/clients/client-01", "0a1b2c").await;
    assert!(page.contains("Ledger sul client"), "{page}");
    assert!(page.contains("dev-libs/alpha-1.2"), "{page}");
}

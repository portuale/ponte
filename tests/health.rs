//! Integration test for `GET /health`.
//!
//! Spins up the real axum app on an ephemeral port and speaks plain
//! HTTP/1.1 over tokio TCP so no test-only HTTP client dependency is needed.

use std::time::Duration;

use ponte_daemon::{AppState, app, config::Config, jobs::JobManager};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Serve the app on `127.0.0.1:0`; return the base URL.
async fn spawn_app() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    // Point at a nonexistent binary: health must still return 200 with
    // `portuale_version == "unknown"` (never a 500).
    let config = Config {
        listen: addr.to_string(),
        portuale_bin: "/nonexistent-portuale-bin".to_owned(),
        sestante_bin: "sestante".to_owned(),
        max_jobs: 1,
        job_dir: std::env::temp_dir()
            .join("ponte-test-jobs")
            .to_string_lossy()
            .into_owned(),
        world_file: std::path::PathBuf::from("/nonexistent-world"),
        use_file: std::path::PathBuf::from("/nonexistent-package.use"),
        keywords_file: std::path::PathBuf::from("/nonexistent-package.keywords"),
        mask_file: std::path::PathBuf::from("/nonexistent-package.mask"),
        unmask_file: std::path::PathBuf::from("/nonexistent-package.unmask"),
        package_env_file: std::path::PathBuf::from("/nonexistent-package.env"),
        env_dir: std::path::PathBuf::from("/nonexistent-env"),
        make_conf: std::path::PathBuf::from("/nonexistent-make.conf"),
        make_profile: std::path::PathBuf::from("/nonexistent-make.profile"),
        log_dir: std::path::PathBuf::from("/nonexistent-log-dir"),
        clients_file: std::path::PathBuf::from("/nonexistent-clients.json"),
        pkgdir: None,
    };
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    tokio::spawn(async move {
        axum::serve(listener, app(AppState::new(config, jobs)))
            .await
            .expect("serve test app");
    });
    format!("http://{addr}")
}

/// Minimal HTTP/1.1 GET; returns `(status, json_body)`.
async fn get_json(base: &str, path: &str) -> (u16, Value) {
    let host = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host)
        .await
        .expect("connect test app");
    let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut raw))
        .await
        .expect("read timeout")
        .expect("read body");
    let text = String::from_utf8_lossy(&raw);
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
    let json: Value = serde_json::from_str(body).expect("health body is JSON");
    (status, json)
}

#[tokio::test]
async fn health_returns_ok() {
    let base = spawn_app().await;
    let (status, body) = get_json(&base, "/health").await;
    assert_eq!(status, 200);
    assert_eq!(body["ok"], true);
}

#[tokio::test]
async fn health_degrades_without_portuale_binary() {
    let base = spawn_app().await;
    let (status, body) = get_json(&base, "/health").await;
    assert_eq!(status, 200);
    assert_eq!(body["portuale_version"], "unknown");
}

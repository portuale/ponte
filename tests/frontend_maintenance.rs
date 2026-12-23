//! Applet che scrivono dalla pagina (P41): senza agent nulla parte, con
//! l'agent l'anteprima precede la cancellazione.
//!
//! Un solo test: le variabili d'ambiente sono del processo.

use std::time::Duration;

use ponte_daemon::{AppState, app, config::Config, jobs::JobManager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn request(base: &str, method: &str, path: &str, body: &str) -> (u16, String) {
    let host = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host).await.expect("connect");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).await.expect("write");
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut raw))
        .await
        .expect("read timeout")
        .expect("read");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("status");
    (status, text)
}

async fn serve() -> String {
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let state = AppState::new(config, jobs);
    tokio::spawn(async move {
        axum::serve(listener, app(state)).await.expect("serve");
    });
    base
}

#[tokio::test]
async fn maintenance_runs_only_on_the_agent_and_deletes_only_after_a_preview() {
    let dir = std::env::temp_dir().join(format!("ponte-maint-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    // SAFETY: the only test of this binary; set before the app is built.
    unsafe {
        std::env::set_var("PONTE_JOB_DIR", dir.join("jobs"));
        std::env::set_var("PONTE_PORTUALE_BIN", "/bin/false");
        std::env::set_var("PONTE_SESTANTE_BIN", "/bin/false");
        std::env::remove_var("PONTE_AGENT_SOCKET");
        std::env::remove_var("PONTE_AGENT_URL");
        std::env::remove_var("PONTE_AGENTS");
    }

    let alone = serve().await;
    for (path, body) in [
        ("/maintenance/eix-update", ""),
        ("/maintenance/eclean/preview", "applet=eclean-dist"),
        ("/maintenance/eclean/delete", "preview=x&confirm=on"),
        ("/maintenance/euse", "atom=a%2Fb&value=x"),
    ] {
        let (status, page) = request(&alone, "POST", path, body).await;
        assert_eq!(status, 409, "{path}: {page}");
    }
    let (status, page) = request(&alone, "GET", "/maintenance/eclean", "").await;
    assert_eq!(status, 200);
    assert!(page.contains("serve portuale-agent"), "{page}");

    // SAFETY: as above.
    unsafe { std::env::set_var("PONTE_AGENT_SOCKET", dir.join("agent.sock")) };
    let base = serve().await;
    let (_, tools) = request(&base, "GET", "/tools", "").await;
    assert!(tools.contains(r#"action="/maintenance/eix-update""#));
    assert!(tools.contains(r#"href="/maintenance/eclean""#));
    let (status, reply) = request(
        &base,
        "POST",
        "/maintenance/eclean/preview",
        "applet=eclean-pkg&deep=on",
    )
    .await;
    assert_eq!(status, 303, "{reply}");
    let id = reply
        .split("job=")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .expect("job id");
    let (_, job) = request(&base, "GET", &format!("/api/v1/jobs/{id}"), "").await;
    assert!(job.contains(r#""eclean-pkg","-p","-d"]"#), "{job}");
    // The agent socket does not answer, so the preview failed: nothing to
    // delete with it.
    let (status, _) = request(
        &base,
        "POST",
        "/maintenance/eclean/delete",
        &format!("preview={id}&confirm=on"),
    )
    .await;
    assert_eq!(status, 409);
    let (status, _) = request(
        &base,
        "POST",
        "/maintenance/eclean/preview",
        "applet=eix-update",
    )
    .await;
    assert_eq!(status, 404);
    let (status, _) = request(
        &base,
        "POST",
        "/maintenance/euse",
        "atom=a%2Fb&value=--pretend",
    )
    .await;
    assert_eq!(status, 422);
}

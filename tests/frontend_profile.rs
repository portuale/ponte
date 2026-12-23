//! Cambio profilo dalla pagina Configurazione (P36).
//!
//! Un solo test: le variabili d'ambiente sono del processo e qui nessun
//! altro test le legge.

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
async fn the_profile_change_is_confirmed_and_runs_only_on_the_agent() {
    let dir = std::env::temp_dir().join(format!("ponte-profile-page-{}", std::process::id()));
    let profiles = dir.join("repo/profiles");
    for (name, use_) in [("plain", "a"), ("desktop", "a b")] {
        std::fs::create_dir_all(profiles.join(name)).expect("dir");
        std::fs::write(
            profiles.join(name).join("make.defaults"),
            format!("USE=\"{use_}\"\n"),
        )
        .expect("defaults");
    }
    std::fs::write(profiles.join("repo_name"), "gentoo\n").expect("repo_name");
    std::fs::write(
        profiles.join("profiles.desc"),
        "amd64 plain stable\namd64 desktop exp\n",
    )
    .expect("desc");
    let link = dir.join("make.profile");
    std::os::unix::fs::symlink(profiles.join("plain"), &link).expect("link");
    // SAFETY: the only test of this binary; set before the app is built.
    unsafe {
        std::env::set_var("PONTE_MAKE_PROFILE", &link);
        std::env::set_var("PONTE_REPOS_CONF", dir.join("repos.conf"));
        std::env::set_var("PONTE_PROFILE_REPOS", dir.join("none"));
        std::env::set_var("PONTE_JOB_DIR", dir.join("jobs"));
        std::env::set_var("PONTE_PORTUALE_BIN", "/bin/false");
        std::env::remove_var("PONTE_AGENT_SOCKET");
        std::env::remove_var("PONTE_AGENT_URL");
        std::env::remove_var("PONTE_AGENTS");
    }

    let alone = serve().await;
    let (status, page) = request(&alone, "GET", "/config?s=make-conf", "").await;
    assert_eq!(status, 200);
    assert!(
        page.contains(r#"href="/config/profile?set=desktop""#),
        "{page}"
    );
    assert!(
        !page.contains("set=plain"),
        "the active one has no link: {page}"
    );
    let (status, page) = request(&alone, "GET", "/config/profile?set=desktop", "").await;
    assert_eq!(status, 200, "{page}");
    assert!(page.contains("Profilo sperimentale."), "{page}");
    assert!(page.contains(">b</td>"), "the gained flag: {page}");
    assert!(page.contains("serve portuale-agent"), "{page}");
    assert!(!page.contains("action=\"/config/profile\""), "{page}");
    let (status, _) = request(&alone, "POST", "/config/profile", "set=desktop").await;
    assert_eq!(status, 409);
    for unknown in ["plain", "nope", "--force"] {
        let (status, _) =
            request(&alone, "POST", "/config/profile", &format!("set={unknown}")).await;
        assert_eq!(status, 404, "{unknown}");
    }

    // SAFETY: as above.
    unsafe { std::env::set_var("PONTE_AGENT_SOCKET", dir.join("agent.sock")) };
    let with_agent = serve().await;
    let (_, page) = request(&with_agent, "GET", "/config/profile?set=desktop", "").await;
    assert!(page.contains("action=\"/config/profile\""), "{page}");
    let (status, reply) = request(&with_agent, "POST", "/config/profile", "set=desktop").await;
    assert_eq!(status, 303, "{reply}");
    let id = reply
        .split("job=")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .expect("job id");
    let (_, job) = request(&with_agent, "GET", &format!("/api/v1/jobs/{id}"), "").await;
    assert!(
        job.contains(r#""profile","set","desktop"]"#) && job.contains(r#""kind":"profile""#),
        "{job}"
    );
}

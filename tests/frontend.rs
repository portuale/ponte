//! Integration tests for the HTMX frontend (`GET /`, `/discover`,
//! `/installed`, `/updates`, `/queue`, `/config`, `/fragments/*`).
//!
//! Page shells render without any CLI backend; fragment endpoints degrade
//! to a 200 HTML error row when the eix cache is absent, so these tests
//! only override `PONTE_EIX_CACHE` (never the CLI binaries).
//!
//! Env vars are process-global: tests that touch them hold `ENV_LOCK` for
//! the whole body and restore previous values on drop (the `EnvGuard`
//! pattern from `src/config.rs`).

// The mutex serialises process-global env mutation across parallel tests;
// holding it across `.await` is the whole point, so the lint is silenced
// for this test-only file.
#![allow(clippy::await_holding_lock)]

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use ponte_daemon::agent::AgentLink;
use ponte_daemon::config::AgentConfig;
use ponte_daemon::{AppState, app, config::Config, jobs::JobManager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

static ENV_LOCK: Mutex<()> = Mutex::new(());

const KEYS: &[&str] = &["PONTE_EIX_CACHE", "PONTE_TIMESTAMP_CHK"];

struct TestApp {
    base: String,
    _lock: Option<MutexGuard<'static, ()>>,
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

/// Boot the app. `with_cache` points `PONTE_EIX_CACHE` at a scratch
/// file (present) or `/nonexistent` (absent); `None` leaves the env alone
/// (page shells never read it).
async fn setup(cache: Option<bool>) -> TestApp {
    boot(cache, None).await
}

/// [`setup`] with the agent link replaced (sidebar status tests).
async fn boot(cache: Option<bool>, agent: Option<AgentLink>) -> TestApp {
    let (lock, saved) = match cache {
        Some(_) => {
            // Recover from poisoning: a failed sibling test panics while
            // holding the lock, but `setup` re-establishes every key
            // below, so the state is deterministic either way.
            let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
            (Some(lock), saved)
        }
        None => (None, Vec::new()),
    };
    if let Some(with_cache) = cache {
        let dir: std::path::PathBuf = std::env::temp_dir().join(format!(
            "ponte-frontend-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("test dir");
        let cache_path = dir.join("portage.eix");
        if with_cache {
            std::fs::write(&cache_path, "fake-eix-cache").expect("cache file");
        }
        // SAFETY: env is locked for the whole test body via the guard.
        unsafe {
            std::env::set_var(
                "PONTE_EIX_CACHE",
                cache_path.to_str().unwrap_or("/nonexistent-ponte-eix"),
            );
        }
        if !with_cache {
            // Point at a path that surely does not exist.
            unsafe {
                std::env::set_var(
                    "PONTE_EIX_CACHE",
                    dir.join("definitely-missing.eix").to_str().unwrap(),
                );
            }
        }
    }
    let config = Config {
        listen: "127.0.0.1:0".to_owned(),
        portuale_bin: "/nonexistent-portuale-bin".to_owned(),
        sestante_bin: "/nonexistent-sestante-bin".to_owned(),
        max_jobs: 1,
        job_dir: std::env::temp_dir()
            .join("ponte-test-jobs-frontend")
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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let state = AppState::new(config, jobs);
        let state = match agent {
            Some(link) => state.with_agent(link),
            None => state,
        };
        axum::serve(listener, app(state))
            .await
            .expect("serve test app");
    });
    TestApp {
        base: format!("http://{addr}"),
        _lock: lock,
        saved,
    }
}

/// Minimal HTTP/1.1 GET; returns `(status, content_type, body)`.
async fn get_html_full(base: &str, path: &str) -> (u16, String, String) {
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
    let content_type = head
        .lines()
        .skip(1)
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.trim().to_owned())
        .unwrap_or_default();
    (status, content_type, body.to_owned())
}

async fn get_html(base: &str, path: &str) -> String {
    let (status, _, body) = get_html_full(base, path).await;
    assert_eq!(status, 200, "GET {path} must be 200");
    body
}

async fn post_form(base: &str, path: &str, body: &str) -> (u16, serde_json::Value) {
    let host = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host)
        .await
        .expect("connect test app");
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut raw))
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
    let json: serde_json::Value = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test]
async fn write_apis_accept_plain_forms() {
    // No-JS degradation proof: plain forms post urlencoded and get the
    // same 202/422 contract as the JSON API (no subprocess is spawned
    // for invalid atoms).
    let t = setup(None).await;
    let (status, body) = post_form(
        &t.base,
        "/api/v1/operations/install",
        "atom=sys-apps%2Fhello&usepkg=true",
    )
    .await;
    assert_eq!(status, 202, "form install must be async: {body}");
    assert!(body["job_id"].as_str().is_some_and(|id| !id.is_empty()));
    let (status, body) =
        post_form(&t.base, "/api/v1/operations/remove", "atom=%3B+rm+-rf+%2F").await;
    assert_eq!(status, 422, "form remove must validate: {body}");
    assert_eq!(body["error"]["code"], "invalid_atom");
}

#[tokio::test]
async fn discover_has_htmx_fragment() {
    let t = setup(None).await;
    let html = get_html(&t.base, "/discover").await;
    assert!(html.contains("hx-get=\"/fragments/search-rows\""));
}

#[tokio::test]
async fn shell_has_sidebar_links() {
    let t = setup(None).await;
    for path in [
        "/",
        "/discover",
        "/installed",
        "/updates",
        "/queue",
        "/config",
    ] {
        let html = get_html(&t.base, path).await;
        for link in [
            "href=\"/discover\"",
            "href=\"/installed\"",
            "href=\"/updates\"",
            "href=\"/queue\"",
            "href=\"/config\"",
        ] {
            assert!(html.contains(link), "GET {path} missing sidebar {link}");
        }
        assert!(
            html.contains("htmx"),
            "GET {path} must load htmx for progressive enhancement"
        );
    }
}

#[tokio::test]
async fn queue_has_polling_and_log_window() {
    // Queue page redesign (see `tests/frontend_ops.rs` for the details):
    // the job list polls its fragment, an unknown `?job=` is a 404 page.
    let t = setup(None).await;
    let html = get_html(&t.base, "/queue").await;
    assert!(html.contains("hx-get=\"/fragments/queue-list"));
    assert!(html.contains("every 3s"), "queue list must poll");
    let (status, _, html) = get_html_full(&t.base, "/queue?job=01JTESTJOB0000000000000000").await;
    assert_eq!(status, 404);
    assert!(html.contains("Job non trovato"));
}

#[tokio::test]
async fn config_has_atomic_forms() {
    let t = setup(None).await;
    let html = get_html(&t.base, "/config").await;
    assert!(html.contains("action=\"/config/world\""), "world form");
    let html = get_html(&t.base, "/config?s=use").await;
    assert!(html.contains("action=\"/config/use\""), "use form");
}

#[tokio::test]
async fn pages_degrade_without_js() {
    // No-JS degradation: every state-changing control is a plain form
    // (`method="post"` + `action=`) that works without htmx; htmx only
    // enhances via `hx-post`. Discover searches through a plain GET form;
    // its Installa/Rimuovi POST forms live in the detail fragment; the
    // queue's Cancel/Retry forms render inside `/fragments/jobs` whenever
    // a cancellable/retryable job exists.
    let t = setup(None).await;
    let html = get_html(&t.base, "/discover").await;
    assert!(
        html.contains("<form method=\"get\" action=\"/discover\""),
        "GET /discover must carry a plain search form for no-JS"
    );
    for path in ["/updates", "/config"] {
        let html = get_html(&t.base, path).await;
        assert!(
            html.contains("method=\"post\""),
            "GET {path} must carry plain POST forms for no-JS"
        );
    }
    let detail = get_html(&t.base, "/fragments/package-detail?cp=app-shells/bash").await;
    assert!(
        detail.contains("method=\"post\""),
        "package detail must degrade to plain POST forms"
    );
}

#[tokio::test]
async fn fragments_are_html_partials() {
    let t = setup(Some(false)).await;
    for path in [
        "/fragments/search-rows?q=vim",
        "/fragments/package-detail?cp=app-shells/bash",
        "/fragments/jobs",
        "/fragments/installed-rows",
    ] {
        let (status, content_type, _) = get_html_full(&t.base, path).await;
        assert_eq!(status, 200, "GET {path} must be 200 even degraded");
        assert!(
            content_type.contains("text/html"),
            "GET {path} must be HTML, got {content_type:?}"
        );
    }
    // Degraded search explains the missing cache (spec §2: hint eix-update).
    let (_, _, body) = get_html_full(&t.base, "/fragments/search-rows?q=vim").await;
    assert!(
        body.contains("eix-update"),
        "degraded search-rows must hint at eix-update: {body:?}"
    );
}

#[tokio::test]
async fn style_is_served() {
    let t = setup(None).await;
    let (status, content_type, body) = get_html_full(&t.base, "/static/style.css").await;
    assert_eq!(status, 200);
    assert!(
        content_type.contains("text/css"),
        "style.css must be CSS, got {content_type:?}"
    );
    assert!(!body.trim().is_empty());
}

#[tokio::test]
async fn shell_vendors_js_same_origin() {
    // Offline-safe shell: htmx + SSE ext load from `/static/*`, never a CDN.
    let t = setup(None).await;
    let html = get_html(&t.base, "/").await;
    assert!(html.contains("/static/htmx.min.js"));
    assert!(html.contains("/static/htmx-ext-sse.js"));
    assert!(
        !html.contains("unpkg.com"),
        "shell must not reference a remote CDN: {html:?}"
    );
    for (path, marker) in [
        ("/static/htmx.min.js", "defineExtension"),
        ("/static/htmx-ext-sse.js", "EventSource"),
    ] {
        let (status, content_type, body) = get_html_full(&t.base, path).await;
        assert_eq!(status, 200, "GET {path} must be served");
        assert!(
            content_type.contains("javascript"),
            "GET {path} must be JS, got {content_type:?}"
        );
        assert!(
            body.contains(marker),
            "GET {path} must be the vendored library"
        );
    }
}

#[tokio::test]
async fn sidebar_links_tools_and_shell() {
    let t = setup(None).await;
    let html = get_html(&t.base, "/").await;
    for link in ["href=\"/tools\"", "href=\"/shell\""] {
        assert!(html.contains(link), "sidebar missing {link}");
    }
    assert!(html.contains("hx-get=\"/fragments/queue-dock\""));
    let dock = get_html(&t.base, "/fragments/queue-dock").await;
    assert!(dock.contains("Apri coda"));
}

#[tokio::test]
async fn tools_page_lists_applet_classes() {
    let t = setup(None).await;
    let html = get_html(&t.base, "/tools").await;
    for needle in [
        "Strumenti",
        "tg-ro",
        "sola lettura",
        "tg-root",
        "tg-tty",
        "in arrivo",
        "qfile",
        "dispatch-conf",
    ] {
        assert!(html.contains(needle), "/tools missing {needle}");
    }
}

#[tokio::test]
async fn shell_page_agent_unavailable_loads_xterm_only_there() {
    let t = setup(None).await;
    let html = get_html(&t.base, "/shell").await;
    assert!(html.contains("agent non disponibile"));
    assert!(html.contains("non configurato"));
    assert!(
        !html.contains("/shell/root"),
        "no way to start a shell without the agent"
    );
    assert!(html.contains("/static/xterm.js"));
    assert!(html.contains("/static/xterm.css"));
    assert!(html.contains("/static/xterm-addon-fit.js"));
    let other = get_html(&t.base, "/tools").await;
    assert!(!other.contains("xterm"), "xterm must load on /shell only");
}

#[tokio::test]
async fn ponte_js_and_xterm_assets_are_served() {
    let t = setup(None).await;
    for (path, ctype, marker) in [
        ("/static/ponte.js", "javascript", "ponte-log"),
        ("/static/xterm.js", "javascript", "xterm"),
        ("/static/xterm-addon-fit.js", "javascript", "FitAddon"),
        ("/static/xterm-addon-webgl.js", "javascript", "WebglAddon"),
        ("/static/xterm.css", "text/css", "xterm"),
    ] {
        let (status, content_type, body) = get_html_full(&t.base, path).await;
        assert_eq!(status, 200, "GET {path}");
        assert!(content_type.contains(ctype), "{path}: {content_type:?}");
        assert!(body.contains(marker), "{path} missing {marker}");
    }
    let html = get_html(&t.base, "/").await;
    assert!(html.contains("type=\"module\" src=\"/static/ponte.js\""));
}

fn set_mtime(path: &str, secs: u64) {
    let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap();
}

#[tokio::test]
async fn sidebar_status_reads_eix_mtime_and_timestamp_chk() {
    let t = setup(Some(true)).await;
    let eix = std::env::var("PONTE_EIX_CACHE").unwrap();
    set_mtime(&eix, 1_780_000_000); // 2026-05-28 20:26 UTC
    let chk = format!("{eix}.timestamp.chk");
    std::fs::write(&chk, "Fri, 04 Dec 2026 08:08:01 +0200\n").unwrap();
    // SAFETY: env locked by the TestApp guard; restored on drop.
    unsafe { std::env::set_var("PONTE_TIMESTAMP_CHK", &chk) };
    let html = get_html(&t.base, "/fragments/sidebar-status").await;
    assert!(
        html.contains("eix: aggiornata il 2026-05-28 20:26 UTC"),
        "{html}"
    );
    assert!(html.contains("ultimo sync: 2026-12-04 06:08 UTC"), "{html}");
    assert!(html.contains(" fa)"), "{html}");

    // Unparseable body: fall back to the file mtime.
    std::fs::write(&chk, "not a date").unwrap();
    set_mtime(&chk, 1_780_000_000);
    let html = get_html(&t.base, "/fragments/sidebar-status").await;
    assert!(html.contains("ultimo sync: 2026-05-28 20:26 UTC"), "{html}");
}

#[tokio::test]
async fn sidebar_status_missing_files() {
    let t = setup(Some(false)).await;
    unsafe { std::env::set_var("PONTE_TIMESTAMP_CHK", "/nonexistent-ponte-timestamp.chk") };
    let html = get_html(&t.base, "/fragments/sidebar-status").await;
    assert!(html.contains("eix: cache assente"), "{html}");
    assert!(html.contains("class=\"warn\""), "{html}");
    assert!(html.contains("ultimo sync: sconosciuto"), "{html}");
    let page = get_html(&t.base, "/").await;
    assert!(page.contains("hx-get=\"/fragments/sidebar-status\""));
}

fn agent_at(socket: std::path::PathBuf) -> AgentLink {
    AgentLink::from_config(&AgentConfig {
        socket: Some(socket),
        ..AgentConfig::default()
    })
}

#[tokio::test]
async fn sidebar_agent_not_configured() {
    let t = boot(
        Some(true),
        Some(AgentLink::from_config(&AgentConfig::default())),
    )
    .await;
    let html = get_html(&t.base, "/fragments/sidebar-status").await;
    assert!(html.contains("portuale-agent non configurato"), "{html}");
    assert!(html.contains("dot dot-off"), "{html}");
}

#[tokio::test]
async fn sidebar_agent_unreachable() {
    let missing = std::env::temp_dir().join(format!("ponte-no-agent-{}.sock", std::process::id()));
    let t = boot(Some(true), Some(agent_at(missing))).await;
    let html = get_html(&t.base, "/fragments/sidebar-status").await;
    assert!(html.contains("portuale-agent non raggiungibile"), "{html}");
    assert!(html.contains("dot dot-off"), "{html}");
}

#[tokio::test]
async fn sidebar_agent_up_counts_active_jobs() {
    use portuale_agent_proto::{JobId, JobInfo, JobState, Request, Response};
    use portuale_agent_proto::{decode_json, encode_json, read_frame, write_frame};
    let sock = std::env::temp_dir().join(format!("ponte-agent-up-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&sock);
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let info = |id: &str, state| JobInfo {
        job: JobId::new(id),
        state,
        argv: vec!["/usr/bin/emerge".into()],
        user_extra: None,
        cols: 80,
        rows: 24,
        created_at_ms: 1,
        started_at_ms: None,
        ended_at_ms: None,
        exit: None,
        total_lines: 0,
        last_event: None,
    };
    let jobs = vec![
        info("a", JobState::Running),
        info("b", JobState::Queued),
        info("c", JobState::Done),
    ];
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            let jobs = jobs.clone();
            tokio::spawn(async move {
                while let Ok(p) = read_frame(&mut s).await {
                    assert_eq!(decode_json::<Request>(&p).unwrap(), Request::List);
                    let reply = encode_json(&Response::List { jobs: jobs.clone() }).unwrap();
                    if write_frame(&mut s, &reply).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    let t = boot(Some(true), Some(agent_at(sock.clone()))).await;
    let html = get_html(&t.base, "/fragments/sidebar-status").await;
    assert!(
        html.contains("portuale-agent raggiungibile · 3 job, 2 attivi"),
        "{html}"
    );
    assert!(!html.contains("dot-off"), "{html}");
    std::fs::remove_file(sock).ok();
}

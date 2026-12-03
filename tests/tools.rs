//! `/tools/{slug}` applets: inline runs, jobs, validation. `sestante` is a
//! stub script that logs its argv. Env vars are process-global, hence
//! `ENV_LOCK`.

#![allow(clippy::await_holding_lock)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use ponte_daemon::{AppState, app, config::Config, jobs::JobManager};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

static ENV_LOCK: Mutex<()> = Mutex::new(());
const KEYS: &[&str] = &["PONTE_PORTUALE_BIN", "PONTE_SESTANTE_BIN", "PONTE_JOB_DIR"];

struct TestApp {
    base: String,
    dir: PathBuf,
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<String>)>,
}

impl Drop for TestApp {
    fn drop(&mut self) {
        // SAFETY: the lock is still held during drop.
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
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir = std::env::temp_dir().join(format!(
        "ponte-tools-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let stub = format!(
        "#!/bin/bash\necho \"$@\" >> \"{d}/argv.log\"\n\
         if [[ \"$1\" == fail ]]; then echo boom >&2; exit 3; fi\n\
         echo \"out <b>$*</b>\"; exit 0\n",
        d = dir.display()
    );
    let bin = dir.join("sestante");
    std::fs::write(&bin, stub).unwrap();
    let mut p = std::fs::metadata(&bin).unwrap().permissions();
    p.set_mode(0o755);
    std::fs::set_permissions(&bin, p).unwrap();
    // SAFETY: env is locked for the whole test body via the guard.
    unsafe {
        for k in KEYS {
            std::env::remove_var(k);
        }
        std::env::set_var("PONTE_PORTUALE_BIN", dir.join("portuale"));
        std::env::set_var("PONTE_SESTANTE_BIN", &bin);
        std::env::set_var("PONTE_JOB_DIR", dir.join("jobs"));
    }
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app(AppState::new(config, jobs)))
            .await
            .unwrap();
    });
    TestApp {
        base: format!("http://{addr}"),
        dir,
        _lock: lock,
        saved,
    }
}

struct Resp {
    status: u16,
    location: Option<String>,
    body: String,
}

async fn request(base: &str, method: &str, path: &str, body: &str) -> Resp {
    let host = base.trim_start_matches("http://");
    let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut raw))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    let location = head.lines().find_map(|l| {
        l.to_lowercase()
            .starts_with("location:")
            .then(|| l[9..].trim().to_owned())
    });
    Resp {
        status,
        location,
        body: body.to_owned(),
    }
}

async fn get(t: &TestApp, path: &str) -> Resp {
    request(&t.base, "GET", path, "").await
}

fn argv_log(t: &TestApp) -> String {
    std::fs::read_to_string(t.dir.join("argv.log")).unwrap_or_default()
}

#[tokio::test]
async fn inline_applet_shows_output_and_command_escaped() {
    let t = setup().await;
    let r = get(&t, "/tools/depends?arg=app-shells/bash&run=1").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("$ sestante equery depends app-shells/bash"));
    assert!(
        r.body.contains("out &#60;b&#62;equery depends"),
        "{}",
        r.body
    );
    assert!(!r.body.contains("<b>equery"));
    assert_eq!(argv_log(&t), "equery depends app-shells/bash\n");
}

#[tokio::test]
async fn qfile_and_qlop_argv() {
    let t = setup().await;
    assert_eq!(get(&t, "/tools/qfile?path=/usr/bin/ssh").await.status, 200);
    assert_eq!(get(&t, "/tools/qlop?run=1").await.status, 200);
    assert_eq!(
        get(&t, "/tools/qlop?flag=-t&arg=app-shells/bash")
            .await
            .status,
        200
    );
    assert_eq!(
        argv_log(&t),
        "qfile /usr/bin/ssh\nqlop --lastmerge\nqlop --time app-shells/bash\n"
    );
}

#[tokio::test]
async fn bad_input_never_spawns() {
    let t = setup().await;
    let r = get(&t, "/tools/eshowkw?arg=a/b%3Brm").await;
    assert_eq!(r.status, 422);
    assert!(r.body.contains("role=\"alert\""));
    let r = get(&t, "/api/v1/tools/eshowkw?arg=a/b%3Brm").await;
    assert_eq!(r.status, 422);
    let j: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(j["error"]["code"], "invalid_arg");
    for p in [
        "/api/v1/tools/qfile?arg=../etc/passwd",
        "/api/v1/tools/qfile?arg=/usr/../etc/passwd",
        "/api/v1/tools/qfile?arg=relative",
        "/api/v1/tools/qfile?arg=--help",
        "/api/v1/tools/qlop?flag=-n",
        "/api/v1/tools/qsize?arg=-f",
    ] {
        assert_eq!(get(&t, p).await.status, 422, "{p}");
    }
    assert_eq!(argv_log(&t), "");
}

#[tokio::test]
async fn api_returns_command_exit_stdout() {
    let t = setup().await;
    let r = get(&t, "/api/v1/tools/qsize?arg=app-shells/bash").await;
    assert_eq!(r.status, 200);
    let j: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(j["command"], "sestante qsize app-shells/bash");
    assert_eq!(j["exit"], 0);
    assert!(
        j["stdout"]
            .as_str()
            .unwrap()
            .contains("qsize app-shells/bash")
    );
    assert_eq!(j["stderr_tail"], "");
    // Long applets are not served inline.
    assert_eq!(get(&t, "/api/v1/tools/qcheck").await.status, 404);
}

#[tokio::test]
async fn long_applets_enqueue_jobs() {
    let t = setup().await;
    for (slug, body, expect) in [
        ("qcheck", "arg=app-shells/bash", "qcheck app-shells/bash\n"),
        ("revdep-rebuild", "", "revdep-rebuild --pretend\n"),
    ] {
        let r = request(&t.base, "POST", &format!("/tools/{slug}/job"), body).await;
        assert_eq!(r.status, 303, "{slug}");
        assert!(r.location.unwrap().starts_with("/queue?job="));
        for _ in 0..50 {
            if argv_log(&t).contains(expect) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(argv_log(&t).contains(expect), "{slug}: {}", argv_log(&t));
    }
    let r = request(&t.base, "POST", "/tools/qcheck/job", "arg=x%7Cy").await;
    assert_eq!(r.status, 422);
    assert_eq!(
        request(&t.base, "POST", "/tools/qlist/job", "arg=a/b")
            .await
            .status,
        404
    );
}

#[tokio::test]
async fn elogv_page_redirects_to_logs_but_api_still_works() {
    let t = setup().await;
    let r = get(&t, "/tools/elogv").await;
    assert_eq!(r.status, 303);
    assert_eq!(r.location.as_deref(), Some("/logs"));
    let r = get(&t, "/api/v1/tools/elogv").await;
    assert_eq!(r.status, 200);
    let j: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(j["command"], "sestante elogv");
    assert_eq!(argv_log(&t), "elogv\n");
}

#[tokio::test]
async fn unknown_slug_is_404() {
    let t = setup().await;
    assert_eq!(get(&t, "/tools/nope").await.status, 404);
    assert_eq!(get(&t, "/api/v1/tools/nope").await.status, 404);
    assert_eq!(
        request(&t.base, "POST", "/tools/nope/job", "").await.status,
        404
    );
}

#[tokio::test]
async fn tools_page_enables_only_readonly_buttons() {
    let t = setup().await;
    let html = get(&t, "/tools").await.body;
    for slug in [
        "qlist",
        "depends",
        "eshowkw",
        "qsize",
        "qlop",
        "qcheck",
        "revdep-rebuild",
    ] {
        assert!(
            html.contains(&format!("href=\"/tools/{slug}\"")),
            "missing link {slug}"
        );
    }
    // elogv moved to the dedicated Log page.
    assert!(html.contains("href=\"/logs\""));
    assert!(!html.contains("href=\"/tools/elogv\""));
    assert!(html.contains("action=\"/tools/qfile\""));
    // Root / soon cards stay disabled.
    assert!(html.matches("type=\"button\" disabled").count() >= 5);
    assert!(!html.contains("type=\"button\">Apri"));
    assert!(!html.contains("type=\"button\">Esegui"));
}

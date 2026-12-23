//! `/logs` page and `/api/v1/logs/*`: `sestante` is a stub script serving
//! a canned `elogv --json` listing; the log directory is a temp dir.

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
    "PONTE_PORTUALE_BIN",
    "PONTE_SESTANTE_BIN",
    "PONTE_JOB_DIR",
    "PONTE_LOG_DIR",
    "ROOT",
];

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
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn entry(cpv: &str, date: &str, i: u32, w: u32, e: u32, l: u32, q: u32) -> String {
    format!(
        "{{\"cpv\":\"{cpv}\",\"date\":\"{date}\",\"counts\":{{\"INFO\":{i},\"WARN\":{w},\"ERROR\":{e},\"LOG\":{l},\"QA\":{q}}}}}\n"
    )
}

async fn setup() -> TestApp {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir = std::env::temp_dir().join(format!(
        "ponte-logs-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let logs = dir.join("portage");
    std::fs::create_dir_all(logs.join("elog/dev-libs")).unwrap();
    std::fs::create_dir_all(logs.join("elog/net-proxy")).unwrap();
    std::fs::write(
        logs.join("elog/dev-libs/foo-1.0:20261008-151107.log"),
        "LOG: install\nall good <b>\nWARN: postinst\n\u{1b}[31mdeprecated\u{1b}[0m thing\nQA: qa\nbad QA\n",
    )
    .unwrap();
    std::fs::write(logs.join("secret.txt"), "TOPSECRET").unwrap();
    // Listing: 250 plain entries (older) + 3 interesting ones (newest).
    let mut listing = String::new();
    listing += &entry("dev-libs/foo-1.0", "2026-10-08 15:11:07", 0, 1, 0, 1, 1);
    listing += &entry("net-proxy/squid-7.7", "2026-10-08 14:25:43", 0, 0, 2, 0, 0);
    listing += &entry("net-proxy/nginx-1", "2026-10-07 10:00:00", 1, 0, 0, 1, 0);
    for n in 0..250 {
        listing += &entry(
            &format!("dev-libs/bulk{n}-1"),
            "2025-01-01 00:00:00",
            0,
            0,
            0,
            1,
            0,
        );
    }
    listing += "garbage line\n";
    std::fs::write(dir.join("listing.ndjson"), listing).unwrap();
    // Build logs.
    std::fs::write(
        logs.join("dev-libs:foo-1.0:20261005-144735.log"),
        "\u{1b}[32m * \u{1b}[39;49;00mPackage: dev-libs/foo-1.0\n<script>alert(1)</script>\n",
    )
    .unwrap();
    std::fs::write(
        logs.join("app-misc:bar-2:20261006-100000.log"),
        (1..=1000)
            .map(|i| format!("line {i} ERROR?\n"))
            .collect::<String>(),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("root/var/log")).unwrap();
    std::fs::write(
        dir.join("root/var/log/emerge.log"),
        "1 >>> emerge (1 of 1)\n",
    )
    .unwrap();
    std::fs::write(logs.join("notes.log"), "not a build log").unwrap();
    std::os::unix::fs::symlink(
        logs.join("secret.txt"),
        logs.join("x:y-1:20260101-000000.log"),
    )
    .unwrap();
    let stub = format!(
        "#!/bin/bash\necho \"$@\" >> \"{d}/argv.log\"\n\
         case \"$1\" in\n\
         elogv) if [[ \"$2 $3\" == \"--json -f\" ]]; then grep -F -- \"$4\" \"{d}/listing.ndjson\"; \
                else cat \"{d}/listing.ndjson\"; fi ;;\n\
         qlop) [[ -e \"{d}/nothing\" ]] && exit 1; echo \"qlop out <i>$*</i>\" ;;\n\
         esac\n[[ -e \"{d}/nothing\" ]] && exit 1\nexit 0\n",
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
        std::env::set_var("PONTE_LOG_DIR", &logs);
        // `sestante qlop` reads `$ROOT/var/log/emerge.log`.
        std::env::set_var("ROOT", dir.join("root"));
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
    body: String,
}

async fn get(t: &TestApp, path: &str) -> Resp {
    let host = t.base.trim_start_matches("http://");
    let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut raw))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    Resp {
        status,
        body: body.to_owned(),
    }
}

fn argv_log(t: &TestApp) -> String {
    std::fs::read_to_string(t.dir.join("argv.log")).unwrap_or_default()
}

#[tokio::test]
async fn elog_list_paginates_and_links() {
    let t = setup().await;
    let r = get(&t, "/logs").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("class=\"nav active on\""));
    assert!(r.body.contains("253 messaggi"), "{}", r.body);
    assert!(r.body.contains("Pagina 1 di 3"));
    assert!(
        r.body
            .contains("href=\"/logs/elog?cpv=dev-libs%2Ffoo-1.0&amp;date=20261008-151107\"")
            || r.body
                .contains("href=\"/logs/elog?cpv=dev-libs%2Ffoo-1.0&#38;date=20261008-151107\"")
    );
    assert!(r.body.contains("lg-warn"));
    assert!(r.body.contains("rel=\"next\"") && !r.body.contains("rel=\"prev\""));
    let r = get(&t, "/logs?s=elog&page=3").await;
    assert!(r.body.contains("Pagina 3 di 3") && r.body.contains("rel=\"prev\""));
    assert!(!r.body.contains("rel=\"next\""));
    // Out-of-range / junk pages clamp instead of failing.
    assert!(
        get(&t, "/logs?page=999")
            .await
            .body
            .contains("Pagina 3 di 3")
    );
    assert!(
        get(&t, "/logs?page=abc")
            .await
            .body
            .contains("Pagina 1 di 3")
    );
}

#[tokio::test]
async fn elog_filters() {
    let t = setup().await;
    let r = get(&t, "/logs?level=warn").await;
    assert!(r.body.contains("1 messaggi") && r.body.contains("dev-libs/foo-1.0"));
    assert!(!r.body.contains("squid"));
    let r = get(&t, "/logs?level=error").await;
    assert!(r.body.contains("net-proxy/squid-7.7") && !r.body.contains("foo-1.0"));
    let r = get(&t, "/logs?level=qa").await;
    assert!(r.body.contains("foo-1.0") && !r.body.contains("squid"));
    let r = get(&t, "/logs?q=nginx").await;
    assert!(r.body.contains("1 messaggi") && r.body.contains("net-proxy/nginx-1"));
    assert!(argv_log(&t).contains("elogv --json -f nginx\n"));
    let r = get(&t, "/logs?q=nginx&level=error").await;
    assert!(r.body.contains("0 messaggi") && r.body.contains("Nessun messaggio"));
}

#[tokio::test]
async fn bad_filters_never_spawn() {
    let t = setup().await;
    for p in [
        "/logs?level=bogus",
        "/logs?q=-f",
        "/logs?q=a%3Bb",
        "/logs?q=a%20b",
        "/api/v1/logs/elog?level=x",
        "/api/v1/logs/elog?q=--help",
    ] {
        assert_eq!(get(&t, p).await.status, 422, "{p}");
    }
    assert_eq!(argv_log(&t), "");
    let r = get(&t, "/api/v1/logs/elog?q=%24x").await;
    let j: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(j["error"]["code"], "invalid_arg");
}

#[tokio::test]
async fn elog_api_shape() {
    let t = setup().await;
    let r = get(&t, "/api/v1/logs/elog?level=warn").await;
    assert_eq!(r.status, 200);
    let j: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(j["total"], 1);
    assert_eq!(j["page"], 1);
    assert_eq!(j["per_page"], 100);
    assert_eq!(j["items"][0]["cpv"], "dev-libs/foo-1.0");
    assert_eq!(j["items"][0]["counts"]["WARN"], 1);
    let j: Value = serde_json::from_str(&get(&t, "/api/v1/logs/elog?page=3").await.body).unwrap();
    assert_eq!(j["total"], 253);
    assert_eq!(j["items"].as_array().unwrap().len(), 53);
}

#[tokio::test]
async fn elog_viewer_labels_blocks_and_escapes() {
    let t = setup().await;
    let r = get(&t, "/logs/elog?cpv=dev-libs%2Ffoo-1.0&date=20261008-151107").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("LOG:") && r.body.contains("WARN:") && r.body.contains("QA:"));
    assert!(r.body.contains("lv-warn") && r.body.contains("lv-qa"));
    assert!(r.body.contains("all good &#60;b&#62;"), "{}", r.body);
    assert!(!r.body.contains("all good <b>"));
    assert!(!r.body.contains('\u{1b}'));
    assert!(r.body.contains("deprecated"));
}

#[tokio::test]
async fn elog_viewer_rejects_traversal_and_unknown() {
    let t = setup().await;
    for p in [
        "/logs/elog?cpv=dev-libs%2F..%2F..%2Fsecret&date=20261008-151107",
        "/logs/elog?cpv=..%2Fdev-libs%2Ffoo-1.0&date=20261008-151107",
        "/logs/elog?cpv=dev-libs%2Ffoo-1.0&date=../../secret",
        "/logs/elog?cpv=dev-libs%2Ffoo-1.0",
        "/logs/elog",
    ] {
        assert_eq!(get(&t, p).await.status, 422, "{p}");
    }
    for p in [
        "/logs/elog?cpv=dev-libs%2Ffoo-1.0&date=20200101-000000",
        "/logs/elog?cpv=dev-libs%2Fnope-1&date=20261008-151107",
        "/logs/elog?cpv=nocat%2Ffoo-1.0&date=20261008-151107",
    ] {
        assert_eq!(get(&t, p).await.status, 404, "{p}");
    }
}

#[tokio::test]
async fn build_list_newest_first_only_valid_names() {
    let t = setup().await;
    let r = get(&t, "/logs?s=build").await;
    assert_eq!(r.status, 200);
    let a = r.body.find("app-misc/bar-2").expect("bar");
    let b = r.body.find("dev-libs/foo-1.0").expect("foo");
    assert!(a < b, "newest first");
    assert!(!r.body.contains("notes.log") && !r.body.contains("TOPSECRET"));
    // The symlink (not a regular file) is skipped.
    assert!(!r.body.contains("y-1"));
    assert!(r.body.contains("2026-10-06 10:00:00"));
    let j: Value = serde_json::from_str(&get(&t, "/api/v1/logs/build").await.body).unwrap();
    assert_eq!(j["total"], 2);
    assert_eq!(j["items"][0]["name"], "app-misc:bar-2:20261006-100000.log");
    assert!(j["items"][0]["size"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn build_viewer_colours_escapes_and_tails() {
    let t = setup().await;
    let r = get(&t, "/logs/build?f=dev-libs:foo-1.0:20261005-144735.log").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("<span class=\"ansi-c2\"> * </span>Package"));
    assert!(r.body.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(!r.body.contains("<script>alert"));
    // Tail: last 400 of 1000 lines.
    let r = get(&t, "/logs/build?f=app-misc:bar-2:20261006-100000.log").await;
    assert!(r.body.contains("line 1000 ") && r.body.contains("line 601 "));
    assert!(!r.body.contains("line 600 "));
    assert!(r.body.contains("Ultime 400 righe") && r.body.contains("all=1"));
    let r = get(&t, "/logs/build?f=app-misc:bar-2:20261006-100000.log&all=1").await;
    assert!(r.body.contains("line 1 ") && r.body.contains("1000 righe"));
}

#[tokio::test]
async fn build_viewer_search_and_validation() {
    let t = setup().await;
    let r = get(
        &t,
        "/logs/build?f=app-misc:bar-2:20261006-100000.log&q=LINE%20999",
    )
    .await;
    assert!(r.body.contains("1 righe corrispondenti"), "{}", r.body);
    assert!(r.body.contains("<mark>line 999</mark>"));
    let r = get(
        &t,
        "/logs/build?f=dev-libs:foo-1.0:20261005-144735.log&q=%3Cscript%3E",
    )
    .await;
    assert!(r.body.contains("<mark>&lt;script&gt;</mark>"), "{}", r.body);
    // Validation: bad names are 422, unknown valid names 404, nothing leaks.
    for p in [
        "/logs/build?f=../secret.txt",
        "/logs/build?f=%2Fetc%2Fpasswd",
        "/logs/build?f=notes.log",
        "/logs/build?f=",
        "/logs/build?f=dev-libs:foo-1.0:20261005-144735.log&q=%00",
    ] {
        let r = get(&t, p).await;
        assert_eq!(r.status, 422, "{p}");
        assert!(!r.body.contains("TOPSECRET"));
    }
    assert_eq!(
        get(&t, "/logs/build?f=dev-libs:zzz-1:20261005-144735.log")
            .await
            .status,
        404
    );
    // A symlink inside the directory is never served.
    let r = get(&t, "/logs/build?f=x:y-1:20260101-000000.log").await;
    assert_eq!(r.status, 404);
    assert!(!r.body.contains("TOPSECRET"));
}

#[tokio::test]
async fn emerge_tab_runs_qlop_validated() {
    let t = setup().await;
    let r = get(&t, "/logs?s=emerge").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("$ sestante qlop --lastmerge"));
    assert!(
        r.body
            .contains("qlop out &#60;i&#62;qlop --lastmerge&#60;/i&#62;"),
        "{}",
        r.body
    );
    let r = get(&t, "/logs?s=emerge&flag=-t&atom=app-shells/bash").await;
    assert_eq!(r.status, 200);
    assert!(argv_log(&t).contains("qlop --time app-shells/bash\n"));
    let r = get(&t, "/logs?s=emerge&flag=--running").await;
    assert_eq!(r.status, 200);
    assert!(argv_log(&t).contains("qlop --running\n"));
    let before = argv_log(&t);
    for p in [
        "/logs?s=emerge&atom=a%3Bb",
        "/logs?s=emerge&atom=bash",
        "/logs?s=emerge&flag=-n",
    ] {
        assert_eq!(get(&t, p).await.status, 422, "{p}");
    }
    assert_eq!(argv_log(&t), before);
}

#[tokio::test]
async fn missing_log_dir_degrades_to_error() {
    let t = setup().await;
    std::fs::remove_dir_all(t.dir.join("portage")).unwrap();
    let r = get(&t, "/logs?s=build").await;
    assert_eq!(r.status, 500);
    assert!(r.body.contains("role=\"alert\""));
    assert_eq!(get(&t, "/api/v1/logs/build").await.status, 500);
}

fn qlop_runs(t: &TestApp, needle: &str) -> usize {
    argv_log(t)
        .lines()
        .filter(|l| l.starts_with("qlop") && l.contains(needle))
        .count()
}

#[tokio::test]
async fn emerge_tab_caches_qlop_until_emerge_log_changes() {
    let t = setup().await;
    let page = "/logs?s=emerge&flag=-t&atom=app-shells/bash";
    for _ in 0..3 {
        assert_eq!(get(&t, page).await.status, 200);
    }
    assert_eq!(qlop_runs(&t, "--time app-shells/bash"), 1, "cached");
    // Another argv is another slot.
    assert_eq!(get(&t, "/logs?s=emerge&flag=-a").await.status, 200);
    assert_eq!(get(&t, "/logs?s=emerge&flag=-a").await.status, 200);
    assert_eq!(qlop_runs(&t, "--average"), 1);
    // emerge.log grows: the very next request runs qlop again, no waiting
    // for any poll.
    let log = t.dir.join("root/var/log/emerge.log");
    let mut text = std::fs::read_to_string(&log).unwrap();
    text.push_str("2 >>> emerge (1 of 1)\n");
    std::fs::write(&log, text).unwrap();
    assert_eq!(get(&t, page).await.status, 200);
    assert_eq!(qlop_runs(&t, "--time app-shells/bash"), 2);
    assert_eq!(get(&t, page).await.status, 200);
    assert_eq!(qlop_runs(&t, "--time app-shells/bash"), 2);
    // `--running` also depends on /proc: never cached.
    for _ in 0..2 {
        assert_eq!(get(&t, "/logs?s=emerge&flag=-r").await.status, 200);
    }
    assert_eq!(qlop_runs(&t, "--running"), 2);
    // The elog listing is not cached either.
    for _ in 0..2 {
        assert_eq!(get(&t, "/logs").await.status, 200);
    }
    assert_eq!(
        argv_log(&t)
            .lines()
            .filter(|l| l.starts_with("elogv"))
            .count(),
        2
    );
}

/// The real applets exit 1 when there is nothing to list (a fresh machine):
/// that is an empty page, not an error.
#[tokio::test]
async fn nothing_to_list_is_an_empty_page() {
    let t = setup().await;
    std::fs::write(t.dir.join("listing.ndjson"), "").unwrap();
    std::fs::write(t.dir.join("nothing"), "").unwrap();
    for path in ["/logs", "/logs?s=emerge"] {
        let r = get(&t, path).await;
        assert_eq!(r.status, 200, "{path}: {}", r.body);
        assert!(!r.body.contains("uscita con codice"), "{path}: {}", r.body);
    }
}

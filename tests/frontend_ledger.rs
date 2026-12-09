//! Sezione «Ledger» in `/clients/{nome}` (P57, fetta T02).

#![allow(clippy::await_holding_lock)]

use ponte_daemon::{AppState, app, config::Config, jobs::JobManager};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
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
    "PONTE_USE_FILE",
    "PONTE_KEYWORDS_FILE",
    "PONTE_MASK_FILE",
    "PONTE_UNMASK_FILE",
    "PONTE_MAKE_CONF",
    "PONTE_MAKE_PROFILE",
    "PONTE_CLIENTS_FILE",
    "PONTE_PKGDIR",
];

struct TestApp {
    base: String,
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<String>)>,
    pkgdir: Option<PathBuf>,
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

async fn setup_with_pkgdir(configure_pkgdir: bool) -> TestApp {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-ledger-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let probe = "#!/bin/bash\necho ok\n";
    let bin = dir.join("portuale");
    std::fs::write(&bin, probe).expect("write probe");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&bin)
            .expect("probe metadata")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).expect("chmod probe");
    }
    let pkgdir = if configure_pkgdir {
        let p = dir.join("pkgdir");
        std::fs::create_dir_all(p.join("remote-ledger")).expect("pkgdir");
        Some(p)
    } else {
        None
    };
    // SAFETY: env is locked for the whole test body via the guard.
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
        if let Some(p) = &pkgdir {
            std::env::set_var("PONTE_PKGDIR", p.to_str().unwrap());
        }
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
        _lock: lock,
        saved,
        pkgdir,
    }
}

struct Resp {
    status: u16,
    body: String,
}

async fn request(base: &str, method: &str, path: &str, ctype: &str, body: &str) -> Resp {
    let host = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut raw))
        .await
        .expect("read timeout")
        .unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("head/body");
    let status = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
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

fn sanitize(host: &str) -> String {
    host.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn write_ledger(pkgdir: &Path, host: &str, content: &str) {
    let dir = pkgdir.join("remote-ledger");
    std::fs::create_dir_all(&dir).expect("ledger dir");
    std::fs::write(dir.join(sanitize(host)), content).expect("ledger file");
}

async fn create_client(base: &str, name: &str, host: &str) {
    let body = format!("name={}&host={}", enc(name), enc(host));
    let r = post_form(base, "/clients", &body).await;
    assert_eq!(r.status, 303, "register {name}: {}", r.body);
}

#[tokio::test]
async fn ledger_section_lists_server_lines_newest_first() {
    let t = setup_with_pkgdir(true).await;
    let pkgdir = t.pkgdir.clone().expect("pkgdir");
    create_client(&t.base, "led-01", "led-01.example.lan").await;
    write_ledger(
        &pkgdir,
        "led-01.example.lan",
        "1700000000 gentoo abc123 dev-libs/alpha-1.2\n1700000001 gentoo def456 dev-libs/beta-2.0\n1700000002 gentoo ghi789 dev-libs/gamma-3.0\n",
    );
    let page = get(&t.base, "/clients/led-01").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("Ledger di provenienza"),
        "title: {}",
        page.body
    );
    assert!(
        page.body.contains("remote-ledger"),
        "path subtitle: {}",
        page.body
    );
    assert!(
        page.body.contains("led-01.example.lan"),
        "host in path: {}",
        page.body
    );
    for h in ["Data (UTC)", "Repository", "Commit", "Pacchetto"] {
        assert!(page.body.contains(h), "header {h}: {}", page.body);
    }
    for cpv in [
        "dev-libs/alpha-1.2",
        "dev-libs/beta-2.0",
        "dev-libs/gamma-3.0",
    ] {
        assert!(page.body.contains(cpv), "row {cpv}: {}", page.body);
    }
    let newest = page.body.find("dev-libs/gamma-3.0").expect("newest");
    let middle = page.body.find("dev-libs/beta-2.0").expect("middle");
    let oldest = page.body.find("dev-libs/alpha-1.2").expect("oldest");
    assert!(
        newest < middle && middle < oldest,
        "newest first: {newest} {middle} {oldest}: {}",
        page.body
    );
}

#[tokio::test]
async fn ledger_section_not_configured_message() {
    let t = setup_with_pkgdir(false).await;
    create_client(&t.base, "led-nc", "led-nc.example.lan").await;
    let page = get(&t.base, "/clients/led-nc").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("Ledger di provenienza"),
        "title: {}",
        page.body
    );
    assert!(
        page.body
            .contains("PKGDIR non configurato (PONTE_PKGDIR): il ledger non si legge."),
        "not-configured notice: {}",
        page.body
    );
}

#[tokio::test]
async fn ledger_section_missing_file_is_a_message_not_an_error() {
    let t = setup_with_pkgdir(true).await;
    create_client(&t.base, "led-miss", "led-miss.example.lan").await;
    let page = get(&t.base, "/clients/led-miss").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("Ledger di provenienza"),
        "title: {}",
        page.body
    );
    assert!(
        page.body
            .contains("Nessun ledger per questo client: non è ancora stato installato nulla."),
        "missing notice: {}",
        page.body
    );
    assert!(
        page.body.contains("led-miss.example.lan"),
        "path names the host: {}",
        page.body
    );
}

#[tokio::test]
async fn ledger_section_unreadable_is_a_message() {
    let t = setup_with_pkgdir(true).await;
    let pkgdir = t.pkgdir.clone().expect("pkgdir");
    create_client(&t.base, "led-unr", "led-unr.example.lan").await;
    let target = pkgdir
        .join("remote-ledger")
        .join(sanitize("led-unr.example.lan"));
    std::fs::create_dir_all(&target).expect("ledger path as a directory");
    let page = get(&t.base, "/clients/led-unr").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("Ledger di provenienza"),
        "title: {}",
        page.body
    );
    assert!(
        page.body.contains("Ledger non leggibile:"),
        "unreadable notice: {}",
        page.body
    );
}

#[tokio::test]
async fn ledger_shows_at_most_fifty_lines() {
    let t = setup_with_pkgdir(true).await;
    let pkgdir = t.pkgdir.clone().expect("pkgdir");
    create_client(&t.base, "led-50", "led-50.example.lan").await;
    let mut content = String::new();
    for n in 0..60u64 {
        content.push_str(&format!("{n} gentoo commit{n} cat/pkg-{n}\n"));
    }
    write_ledger(&pkgdir, "led-50.example.lan", &content);
    let page = get(&t.base, "/clients/led-50").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("cat/pkg-59"),
        "newest kept: {}",
        page.body
    );
    assert!(
        page.body.contains("cat/pkg-10"),
        "fiftieth kept: {}",
        page.body
    );
    assert!(
        !page.body.contains("cat/pkg-9"),
        "older dropped: {}",
        page.body
    );
    assert!(
        !page.body.contains("cat/pkg-0"),
        "oldest dropped: {}",
        page.body
    );
    let newest = page.body.find("cat/pkg-59").expect("newest");
    let oldest_kept = page.body.find("cat/pkg-10").expect("oldest kept");
    assert!(newest < oldest_kept, "newest first: {}", page.body);
}

#[tokio::test]
async fn ledger_lines_are_html_escaped() {
    let t = setup_with_pkgdir(true).await;
    let pkgdir = t.pkgdir.clone().expect("pkgdir");
    create_client(&t.base, "led-xss", "led-xss.example.lan").await;
    write_ledger(
        &pkgdir,
        "led-xss.example.lan",
        "1700000000 <repo> <commit> <cpv>\n",
    );
    let page = get(&t.base, "/clients/led-xss").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        !page.body.contains("<repo>"),
        "raw repo must not appear: {}",
        page.body
    );
    assert!(
        !page.body.contains("<commit>"),
        "raw commit must not appear: {}",
        page.body
    );
    assert!(
        !page.body.contains("<cpv>"),
        "raw cpv must not appear: {}",
        page.body
    );
    let escaped_repo = page.body.contains("&lt;repo&gt;") || page.body.contains("&#60;repo&#62;");
    assert!(escaped_repo, "repo is escaped: {}", page.body);
}

#[tokio::test]
async fn new_client_form_has_no_ledger_section() {
    let t = setup_with_pkgdir(true).await;
    let page = get(&t.base, "/clients/new").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        !page.body.contains("Ledger di provenienza"),
        "new form has no ledger: {}",
        page.body
    );
}

#[tokio::test]
async fn ledger_uses_the_client_host_not_the_name() {
    let t = setup_with_pkgdir(true).await;
    let pkgdir = t.pkgdir.clone().expect("pkgdir");
    create_client(&t.base, "alias-01", "real-01.example.lan").await;
    write_ledger(
        &pkgdir,
        "real-01.example.lan",
        "1700000000 gentoo abc123 dev-libs/host-pkg-1.0\n",
    );
    write_ledger(
        &pkgdir,
        "alias-01",
        "1700000000 gentoo abc123 dev-libs/name-pkg-1.0\n",
    );
    let page = get(&t.base, "/clients/alias-01").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("dev-libs/host-pkg-1.0"),
        "host ledger shown: {}",
        page.body
    );
    assert!(
        !page.body.contains("dev-libs/name-pkg-1.0"),
        "name ledger ignored: {}",
        page.body
    );
    assert!(
        page.body.contains("real-01.example.lan"),
        "path uses the host: {}",
        page.body
    );
}

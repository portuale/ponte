//! Pagine dei client remoti (`/clients`).

#![allow(clippy::await_holding_lock)]

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use ponte_daemon::{AppState, app, config::Config, jobs::JobManager};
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
];

struct TestApp {
    base: String,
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
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-clients-pages-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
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
        std::env::set_var("PONTE_WORLD_FILE", dir.join("world").to_str().unwrap());
        std::fs::write(dir.join("world"), "# test world\n").expect("world file");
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

#[tokio::test]
async fn clients_page_empty_state_has_new_button() {
    let t = setup().await;
    let r = get(&t.base, "/clients").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("Nuovo client"), "{}", r.body);
    assert!(r.body.contains("href=\"/clients/new\""), "{}", r.body);
    assert!(
        r.body.contains("Nessun client registrato"),
        "empty state: {}",
        r.body
    );
}

#[tokio::test]
async fn create_form_redirects_and_lists_client() {
    let t = setup().await;
    let form = get(&t.base, "/clients/new").await;
    assert_eq!(form.status, 200, "{}", form.body);
    assert!(form.body.contains("<form method=\"post\""), "{}", form.body);
    let r = post_form(
        &t.base,
        "/clients",
        "name=client-01&agent=default&host=client-01.example.lan&user=root&port=22",
    )
    .await;
    assert_eq!(r.status, 303, "{}", r.body);
    assert_eq!(r.header("location"), Some("/clients"));
    let list = get(&t.base, "/clients").await;
    assert_eq!(list.status, 200);
    assert!(list.body.contains("client-01"), "{}", list.body);
    assert!(list.body.contains("client-01.example.lan"), "{}", list.body);
    assert!(!list.body.contains("Nessun client registrato"));
}

#[tokio::test]
async fn invalid_host_shows_error_under_field_and_keeps_values() {
    let t = setup().await;
    let body = format!("name={}&host={}", enc("client-02"), enc("not ok/host"));
    let r = post_form(&t.base, "/clients", &body).await;
    assert_eq!(
        r.status, 200,
        "invalid input renders the form with 200: {}",
        r.body
    );
    assert!(r.body.contains("id=\"host-error\""), "{}", r.body);
    assert!(r.body.contains("aria-invalid=\"true\""), "{}", r.body);
    assert!(
        r.body.contains("aria-describedby=\"host-error\""),
        "{}",
        r.body
    );
    assert!(
        r.body.contains("value=\"client-02\""),
        "name is kept: {}",
        r.body
    );
    assert!(
        r.body.contains("value=\"not ok/host\""),
        "host is kept: {}",
        r.body
    );
    // Nothing was stored.
    let list = get(&t.base, "/clients").await;
    assert!(!list.body.contains("client-02"), "{}", list.body);
}

#[tokio::test]
async fn edit_page_prefills_all_fields() {
    let t = setup().await;
    let body = [
        ("name", "full-01"),
        ("agent", "default"),
        ("host", "full-01.example.lan"),
        ("user", "portage"),
        ("port", "2222"),
        ("key_file", "/root/.ssh/id_ed25519"),
        ("strict_host_key", "yes"),
        ("root", "/srv/root"),
        ("etc_portage_side", "server"),
        ("etc_portage_path", "/etc/portage"),
        ("vdb_side", "client"),
        ("vdb_path", "/var/db/pkg"),
        ("edb_side", "server"),
        ("edb_path", "/var/cache/edb"),
        ("portuale_dir", "/var/lib/portuale"),
        ("ssh_args", "-o BatchMode=yes"),
        ("portuale_binary", "/usr/bin/portuale"),
        ("timeout", "60"),
        ("max_clock_skew", "300"),
        ("require_ledger_match", "on"),
        ("note", "nota di prova"),
    ]
    .iter()
    .map(|(k, v)| format!("{k}={}", enc(v)))
    .collect::<Vec<_>>()
    .join("&");
    let r = post_form(&t.base, "/clients", &body).await;
    assert_eq!(r.status, 303, "{}", r.body);
    let page = get(&t.base, "/clients/full-01").await;
    assert_eq!(page.status, 200, "{}", page.body);
    for want in [
        "value=\"full-01\"",
        "value=\"full-01.example.lan\"",
        "value=\"portage\"",
        "value=\"2222\"",
        "value=\"/root/.ssh/id_ed25519\"",
        "value=\"/srv/root\"",
        "value=\"/etc/portage\"",
        "value=\"/var/db/pkg\"",
        "value=\"/var/cache/edb\"",
        "value=\"/var/lib/portuale\"",
        "value=\"-o BatchMode=yes\"",
        "value=\"/usr/bin/portuale\"",
        "value=\"60\"",
        "value=\"300\"",
        "nota di prova",
    ] {
        assert!(page.body.contains(want), "missing {want}: {}", page.body);
    }
    assert!(
        page.body.contains("checked"),
        "ledger checkbox kept: {}",
        page.body
    );
    assert!(
        page.body.contains("action=\"/clients/full-01\""),
        "{}",
        page.body
    );
}

#[tokio::test]
async fn delete_removes_client() {
    let t = setup().await;
    let r = post_form(&t.base, "/clients", "name=del-01&host=del-01.example.lan").await;
    assert_eq!(r.status, 303, "{}", r.body);
    assert!(get(&t.base, "/clients").await.body.contains("del-01"));
    let r = post_form(&t.base, "/clients/del-01/delete", "").await;
    assert_eq!(r.status, 303, "{}", r.body);
    assert_eq!(r.header("location"), Some("/clients"));
    let list = get(&t.base, "/clients").await;
    assert!(!list.body.contains("del-01"), "{}", list.body);
    let gone = get(&t.base, "/clients/del-01").await;
    assert_eq!(gone.status, 404, "{}", gone.body);
}

#[tokio::test]
async fn html_escapes_note_and_host() {
    let t = setup().await;
    let body = format!(
        "name={}&host={}&note={}",
        enc("xss-01"),
        enc("xss-01.example.lan"),
        enc("<script>alert(1)</script>")
    );
    let r = post_form(&t.base, "/clients", &body).await;
    assert_eq!(r.status, 303, "{}", r.body);
    let list = get(&t.base, "/clients").await;
    assert_eq!(list.status, 200);
    // Askama escapes `<` as `&#60;` (or `&lt;`): either is fine, raw must not appear.
    assert!(
        list.body.contains("&lt;script&gt;") || list.body.contains("&#60;script&#62;"),
        "note is escaped: {}",
        list.body
    );
    assert!(
        !list.body.contains("<script>alert(1)</script>"),
        "raw script must not appear: {}",
        list.body
    );
    assert!(
        list.body.contains("xss-01.example.lan"),
        "host is listed: {}",
        list.body
    );
    let edit = get(&t.base, "/clients/xss-01").await;
    assert!(
        edit.body.contains("&lt;script&gt;") || edit.body.contains("&#60;script&#62;"),
        "{}",
        edit.body
    );
    assert!(
        !edit.body.contains("<script>alert(1)</script>"),
        "edit form escapes too: {}",
        edit.body
    );
}

#[tokio::test]
async fn sidebar_has_clients_link_and_marks_it_active() {
    let t = setup().await;
    let page = get(&t.base, "/clients").await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("href=\"/clients\""), "{}", page.body);
    assert!(
        page.body.contains("href=\"/clients\" class=\"nav active"),
        "active on /clients: {}",
        page.body
    );
    let other = get(&t.base, "/updates").await;
    assert_eq!(other.status, 200);
    assert!(other.body.contains("href=\"/clients\""), "{}", other.body);
    assert!(
        !other.body.contains("href=\"/clients\" class=\"nav active"),
        "not active elsewhere: {}",
        other.body
    );
}

#[tokio::test]
async fn pages_work_without_javascript() {
    let t = setup().await;
    // The list works through plain links; the delete control is a plain
    // form once a client exists (empty state has no form to submit).
    let empty = get(&t.base, "/clients").await;
    assert_eq!(empty.status, 200);
    assert!(
        empty.body.contains("href=\"/clients/new\""),
        "{}",
        empty.body
    );
    assert!(!empty.body.contains("hx-post"), "{}", empty.body);
    for path in ["/clients/new"] {
        let r = get(&t.base, path).await;
        assert_eq!(r.status, 200, "{path}");
        assert!(
            r.body.contains("<form method=\"post\""),
            "plain post form on {path}: {}",
            r.body
        );
        assert!(
            !r.body.contains("hx-post"),
            "no hx-post on {path}: {}",
            r.body
        );
    }
    let _ = post_form(&t.base, "/clients", "name=nojs-01&host=nojs-01.example.lan").await;
    let edit = get(&t.base, "/clients/nojs-01").await;
    assert_eq!(edit.status, 200, "{}", edit.body);
    assert!(edit.body.contains("<form method=\"post\""), "{}", edit.body);
    assert!(!edit.body.contains("hx-post"), "{}", edit.body);
    // The delete control is a plain form too: it works without JS.
    let list = get(&t.base, "/clients").await;
    assert!(
        list.body.contains("action=\"/clients/nojs-01/delete\""),
        "{}",
        list.body
    );
}

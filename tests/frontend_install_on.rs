//! «Installa su…» nelle pagine del pacchetto (P54, T20).
//!
//! Il blocco `<details>` compare solo quando esiste almeno un client
//! registrato; il modulo fa `POST /batches` semplice (senza HTMX) e i
//! moduli di installazione locale restano invariati.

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
    "PONTE_USE_FILE",
    "PONTE_KEYWORDS_FILE",
    "PONTE_MASK_FILE",
    "PONTE_UNMASK_FILE",
    "PONTE_MAKE_CONF",
    "PONTE_MAKE_PROFILE",
    "PONTE_CLIENTS_FILE",
];

const EIX: &str = r#"{"category":"app-shells","name":"bash","description":"Bourne-Again SHell","homepage":"https://example.org/bash","licenses":"GPL-3","versions":[{"version":"5.1","slot":"0","keywords":"amd64","repo":"gentoo","masked":false},{"version":"5.2","slot":"0","keywords":"amd64","repo":"gentoo","masked":false}],"installed":[{"version":"5.1","slot":"0"}]}"#;
const PRETEND: &str = r#"{"entries":[{"category":"app-shells","package":"bash","outcome":"upgrade","version":"5.2","from_version":"5.1"}]}"#;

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

fn write_exec(path: &PathBuf, body: &str) {
    std::fs::write(path, body).expect("write stub");
    let mut perms = std::fs::metadata(path).expect("meta").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).expect("chmod");
}

async fn setup() -> TestApp {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-install-on-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    std::fs::write(dir.join("portage.eix"), "x").expect("eix cache");
    std::fs::write(dir.join("eix.json"), format!("{EIX}\n")).expect("eix data");
    std::fs::write(dir.join("pretend.json"), format!("{PRETEND}\n")).expect("pretend data");
    std::fs::write(dir.join("world"), "app-shells/bash\n").expect("world file");
    std::fs::write(dir.join("package.use"), "app-shells/bash net -nls\n").expect("use file");
    let eix_data = dir.join("eix.json").display().to_string();
    let pretend_data = dir.join("pretend.json").display().to_string();
    write_exec(
        &dir.join("sestante"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"equery\" ]; then\n  printf '+net\\n-nls\\n'\nelse\n  cat '{eix_data}'\nfi\n"
        ),
    );
    write_exec(
        &dir.join("portuale"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"portageq\" ]; then\n  case \"$3\" in ARCH) echo amd64;; ACCEPT_KEYWORDS) echo amd64;; *) exit 1;; esac\nelif [ \"$1\" = \"mrg\" ]; then\n  echo \"remote ok\"; exit 0\nelif echo \"$*\" | grep -q -- --pretend; then\n  cat '{pretend_data}'\nelse\n  echo \"line one\"; echo \"line two\"; exit 0\nfi\n"
        ),
    );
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
        std::env::set_var("PONTE_PORTUALE_BIN", dir.join("portuale").to_str().unwrap());
        std::env::set_var("PONTE_SESTANTE_BIN", dir.join("sestante").to_str().unwrap());
        std::env::set_var("PONTE_EIX_CACHE", dir.join("portage.eix").to_str().unwrap());
        std::env::set_var("PONTE_WORLD_FILE", dir.join("world").to_str().unwrap());
        std::env::set_var("PONTE_USE_FILE", dir.join("package.use").to_str().unwrap());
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

async fn register_client(t: &TestApp, name: &str, host: &str) {
    let r = post_form(&t.base, "/clients", &format!("name={name}&host={host}")).await;
    assert_eq!(r.status, 303, "register {name}: {}", r.body);
}

fn install_on_block(html: &str) -> &str {
    let start = html.find("<details").expect("install-on details block");
    let end = html[start..]
        .find("</details>")
        .map(|i| start + i)
        .expect("details end");
    &html[start..end]
}

#[tokio::test]
async fn package_page_without_clients_is_unchanged() {
    let t = setup().await;
    let r = get(&t.base, "/packages/app-shells/bash").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("<h1>app-shells/bash</h1>"), "{}", r.body);
    for marker in [
        "Installa su",
        "<details",
        "action=\"/batches\"",
        "Solo pacchetti binari",
        "resta locale",
    ] {
        assert!(
            !r.body.contains(marker),
            "no {marker} without clients: {}",
            r.body
        );
    }
    let d = get(&t.base, "/fragments/package-detail?cp=app-shells/bash").await;
    assert_eq!(d.status, 200, "{}", d.body);
    for marker in [
        "Installa su",
        "<details",
        "action=\"/batches\"",
        "Solo pacchetti binari",
        "resta locale",
    ] {
        assert!(
            !d.body.contains(marker),
            "no {marker} without clients: {}",
            d.body
        );
    }
}

#[tokio::test]
async fn package_page_lists_clients_in_install_on() {
    let t = setup().await;
    register_client(&t, "client-01", "client-01.example.lan").await;
    register_client(&t, "client-02", "client-02.example.lan").await;
    let r = get(&t.base, "/packages/app-shells/bash").await;
    assert_eq!(r.status, 200, "{}", r.body);
    let block = install_on_block(&r.body);
    for want in [
        "client-01",
        "client-01.example.lan",
        "client-02",
        "client-02.example.lan",
    ] {
        assert!(block.contains(want), "missing {want}: {block}");
    }
}

#[tokio::test]
async fn install_on_form_posts_to_batches() {
    let t = setup().await;
    register_client(&t, "client-01", "client-01.example.lan").await;
    let r = get(&t.base, "/packages/app-shells/bash").await;
    assert_eq!(r.status, 200, "{}", r.body);
    let block = install_on_block(&r.body);
    assert!(block.contains("action=\"/batches\""), "{block}");
    assert!(block.contains("method=\"post\""), "{block}");
    assert!(!block.contains("hx-post"), "plain form, no htmx: {block}");
}

#[tokio::test]
async fn install_on_carries_the_package_atom() {
    let t = setup().await;
    register_client(&t, "client-01", "client-01.example.lan").await;
    let r = get(&t.base, "/packages/app-shells/bash").await;
    assert_eq!(r.status, 200, "{}", r.body);
    let block = install_on_block(&r.body);
    assert!(
        block.contains("name=\"atoms\" value=\"app-shells/bash\""),
        "{block}"
    );
}

#[tokio::test]
async fn install_on_has_binary_only_notice() {
    let t = setup().await;
    register_client(&t, "client-01", "client-01.example.lan").await;
    let r = get(&t.base, "/packages/app-shells/bash").await;
    assert_eq!(r.status, 200, "{}", r.body);
    let block = install_on_block(&r.body);
    assert!(
        block.contains("Solo pacchetti binari: nessuna compilazione sul client."),
        "{block}"
    );
    assert!(
        block.contains("L&#39;anteprima (--pretend) resta locale.")
            || block.contains("L'anteprima (--pretend) resta locale."),
        "{block}"
    );
}

#[tokio::test]
async fn install_on_keep_going_checked_by_default() {
    let t = setup().await;
    register_client(&t, "client-01", "client-01.example.lan").await;
    let r = get(&t.base, "/packages/app-shells/bash").await;
    assert_eq!(r.status, 200, "{}", r.body);
    let block = install_on_block(&r.body);
    let at = block.find("name=\"keep_going\"").expect("keep_going field");
    let tag = &block[..at];
    let _ = tag;
    let input_start = block[..at].rfind("<input").expect("input start");
    let input_end = block[at..].find('>').map(|i| at + i).expect("input end");
    let input = &block[input_start..=input_end];
    assert!(
        input.contains("checked"),
        "keep_going on by default: {input}"
    );
    assert!(input.contains("value=\"on\""), "keep_going value: {input}");
}

#[tokio::test]
async fn detail_fragment_has_install_on_too() {
    let t = setup().await;
    register_client(&t, "client-01", "client-01.example.lan").await;
    let d = get(&t.base, "/fragments/package-detail?cp=app-shells/bash").await;
    assert_eq!(d.status, 200, "{}", d.body);
    let block = install_on_block(&d.body);
    assert!(block.contains("Installa su"), "{block}");
    assert!(block.contains("action=\"/batches\""), "{block}");
    assert!(
        block.contains("name=\"atoms\" value=\"app-shells/bash\""),
        "{block}"
    );
    assert!(
        block.contains("Solo pacchetti binari: nessuna compilazione sul client."),
        "{block}"
    );
    assert!(
        block.contains("client-01") && block.contains("client-01.example.lan"),
        "{block}"
    );
}

#[tokio::test]
async fn local_install_form_still_posts_to_the_api() {
    let t = setup().await;
    register_client(&t, "client-01", "client-01.example.lan").await;
    let r = get(&t.base, "/packages/app-shells/bash").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(
        r.body.contains("action=\"/api/v1/operations/install\""),
        "local install form unchanged: {}",
        r.body
    );
    let d = get(&t.base, "/fragments/package-detail?cp=app-shells/bash").await;
    assert_eq!(d.status, 200, "{}", d.body);
    assert!(
        d.body.contains("action=\"/api/v1/operations/install\""),
        "local install form unchanged in the fragment: {}",
        d.body
    );
}

#[tokio::test]
async fn post_from_install_on_creates_a_batch_with_install_argv() {
    let t = setup().await;
    register_client(&t, "client-01", "client-01.example.lan").await;
    let r = post_form(
        &t.base,
        "/batches",
        "clients=client-01&atoms=app-shells%2Fbash&keep_going=on",
    )
    .await;
    assert_eq!(r.status, 303, "{}", r.body);
    let id = r
        .header("location")
        .expect("redirect to the batch page")
        .strip_prefix("/batches/")
        .expect("location is /batches/<id>")
        .to_owned();
    assert!(!id.is_empty(), "batch id in the location");
    let batch: Value = {
        let raw = get(&t.base, &format!("/api/v1/batches/{id}")).await;
        assert_eq!(raw.status, 200, "{}", raw.body);
        serde_json::from_str(&raw.body).unwrap_or(Value::Null)
    };
    let items = batch["items"].as_array().expect("batch items");
    assert_eq!(items.len(), 1, "{batch}");
    let job_id = items[0]["job_id"].as_str().expect("job id").to_owned();
    let job: Value = {
        let raw = get(&t.base, &format!("/api/v1/jobs/{job_id}")).await;
        assert_eq!(raw.status, 200, "{}", raw.body);
        serde_json::from_str(&raw.body).unwrap_or(Value::Null)
    };
    let argv: Vec<&str> = job["argv"]
        .as_array()
        .expect("job argv")
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(argv.contains(&"--getbinpkgonly"), "{argv:?}");
    assert!(
        argv.contains(&"--remote-hostname=client-01.example.lan"),
        "{argv:?}"
    );
    assert!(argv.contains(&"app-shells/bash"), "{argv:?}");
    assert!(argv.contains(&"--keep-going"), "{argv:?}");
    let _ = &t.dir;
}

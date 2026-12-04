//! Integration tests for the Task 5 config API: `GET|POST
//! /api/v1/config/use|keywords|mask`, `POST /api/v1/config/world`,
//! `GET /api/v1/news`, `POST /api/v1/operations/{depclean,sync}`.
//!
//! The real axum app is booted on an ephemeral port and spoken to over
//! plain HTTP/1.1 (no test-only HTTP client dependency, same as
//! `tests/jobs_api.rs`). The privileged `portuale` CLI is replaced by a
//! stub shell script (shell only in tests, never in product code): the
//! depclean pretend branch prints the real removal-document shape
//! (`{"removal":[...],"preserved":[...]}` amid advisory text — see
//! `crates/portuale/src/pretend/removal/depclean.rs` + `json.rs`
//! `print_removal_json`). News goes through `eselect news list new`
//! (verified live: `eselect news --help`); an `eselect` stub stands in
//! for it, and hiding it from `PATH` simulates the absent backend.
//!
//! Env vars are process-global: every test holds `ENV_LOCK` for its whole
//! body and restores the previous values on drop (the `EnvGuard` pattern
//! from `src/config.rs`).

// The mutex serialises process-global env mutation across parallel tests;
// holding it across `.await` is the whole point, so the lint is silenced
// for this test-only file.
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
    "PATH",
];

/// Which `eselect` the test app sees: the listing stub, a failing stub,
///
/// or none at all (simulates the absent news backend → 501).
enum NewsStub {
    Listing,
    Failing,
    Absent,
}

struct TestApp {
    base: String,
    dir: PathBuf,
    _lock: MutexGuard<'static, ()>,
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

/// Boot the app with a stub `portuale`; return the base URL.
async fn setup(news: NewsStub) -> TestApp {
    setup_with(news, None).await
}

/// Boot the app with a stub `portuale`; return the base URL.
/// `use_override` replaces `PONTE_USE_FILE` (covers directory-layout
/// and unreadable-path cases).
async fn setup_with(news: NewsStub, use_override: Option<PathBuf>) -> TestApp {
    // Recover from poisoning: a failed sibling test panics while holding
    // the lock, but `setup` re-establishes every key below, so the state
    // is deterministic either way.
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved: Vec<(&'static str, Option<String>)> =
        KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-config-api-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");

    // Fake `portuale`: depclean pretend prints the real removal-document
    // shape (advisory lines around one `{"removal":...}` JSON line, as
    // `print_removal_json` does); `--sync` succeeds; everything else
    // merges fake lines.
    let stub = r#"#!/bin/bash
if [[ "$*" == *--depclean* && "$*" == *--pretend* ]]; then
  echo "Calculating removal order..."
  echo '{"removal":[{"category":"sys-apps","package":"old","version":"1.0","slot":"0","needed_libraries":[],"preserve_libs":false}],"preserved":[]}'
  echo "Number to remove: 1"
  exit 0
elif [[ "$*" == *--sync* ]]; then echo "sync ok"; exit 0
else echo "fake merge line 1"; echo "fake merge line 2"; exit 0
fi
"#;
    let bin = dir.join("portuale");
    std::fs::write(&bin, stub).expect("write stub");
    let mut perms = std::fs::metadata(&bin)
        .expect("stub metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&bin, perms).expect("chmod stub");

    let eselect_path = dir.join("eselect");
    match news {
        NewsStub::Listing => {
            // Canned `eselect news list new` output: header, two items.
            let body = "#!/bin/bash\necho 'News items:'\necho '  [1]      2019-06-05  amd64 17.1 profiles are now stable'\necho '  [2]      2020-02-20  OpenSSH 8.2_p1 running sshd breakage'\n";
            std::fs::write(&eselect_path, body).expect("write eselect stub");
            let mut perms = std::fs::metadata(&eselect_path)
                .expect("eselect metadata")
                .permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&eselect_path, perms).expect("chmod eselect");
        }
        NewsStub::Failing => {
            let body = "#!/bin/bash\necho 'eselect: no news backend here' >&2\nexit 1\n";
            std::fs::write(&eselect_path, body).expect("write eselect stub");
            let mut perms = std::fs::metadata(&eselect_path)
                .expect("eselect metadata")
                .permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&eselect_path, perms).expect("chmod eselect");
        }
        NewsStub::Absent => {}
    }

    let orig_path = saved
        .iter()
        .find(|(k, _)| *k == "PATH")
        .and_then(|(_, v)| v.clone())
        .unwrap_or_default();
    let job_dir = dir.join("jobs");
    let use_file = use_override.unwrap_or_else(|| dir.join("package.use"));
    // SAFETY: env is locked for the whole test body via the returned guard.
    unsafe {
        for k in KEYS {
            std::env::remove_var(k);
        }
        std::env::set_var("PONTE_PORTUALE_BIN", bin.to_str().unwrap());
        std::env::set_var("PONTE_JOB_DIR", job_dir.to_str().unwrap());
        std::env::set_var("PONTE_WORLD_FILE", dir.join("world").to_str().unwrap());
        std::env::set_var("PONTE_USE_FILE", use_file.to_str().unwrap());
        std::env::set_var(
            "PONTE_KEYWORDS_FILE",
            dir.join("package.keywords").to_str().unwrap(),
        );
        std::env::set_var(
            "PONTE_MASK_FILE",
            dir.join("package.mask").to_str().unwrap(),
        );
        std::env::set_var(
            "PONTE_UNMASK_FILE",
            dir.join("package.unmask").to_str().unwrap(),
        );
        std::env::set_var("PONTE_MAKE_CONF", dir.join("make.conf").to_str().unwrap());
        std::env::set_var(
            "PONTE_MAKE_PROFILE",
            dir.join("make.profile").to_str().unwrap(),
        );
        std::fs::write(dir.join("world"), "# test world\nsys-apps/portage\n").expect("world file");
        match news {
            // The stub shadows any system `eselect`; deterministic either way.
            NewsStub::Listing | NewsStub::Failing => {
                std::env::set_var("PATH", format!("{}:{orig_path}", dir.to_str().unwrap()))
            }
            // No stub and no system dirs: `eselect` cannot resolve at all.
            NewsStub::Absent => std::env::set_var("PATH", dir.to_str().unwrap()),
        }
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
        dir,
        _lock: lock,
        saved,
    }
}

/// Minimal HTTP/1.1 request; returns `(status, headers, raw_body)`.
async fn request(
    base: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> (u16, Vec<(String, String)>, String) {
    let host = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host)
        .await
        .expect("connect test app");
    let body = body.unwrap_or("");
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), stream.read_to_end(&mut raw))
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
    let headers: Vec<(String, String)> = head
        .lines()
        .skip(1)
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_owned()))
        })
        .collect();
    (status, headers, body.to_owned())
}

async fn post_json(base: &str, path: &str, body: &str) -> (u16, Value) {
    let (status, _, raw) = request(base, "POST", path, Some(body)).await;
    let json: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    (status, json)
}

async fn get_json(base: &str, path: &str) -> (u16, Value) {
    let (status, _, raw) = request(base, "GET", path, None).await;
    let json: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    (status, json)
}

/// Poll `GET /api/v1/jobs/{id}` until the status leaves queued/running.
async fn wait_terminal(base: &str, id: &str) -> Value {
    for _ in 0..100 {
        let (status, body) = get_json(base, &format!("/api/v1/jobs/{id}")).await;
        assert_eq!(status, 200, "job {id} must stay visible: {body}");
        let st = body["status"].as_str().unwrap_or("");
        if !matches!(st, "queued" | "running") {
            return body;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("job {id} never reached a terminal status");
}

#[tokio::test]
async fn depclean_pretend_is_inline_json() {
    let t = setup(NewsStub::Absent).await;
    let (status, body) =
        post_json(&t.base, "/api/v1/operations/depclean", r#"{"apply":false}"#).await;
    assert_eq!(status, 200, "pretend depclean is inline: {body}");
    let removal = body["removal"]
        .as_array()
        .expect("inline pretend carries removal entries");
    assert_eq!(removal.len(), 1);
    assert_eq!(removal[0]["package"], "old");
    assert_eq!(removal[0]["category"], "sys-apps");
    assert_eq!(body["count"], 1);
    // No job was created for the inline path.
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200);
    assert_eq!(jobs.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn world_add_rejects_bad_atom() {
    let t = setup(NewsStub::Absent).await;
    let (status, body) = post_json(&t.base, "/api/v1/config/world", r#"{"add":";evil"}"#).await;
    assert_eq!(status, 422, "bad atom is rejected: {body}");
    assert_eq!(body["error"]["code"], "invalid_atom");
}

#[tokio::test]
async fn world_add_remove_roundtrip() {
    let t = setup(NewsStub::Absent).await;
    let (status, body) = post_json(
        &t.base,
        "/api/v1/config/world",
        r#"{"add":"sys-apps/hello"}"#,
    )
    .await;
    assert_eq!(status, 202, "world add is async-done: {body}");
    let (status, body) = get_json(&t.base, "/api/v1/world").await;
    assert_eq!(status, 200);
    let atoms: Vec<&str> = body["atoms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(atoms.contains(&"sys-apps/portage"), "seed kept: {atoms:?}");
    assert!(atoms.contains(&"sys-apps/hello"), "added: {atoms:?}");
    let (status, _) = post_json(
        &t.base,
        "/api/v1/config/world",
        r#"{"remove":"sys-apps/hello"}"#,
    )
    .await;
    assert_eq!(status, 202);
    let (status, body) = get_json(&t.base, "/api/v1/world").await;
    assert_eq!(status, 200);
    let atoms: Vec<&str> = body["atoms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(!atoms.contains(&"sys-apps/hello"), "removed: {atoms:?}");
    assert!(atoms.contains(&"sys-apps/portage"));
}

#[tokio::test]
async fn config_use_get_and_post_roundtrip() {
    let t = setup(NewsStub::Absent).await;
    // Empty file reads back no lines.
    let (status, body) = get_json(&t.base, "/api/v1/config/use?atom=sys-apps/hello").await;
    assert_eq!(status, 200, "use GET works: {body}");
    assert_eq!(body["lines"].as_array().unwrap().len(), 0);
    let (status, body) = post_json(
        &t.base,
        "/api/v1/config/use",
        r#"{"atom":"sys-apps/hello","value":"-server"}"#,
    )
    .await;
    assert_eq!(status, 202, "use append is async-done: {body}");
    let (status, body) = get_json(&t.base, "/api/v1/config/use?atom=sys-apps/hello").await;
    assert_eq!(status, 200);
    let lines: Vec<&str> = body["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(lines, vec!["sys-apps/hello -server"]);
    // Other atoms are filtered out, not leaked.
    let (status, body) = get_json(&t.base, "/api/v1/config/use?atom=sys-apps/other").await;
    assert_eq!(status, 200);
    assert_eq!(body["lines"].as_array().unwrap().len(), 0);
    // Bad atom and bad value are both 422 without touching the file.
    let (status, body) = post_json(
        &t.base,
        "/api/v1/config/use",
        r#"{"atom":";evil","value":"-server"}"#,
    )
    .await;
    assert_eq!(status, 422);
    assert_eq!(body["error"]["code"], "invalid_atom");
    let (status, body) = post_json(
        &t.base,
        "/api/v1/config/use",
        r#"{"atom":"sys-apps/hello","value":"bad;value"}"#,
    )
    .await;
    assert_eq!(status, 422, "bad value is rejected: {body}");
    assert_eq!(body["error"]["code"], "invalid_value");
    let content = std::fs::read_to_string(t.dir.join("package.use")).expect("use file");
    assert_eq!(content, "sys-apps/hello -server\n");
}

#[tokio::test]
async fn config_keywords_and_mask_post() {
    let t = setup(NewsStub::Absent).await;
    let (status, body) = post_json(
        &t.base,
        "/api/v1/config/keywords",
        r#"{"atom":"sys-apps/hello","value":"~amd64"}"#,
    )
    .await;
    assert_eq!(status, 202, "keywords append is async-done: {body}");
    let (status, body) = get_json(&t.base, "/api/v1/config/keywords?atom=sys-apps/hello").await;
    assert_eq!(status, 200);
    assert_eq!(body["lines"][0], "sys-apps/hello ~amd64");
    let (status, body) = post_json(
        &t.base,
        "/api/v1/config/mask",
        r#"{"atom":"sys-apps/hello","value":">=sys-apps/hello-2.0"}"#,
    )
    .await;
    assert_eq!(status, 202, "mask append is async-done: {body}");
    let content = std::fs::read_to_string(t.dir.join("package.mask")).expect("mask file");
    assert_eq!(content, "sys-apps/hello >=sys-apps/hello-2.0\n");
    // A comment-smuggling value is rejected: `#` would truncate the line.
    let (status, body) = post_json(
        &t.base,
        "/api/v1/config/keywords",
        r#"{"atom":"sys-apps/hello","value":"~amd64 # nope"}"#,
    )
    .await;
    assert_eq!(status, 422);
    assert_eq!(body["error"]["code"], "invalid_value");
}

#[tokio::test]
async fn config_unmask_and_make_conf_get() {
    let t = setup(NewsStub::Absent).await;
    // Missing files: 200 with `present: false`, never an error.
    let (status, body) = get_json(&t.base, "/api/v1/config/unmask").await;
    assert_eq!(status, 200, "unmask GET works: {body}");
    assert_eq!(body["present"], false);
    assert_eq!(body["lines"].as_array().unwrap().len(), 0);
    let (status, body) = get_json(&t.base, "/api/v1/config/make-conf").await;
    assert_eq!(status, 200, "make.conf GET works: {body}");
    assert_eq!(body["present"], false);
    assert_eq!(body["variables"].as_array().unwrap().len(), 0);

    std::fs::write(t.dir.join("package.unmask"), "sys-apps/hello\n").unwrap();
    std::fs::write(
        t.dir.join("make.conf"),
        "CFLAGS=\"-O2\"\nAPI_TOKEN=\"tok-123\"\n",
    )
    .unwrap();
    let (status, body) = get_json(&t.base, "/api/v1/config/unmask?atom=sys-apps/hello").await;
    assert_eq!(status, 200);
    assert_eq!(body["present"], true);
    assert_eq!(body["lines"][0], "sys-apps/hello");
    let (status, body) = get_json(&t.base, "/api/v1/config/make-conf").await;
    assert_eq!(status, 200);
    assert_eq!(body["present"], true);
    let variables = body["variables"].as_array().expect("variables array");
    assert_eq!(variables.len(), 2);
    assert_eq!(variables[0]["name"], "CFLAGS");
    assert_eq!(variables[0]["value"], "-O2");
    assert_eq!(variables[0]["hidden"], false);
    assert_eq!(variables[1]["name"], "API_TOKEN");
    assert_eq!(variables[1]["value"], "••• nascosto");
    assert_eq!(variables[1]["hidden"], true);
    assert!(
        !body.to_string().contains("tok-123"),
        "secret leaked: {body}"
    );
}

#[tokio::test]
async fn config_make_conf_get_reports_profile_and_effective() {
    let t = setup(NewsStub::Absent).await;
    let (_, body) = get_json(&t.base, "/api/v1/config/make-conf").await;
    assert!(body["profile"].is_null(), "{body}");
    // The generic stub prints no `NAME=value` lines: values unavailable.
    assert_eq!(body["effective_available"], false);
    assert_eq!(body["effective"].as_array().unwrap().len(), 0);

    std::os::unix::fs::symlink(
        "/x/profiles/default/linux/amd64/23.0",
        t.dir.join("make.profile"),
    )
    .unwrap();
    let (_, body) = get_json(&t.base, "/api/v1/config/make-conf").await;
    assert_eq!(body["profile"]["name"], "default/linux/amd64/23.0");
    assert_eq!(
        body["profile"]["target"],
        "/x/profiles/default/linux/amd64/23.0"
    );
}

#[tokio::test]
async fn news_lists_unread_items() {
    let t = setup(NewsStub::Listing).await;
    let (status, body) = get_json(&t.base, "/api/v1/news").await;
    assert_eq!(status, 200, "news lists items: {body}");
    assert_eq!(body["count"], 2);
    let items = body["items"].as_array().expect("items array");
    assert_eq!(items[0]["id"], 1);
    assert_eq!(items[0]["date"], "2019-06-05");
    assert!(items[0]["title"].as_str().unwrap().contains("profiles"));
}

#[tokio::test]
async fn news_falls_back_to_501_without_backend() {
    let t = setup(NewsStub::Absent).await;
    let (status, body) = get_json(&t.base, "/api/v1/news").await;
    assert_eq!(status, 501, "absent backend is 501: {body}");
    assert_eq!(body["error"]["code"], "not_supported");
}

#[tokio::test]
async fn news_falls_back_to_501_on_backend_failure() {
    let t = setup(NewsStub::Failing).await;
    let (status, body) = get_json(&t.base, "/api/v1/news").await;
    assert_eq!(status, 501, "failing backend is 501: {body}");
    assert_eq!(body["error"]["code"], "not_supported");
}

#[tokio::test]
async fn depclean_apply_true_creates_job() {
    let t = setup(NewsStub::Absent).await;
    let (status, body) =
        post_json(&t.base, "/api/v1/operations/depclean", r#"{"apply":true}"#).await;
    assert_eq!(status, 202, "real depclean is a job: {body}");
    let id = body["job_id"].as_str().expect("202 carries job_id");
    let job = wait_terminal(&t.base, id).await;
    assert_eq!(job["status"], "done");
    assert_eq!(job["kind"], "depclean");
}

#[tokio::test]
async fn sync_creates_job() {
    let t = setup(NewsStub::Absent).await;
    let (status, body) = post_json(&t.base, "/api/v1/operations/sync", "{}").await;
    assert_eq!(status, 202, "sync is a job: {body}");
    let id = body["job_id"].as_str().expect("202 carries job_id");
    let job = wait_terminal(&t.base, id).await;
    assert_eq!(job["status"], "done");
    assert_eq!(job["kind"], "sync");
}

fn scratch_dir(prefix: &str) -> PathBuf {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-{prefix}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

#[tokio::test]
async fn config_use_get_per_file_error_is_500() {
    // `/proc/self/mem` stats as a regular file but every read fails with
    // EIO: a per-file I/O error must surface as 500 `config_unreadable`,
    // never as a silent 200 `[]`.
    let t = setup_with(NewsStub::Absent, Some(PathBuf::from("/proc/self/mem"))).await;
    let (status, body) = get_json(&t.base, "/api/v1/config/use?atom=sys-apps/hello").await;
    assert_eq!(status, 500, "unreadable file is 500: {body}");
    assert_eq!(body["error"]["code"], "config_unreadable");
}

#[tokio::test]
async fn config_use_post_to_directory_is_409() {
    // Gentoo allows `package.use` as a directory; reads keep working over
    // it, but MVP writes plain files only, so POST refuses with 409
    // instead of failing mid-rename and littering `<dir>.ponte-tmp`.
    let outer = scratch_dir("config-api-usedir");
    let use_dir = outer.join("package.use");
    std::fs::create_dir_all(&use_dir).expect("use dir");
    std::fs::write(use_dir.join("00-base"), "sys-apps/seed flag1\n").expect("seed file");
    let t = setup_with(NewsStub::Absent, Some(use_dir.clone())).await;
    // Reads over the directory layout keep working.
    let (status, body) = get_json(&t.base, "/api/v1/config/use?atom=sys-apps/seed").await;
    assert_eq!(status, 200, "dir reads keep working: {body}");
    assert_eq!(body["lines"][0], "sys-apps/seed flag1");
    // Writes are refused before any edit is attempted.
    let (status, body) = post_json(
        &t.base,
        "/api/v1/config/use",
        r#"{"atom":"sys-apps/hello","value":"-server"}"#,
    )
    .await;
    assert_eq!(status, 409, "dir write is refused: {body}");
    assert_eq!(body["error"]["code"], "config_is_directory");
    // No tmp litter beside the directory, no job recorded, seed intact.
    assert!(
        !outer.join("package.use.ponte-tmp").exists(),
        "no tmp litter beside the directory"
    );
    let (status, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(status, 200);
    assert_eq!(jobs.as_array().unwrap().len(), 0);
    assert_eq!(
        std::fs::read_to_string(use_dir.join("00-base")).expect("seed file"),
        "sys-apps/seed flag1\n"
    );
}

#[tokio::test]
async fn config_make_conf_get_effective_has_tokens_and_source_file() {
    let t = setup(NewsStub::Absent).await;
    let bin = t.dir.join("portuale");
    std::fs::write(
        &bin,
        "#!/bin/bash\nprintf '%s\\n' \"CFLAGS='-O2'\" \"USE='alsa dbus'\"\n",
    )
    .unwrap();
    std::fs::write(t.dir.join("extra.conf"), "USE=\"alsa\"\n").unwrap();
    std::fs::write(
        t.dir.join("make.conf"),
        "source extra.conf\nCFLAGS=\"-O2\"\n",
    )
    .unwrap();
    let (_, body) = get_json(&t.base, "/api/v1/config/make-conf").await;
    assert_eq!(body["effective_available"], true, "{body}");
    let rows = body["effective"].as_array().unwrap();
    let get = |n: &str| rows.iter().find(|r| r["name"] == n).unwrap();
    let use_row = get("USE");
    assert!(
        use_row["source_file"]
            .as_str()
            .unwrap()
            .ends_with("extra.conf"),
        "{use_row}"
    );
    assert_eq!(
        use_row["tokens"],
        serde_json::json!([
            { "token": "alsa", "from_make_conf": true, "inert": false },
            { "token": "dbus", "from_make_conf": false, "inert": false },
        ])
    );
    // Not incremental: source_file but no tokens.
    let cflags = get("CFLAGS");
    assert_eq!(cflags["source_file"], "make.conf");
    assert!(cflags.get("tokens").is_none(), "{cflags}");
    // The sourced file's variable is also in `variables`.
    assert!(
        body["variables"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["name"] == "USE" && v["file"].as_str().unwrap().ends_with("extra.conf")),
        "{body}"
    );
}

#[tokio::test]
async fn config_make_conf_get_notes_unsupported_source_and_inert_minus_flags() {
    let t = setup(NewsStub::Absent).await;
    let bin = t.dir.join("portuale");
    std::fs::write(&bin, "#!/bin/bash\nprintf '%s\\n' \"USE='alsa'\"\n").unwrap();
    std::fs::write(t.dir.join("extra.conf"), "B=2\n").unwrap();
    std::fs::write(
        t.dir.join("make.conf"),
        "D=\".\"\nsource $D/extra.conf\nsource `touch pwned`\nUSE=\"${USE} -gtk\"\n",
    )
    .unwrap();
    let (_, body) = get_json(&t.base, "/api/v1/config/make-conf").await;
    let vars = body["variables"].as_array().unwrap();
    assert!(vars.iter().any(|v| v["name"] == "B"), "{body}");
    let notes = body["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{body}");
    assert!(notes[0].as_str().unwrap().contains("source `touch pwned`"));
    assert!(!t.dir.join("pwned").exists(), "a command was executed");
    let rows = body["effective"].as_array().unwrap();
    let use_row = rows.iter().find(|r| r["name"] == "USE").unwrap();
    assert_eq!(
        use_row["tokens"],
        serde_json::json!([
            { "token": "alsa", "from_make_conf": false, "inert": false },
            { "token": "-gtk", "from_make_conf": true, "inert": true },
        ])
    );
}

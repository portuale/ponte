//! Integration tests for the operations pages: Aggiornamenti (`/updates`),
//! Coda (`/queue`) and Configurazione (`/config`), their plain-form
//! actions and the extra-arguments validation (architecture §2.1).
//!
//! The real app is booted on an ephemeral port; `portuale` is a stub shell
//! script (tests only) that records its argv, prints the pretend fixture
//! and sleeps for `sys-apps/slow`. `eselect` is a stub on `PATH`, and
//! `PONTE_CONFIG_PROTECT` points at a scratch tree. Env vars are
//! process-global, so every test holds `ENV_LOCK`.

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
    "PONTE_EIX_CACHE",
    "PONTE_WORLD_FILE",
    "PONTE_USE_FILE",
    "PONTE_KEYWORDS_FILE",
    "PONTE_MASK_FILE",
    "PONTE_UNMASK_FILE",
    "PONTE_MAKE_CONF",
    "PONTE_MAKE_PROFILE",
    "PONTE_CONFIG_PROTECT",
    "PONTE_VDB_DIR",
    "PONTE_PORTAGE_DIR",
    "PONTE_TIMESTAMP_CHK",
    "PATH",
];

struct TestApp {
    base: String,
    cache: ponte_daemon::cache::ReadCache,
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
        "ponte-ops-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let bindir = dir.join("bin");
    std::fs::create_dir_all(&bindir).expect("test dir");
    std::fs::write(
        dir.join("fixture.json"),
        include_str!("pretend_fixture.json"),
    )
    .unwrap();
    let stub = format!(
        r#"#!/bin/bash
echo "$@" >> "{dir}/argv.log"
if [[ "$1 $2 $3" == "portageq envvar -v" ]]; then
  if [[ -f "{dir}/portageq.fail" ]]; then echo "portageq boom" >&2; exit 2; fi
  # Like the real portageq: exit 1 when a variable is empty, all printed.
  printf '%s\n' "ARCH=amd64" "CFLAGS='-O2 -pipe'" "MAKEOPTS='-j4'" "USE='alsa dbus'" "PORTAGE_BINHOST=''" "GENTOO_MIRRORS=http://mirror.invalid"; exit 1
elif [[ -f "{dir}/conflict.json" && "$*" == *--json* ]]; then cat "{dir}/conflict.json"; exit 1
elif [[ -f "{dir}/progress.flag" && "$*" == *--json* ]]; then
  printf '%s\n' '{{"ev":"progress","phase":"resolve","nodes":1240,"deps":3870,"restarts":2,"max_restarts":20,"elapsed_ms":8200}}' >&"$PORTUALE_EVENT_FD"; echo '[gentoo] Local copy of remote index' >&2; sleep 5; cat "{dir}/fixture.json"
elif [[ "$*" == *--depclean* && "$*" == *--pretend* ]]; then
  echo "Calculating removal order..."
  echo '{{"removal":[{{"category":"sys-apps","package":"old","version":"1.0","slot":"0"}},{{"category":"dev-libs","package":"orphan","version":"2.3-r1","slot":"2"}}],"preserved":["libfoo.so.1"]}}'
  echo "Number to remove: 2"
elif [[ "$*" == *sys-apps/slow* ]]; then exec sleep 30
elif [[ "$*" == *"--jobs 9"* ]]; then sleep 3; cat "{dir}/fixture.json"
elif [[ "$*" == *--pretend* || "$1 $2" == "emerge -puDN" || "$2" == -p* ]]; then cat "{dir}/fixture.json"
else echo "line one"; echo "line two"; exit 0
fi
"#,
        dir = dir.display()
    );
    let bin = dir.join("portuale");
    write_exec(&bin, &stub);
    write_exec(
        &bindir.join("eselect"),
        "#!/bin/bash\necho 'News items:'\necho '  [1]  2026-11-28  Primo titolo'\necho '  [2]  2026-11-15  Secondo titolo'\n",
    );
    // Pending config update with a real difference.
    let etc = dir.join("etc/ssh");
    std::fs::create_dir_all(&etc).unwrap();
    std::fs::write(etc.join("sshd_config"), "PermitRootLogin no\nPort 22\n").unwrap();
    std::fs::write(
        etc.join("._cfg0000_sshd_config"),
        "#PermitRootLogin prohibit-password\nPort 22\n",
    )
    .unwrap();

    let old_path = std::env::var("PATH").unwrap_or_default();
    // SAFETY: env is locked for the whole test body via the guard.
    unsafe {
        for k in KEYS {
            std::env::remove_var(k);
        }
        std::env::set_var("PATH", format!("{}:{old_path}", bindir.display()));
        std::env::set_var("PONTE_PORTUALE_BIN", bin.to_str().unwrap());
        std::env::set_var("PONTE_JOB_DIR", dir.join("jobs").to_str().unwrap());
        std::env::set_var("PONTE_WORLD_FILE", dir.join("world").to_str().unwrap());
        std::env::set_var("PONTE_USE_FILE", dir.join("package.use").to_str().unwrap());
        std::env::set_var(
            "PONTE_KEYWORDS_FILE",
            dir.join("package.accept_keywords").to_str().unwrap(),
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
        std::env::set_var("PONTE_CONFIG_PROTECT", dir.join("etc").to_str().unwrap());
        // Hermetic read-cache watcher: never look at the host's VDB.
        std::env::set_var("PONTE_VDB_DIR", dir.join("vdb").to_str().unwrap());
        std::env::set_var("PONTE_PORTAGE_DIR", dir.join("portage").to_str().unwrap());
        std::env::set_var(
            "PONTE_TIMESTAMP_CHK",
            dir.join("timestamp.chk").to_str().unwrap(),
        );
    }
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = AppState::new(config, jobs);
    let cache = state.cache.clone();
    state.start_watcher_every(Duration::from_millis(100));
    tokio::spawn(async move {
        axum::serve(listener, app(state)).await.unwrap();
    });
    TestApp {
        base: format!("http://{addr}"),
        cache,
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
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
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

async fn post_json(base: &str, path: &str, body: &str) -> Resp {
    request(base, "POST", path, "application/json", body).await
}

fn argv_log(t: &TestApp) -> String {
    std::fs::read_to_string(t.dir.join("argv.log")).unwrap_or_default()
}

async fn wait_terminal(base: &str, id: &str) -> Value {
    for _ in 0..100 {
        let j = get(base, &format!("/api/v1/jobs/{id}")).await.json();
        if matches!(j["status"].as_str(), Some("done" | "failed" | "cancelled")) {
            return j;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("job {id} did not finish");
}

// --- Aggiornamenti ----------------------------------------------------

#[tokio::test]
async fn updates_page_shows_summary_options_and_full_plan() {
    let t = setup().await;
    let r = get(&t.base, "/updates").await;
    assert_eq!(r.status, 200);
    let html = r.body;
    assert!(html.contains("sys-apps/portage"), "plan row");
    assert!(
        html.contains("3.0.65") && html.contains("3.0.66"),
        "from/to"
    );
    assert!(html.contains("Aggiorna tutto (2)"), "merge-bound count");
    assert!(html.contains("2 news non lette"), "news banner: {html}");
    assert!(html.contains("name=\"extra\""), "extra args field");
    assert!(html.contains("Argomenti extra"));
    for opt in [
        "name=\"deep\"",
        "name=\"newuse\"",
        "name=\"with_bdeps\"",
        "name=\"usepkg\"",
        "name=\"keep_going\"",
    ] {
        assert!(html.contains(opt), "missing option {opt}");
    }
    assert!(html.contains("method=\"post\" action=\"/updates\""));
    assert!(
        html.contains("dipendenza di sys-apps/portage"),
        "why column"
    );
    assert!(html.contains("/packages/sys-apps/portage"), "package link");
    // Pinned plan argv.
    assert!(argv_log(&t).contains("emerge -puDN @world --json"));
}

/// `portuale emerge -p --json` exits 1 on slot conflicts but still prints the
/// plan: /updates must show the plan plus a banner, not "pretend fallito".
#[tokio::test]
async fn updates_shows_slot_conflict_banner_on_exit_1_plan() {
    let t = setup().await;
    std::fs::write(
        t.dir.join("conflict.json"),
        r#"{"entries":[{"category":"app-editors","package":"vim","merge_order":0,"outcome":"upgrade","version":"9.2.1302","from_version":"9.2.1229"}],"slot_conflicts":[{"category":"dev-libs","package":"openssl","slot":"0","resolved_version":"4.1.0","conflicting_atom":">=dev-libs/openssl-1.0.1h-r2:0/3=","instances":[]}]}"#,
    )
    .unwrap();
    let r = get(&t.base, "/updates").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("ops-conflicts"), "{}", r.body);
    assert!(r.body.contains("1 conflitti di slot"));
    assert!(r.body.contains("dev-libs/openssl:0"));
    assert!(r.body.contains("app-editors/vim"), "plan still listed");
    assert!(!r.body.contains("pretend fallito"));
}

const CONFLICT_ENTRIES: &str = r#""entries":[{"category":"app-editors","package":"vim","merge_order":0,"outcome":"upgrade","version":"9.2.1302","from_version":"9.2.1229"}],"slot_conflicts":[{"category":"dev-libs","package":"openssl","slot":"0","resolved_version":"4.1.0","conflicting_atom":"x","instances":[]}]"#;

/// P5: a complete plan (`aborted: null`) with slot conflicts keeps
/// "Aggiorna tutto" enabled, no confirmation.
#[tokio::test]
async fn updates_button_stays_active_with_a_complete_plan_and_conflicts() {
    let t = setup().await;
    std::fs::write(
        t.dir.join("conflict.json"),
        format!("{{{CONFLICT_ENTRIES},\"aborted\":null}}"),
    )
    .unwrap();
    let r = get(&t.base, "/updates").await;
    assert!(r.body.contains("può partire"), "{}", r.body);
    assert!(r.body.contains("Aggiorna tutto (1)"));
    assert!(!r.body.contains("Nessun piano utilizzabile"));
    assert!(!r.body.contains("form=\"updates-opts\" disabled"));
}

/// P5: when the resolver aborts there is no usable plan: the button is
/// disabled and the reason is shown.
#[tokio::test]
async fn updates_button_disabled_when_the_resolver_aborted() {
    let t = setup().await;
    std::fs::write(
        t.dir.join("conflict.json"),
        format!(
            "{{{CONFLICT_ENTRIES},\"aborted\":{{\"reason\":\"masked-dep\",\"atom\":\"dev-libs/foo\",\"parent\":\"app-misc/bar-1\"}}}}"
        ),
    )
    .unwrap();
    let r = get(&t.base, "/updates").await;
    assert!(r.body.contains("Nessun piano utilizzabile"), "{}", r.body);
    assert!(r.body.contains("dipendenza mascherata dev-libs/foo"));
    assert!(r.body.contains("form=\"updates-opts\" disabled"));
    assert!(!r.body.contains("Aggiorna tutto ("));
}

/// P2: after the system changed the cached list is still served at once,
/// greyed out and marked obsolete with "Aggiorna tutto" disabled; once the
/// background recompute lands the page is fresh again.
#[tokio::test]
async fn updates_cached_list_turns_obsolete_after_a_system_change() {
    let t = setup().await;
    let first = get(&t.base, "/updates").await;
    assert!(
        first.body.contains("data-stale=\"false\""),
        "{}",
        first.body
    );
    assert!(first.body.contains("Piano calcolato"));
    assert!(first.body.contains("Aggiorna tutto (2)"));
    assert!(!first.body.contains("title=\"Elenco obsoleto"));
    tokio::time::sleep(Duration::from_millis(250)).await; // watcher baseline
    std::fs::write(t.dir.join("world"), "sys-apps/portage\n").unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await; // watcher notices
    let runs_before = argv_log(&t).matches("--json").count();
    let stale = get(&t.base, "/updates").await;
    assert!(
        stale.body.contains("sys-apps/portage"),
        "old list still shown"
    );
    assert!(stale.body.contains("data-stale=\"true\""), "{}", stale.body);
    assert!(
        stale
            .body
            .contains("il sistema è cambiato dopo il calcolo, obsoleto")
    );
    assert!(
        stale.body.contains("hx-trigger=\"every 1s\""),
        "polls while stale"
    );
    assert!(
        stale.body.contains("title=\"Elenco obsoleto"),
        "apply disabled"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    let fresh = get(&t.base, "/updates").await;
    assert!(
        fresh.body.contains("data-stale=\"false\""),
        "{}",
        fresh.body
    );
    assert!(!fresh.body.contains("hx-trigger=\"every 1s\""));
    // One recompute for the invalidation, shared by every request.
    assert_eq!(argv_log(&t).matches("--json").count(), runs_before + 1);
}

/// P3: while the plan is computing, the fragment shows the latest `progress`
/// event of portuale (numbers, and a bar only for the restart budget).
#[tokio::test]
async fn plan_fragment_shows_resolver_progress() {
    let t = setup().await;
    std::fs::write(t.dir.join("progress.flag"), "").unwrap();
    // Other options than the warmed default: a new computation starts.
    let url = "/fragments/updates-plan?opts=1&deep=on&newuse=on&usepkg=on";
    let _ = get(&t.base, url).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let frag = get(&t.base, url).await;
    assert!(
        frag.body
            .contains("1.240 pacchetti analizzati · 3.870 dipendenze · riavvio 2 di 20"),
        "{}",
        frag.body
    );
    assert!(frag.body.contains("<progress max=\"100\" value=\"10\">"));
    assert!(frag.body.contains("hx-trigger=\"every 1s\""));
    // P22: the latest stderr line of the child sits under the progress.
    assert!(
        frag.body.contains(
            "<span class=\"muted ops-stderr mono\">[gentoo] Local copy of remote index</span>"
        ),
        "{}",
        frag.body
    );
}

/// P17: the JSON API reuses a fresh cached value (no second spawn) and
/// recomputes once the cache is invalidated.
#[tokio::test]
async fn api_updates_is_served_from_the_cache_when_fresh() {
    let t = setup().await;
    let runs = |t: &TestApp| argv_log(t).matches("--json").count();
    let a = get(&t.base, "/api/v1/updates").await;
    assert_eq!(a.status, 200);
    let n = runs(&t);
    assert!(n >= 1);
    let b = get(&t.base, "/api/v1/updates").await;
    assert_eq!(b.body, a.body);
    // The plan page shares the same key.
    get(&t.base, "/updates").await;
    assert_eq!(runs(&t), n, "no further spawn: {}", argv_log(&t));
    t.cache.invalidate();
    let c = get(&t.base, "/api/v1/updates").await;
    assert_eq!(c.status, 200);
    assert_eq!(runs(&t), n + 1, "recomputed after invalidate");
}

/// P17: a finished write job bumps the cache generation itself (the
/// watcher only sees the filesystem change later, or never for a no-op).
#[tokio::test]
async fn finished_job_invalidates_the_read_cache() {
    let t = setup().await;
    let before = t.cache.generation();
    let job = post_json(&t.base, "/api/v1/operations/sync", "{}")
        .await
        .json();
    let id = job["job_id"].as_str().unwrap().to_owned();
    wait_terminal(&t.base, &id).await;
    assert!(t.cache.generation() > before);
    let n = argv_log(&t).matches("--json").count();
    get(&t.base, "/api/v1/updates").await;
    assert_eq!(argv_log(&t).matches("--json").count(), n + 1);
}

/// Unchanged system: reopening the page does not run the resolver again.
#[tokio::test]
async fn updates_reopen_is_served_from_cache() {
    let t = setup().await;
    get(&t.base, "/updates").await;
    get(&t.base, "/updates").await;
    get(&t.base, "/fragments/updates-plan?opts=1&deep=on&newuse=on").await;
    assert_eq!(argv_log(&t).matches("--json").count(), 1);
}

/// Changing a checkbox: until the list for the new options exists the
/// previous one is shown greyed out, labelled as computed with other
/// options; the "Aggiorna tutto" block travels out of band, disabled.
#[tokio::test]
async fn updates_fragment_shows_other_options_list_as_obsolete() {
    let t = setup().await;
    get(&t.base, "/updates").await; // caches the default plan
    let r = get(
        &t.base,
        "/fragments/updates-plan?opts=1&deep=on&newuse=on&extra=--jobs%209",
    )
    .await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("data-stale=\"true\""), "{}", r.body);
    assert!(r.body.contains("con altre opzioni"), "{}", r.body);
    assert!(r.body.contains("sys-apps/portage"), "previous list shown");
    assert!(r.body.contains("hx-swap-oob=\"outerHTML\""));
    assert!(r.body.contains("title=\"Elenco obsoleto"));
    assert!(!r.body.contains("<html"), "fragment only");
}

#[tokio::test]
async fn updates_fragment_reports_invalid_extra_inline() {
    let t = setup().await;
    let r = get(&t.base, "/fragments/updates-plan?opts=1&extra=--sync").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("Argomento 1"), "{}", r.body);
    assert!(!argv_log(&t).contains("--sync"));
}

#[tokio::test]
async fn updates_without_conflicts_has_no_banner() {
    let t = setup().await;
    let r = get(&t.base, "/updates").await;
    assert!(!r.body.contains("ops-conflicts"));
}

#[tokio::test]
async fn updates_recompute_passes_validated_extra_to_pretend() {
    let t = setup().await;
    let r = get(
        &t.base,
        "/updates?opts=1&deep=on&usepkg=on&extra=--exclude%20dev-lang%2Frust%20--jobs%204",
    )
    .await;
    assert_eq!(r.status, 200);
    assert!(
        argv_log(&t)
            .contains("emerge -puD --usepkg --exclude dev-lang/rust --jobs 4 @world --json"),
        "argv: {}",
        argv_log(&t)
    );
    assert!(
        r.body
            .contains("value=\"--exclude dev-lang/rust --jobs 4\"")
    );
}

#[tokio::test]
async fn updates_invalid_extra_shows_inline_error_and_skips_pretend() {
    let t = setup().await;
    for (extra, token) in [
        ("--sync", "--sync"),
        ("--deep%20%3B%20rm", ";"),
        ("FOO%3Dbar", "FOO=bar"),
        ("--root%20%2Fmnt", "--root"),
    ] {
        let r = get(&t.base, &format!("/updates?extra={extra}")).await;
        assert_eq!(r.status, 422, "{extra}");
        assert!(r.body.contains("aria-invalid=\"true\""), "{extra}");
        assert!(r.body.contains("id=\"extra-error\""), "{extra}");
        assert!(
            r.body
                .contains(&format!("<mark class=\"mono\">{token}</mark>")),
            "{extra}: {}",
            r.body
        );
    }
    assert!(
        argv_log(&t).is_empty(),
        "no pretend must run for rejected input: {}",
        argv_log(&t)
    );
}

#[tokio::test]
async fn api_updates_rejects_invalid_arg_with_422() {
    let t = setup().await;
    let r = get(&t.base, "/api/v1/updates?extra=%24%28id%29").await;
    assert_eq!(r.status, 422);
    let e = &r.json()["error"];
    assert_eq!(e["code"], "invalid_arg");
    assert_eq!(e["index"], 0);
    assert_eq!(e["token"], "$(id)");
    assert!(e["reason"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(argv_log(&t).is_empty());
    let ok = get(&t.base, "/api/v1/updates?extra=--keep-going").await;
    assert_eq!(ok.status, 200);
}

#[tokio::test]
async fn operations_update_validates_extra_and_builds_argv() {
    let t = setup().await;
    let r = post_json(
        &t.base,
        "/api/v1/operations/update",
        r#"{"target":"world","usepkg":true,"extra":"--exclude dev-lang/rust"}"#,
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    let id = r.json()["job_id"].as_str().unwrap().to_owned();
    let job = get(&t.base, &format!("/api/v1/jobs/{id}")).await.json();
    let argv: Vec<&str> = job["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        &argv[1..],
        [
            "emerge",
            "-uDN",
            "--usepkg",
            "--exclude",
            "dev-lang/rust",
            "@world"
        ]
    );

    let before = get(&t.base, "/api/v1/jobs")
        .await
        .json()
        .as_array()
        .unwrap()
        .len();
    for bad in [
        "--unmerge",
        "--depclean",
        "--config",
        "--ask",
        "--color",
        "--sysroot=/x",
        "MAKEOPTS=-j99",
        "a;b",
        "--bogus",
    ] {
        let body = serde_json::json!({"target": "world", "extra": bad}).to_string();
        let r = post_json(&t.base, "/api/v1/operations/update", &body).await;
        assert_eq!(r.status, 422, "{bad}: {}", r.body);
        assert_eq!(r.json()["error"]["code"], "invalid_arg", "{bad}");
    }
    let after = get(&t.base, "/api/v1/jobs")
        .await
        .json()
        .as_array()
        .unwrap()
        .len();
    assert_eq!(before, after, "rejected input must not create jobs");
}

#[tokio::test]
async fn updates_form_post_starts_job_or_rejects() {
    let t = setup().await;
    let r = post_form(
        &t.base,
        "/updates",
        "opts=1&target=world&deep=on&newuse=on&keep_going=on&extra=--jobs+2",
    )
    .await;
    assert_eq!(r.status, 303, "{}", r.body);
    let loc = r.header("location").unwrap().to_owned();
    let id = loc
        .strip_prefix("/queue?job=")
        .expect("redirect to queue")
        .to_owned();
    let job = wait_terminal(&t.base, &id).await;
    assert_eq!(job["kind"], "update");
    let line = job["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        line.ends_with("emerge -uDN --keep-going --jobs 2 @world"),
        "{line}"
    );

    let jobs_before = get(&t.base, "/api/v1/jobs")
        .await
        .json()
        .as_array()
        .unwrap()
        .len();
    let r = post_form(&t.base, "/updates", "opts=1&deep=on&extra=--sync").await;
    assert_eq!(r.status, 422);
    assert!(r.body.contains("id=\"extra-error\""));
    assert!(r.body.contains("checked"), "checkbox state is kept");
    let jobs_after = get(&t.base, "/api/v1/jobs")
        .await
        .json()
        .as_array()
        .unwrap()
        .len();
    assert_eq!(jobs_before, jobs_after);
}

#[tokio::test]
async fn updates_form_records_user_extra_and_marks_it_on_job_page() {
    let t = setup().await;
    let r = post_form(
        &t.base,
        "/updates",
        "opts=1&target=world&deep=on&extra=--oneshot",
    )
    .await;
    assert_eq!(r.status, 303, "{}", r.body);
    let id = r
        .header("location")
        .unwrap()
        .trim_start_matches("/queue?job=")
        .to_owned();
    let job = wait_terminal(&t.base, &id).await;
    // [bin, emerge, -uD, --oneshot, @world]
    assert_eq!(job["argv"][3], "--oneshot");
    assert_eq!(job["user_extra"], serde_json::json!([3]));
    let page = get(&t.base, &format!("/queue?job={id}")).await;
    assert!(
        page.body
            .contains("<span class=\"ops-extra\" title=\"argomento extra\">--oneshot</span>"),
        "{}",
        page.body
    );
    assert_eq!(page.body.matches("title=\"argomento extra\"").count(), 1);

    let r = post_form(&t.base, "/updates", "opts=1&target=world").await;
    let id = r
        .header("location")
        .unwrap()
        .trim_start_matches("/queue?job=")
        .to_owned();
    let job = wait_terminal(&t.base, &id).await;
    assert!(job.get("user_extra").is_none());
    let page = get(&t.base, &format!("/queue?job={id}")).await;
    assert!(!page.body.contains("argomento extra"));
}

#[tokio::test]
async fn updates_exclude_recomputes_plan_with_exclude_args() {
    let t = setup().await;
    let r = get(
        &t.base,
        "/updates?opts=1&deep=on&newuse=on&exclude=dev-lang%2Frust&add_exclude=sys-apps%2Fportage",
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(
        argv_log(&t).contains(
            "emerge -puDN --exclude dev-lang/rust --exclude sys-apps/portage @world --json"
        ),
        "argv: {}",
        argv_log(&t)
    );
    assert!(
        r.body.contains("Il piano esclude 2 pacchetti"),
        "{}",
        r.body
    );
    assert!(r.body.contains(
        "name=\"exclude\" form=\"updates-opts\" value=\"dev-lang/rust sys-apps/portage\""
    ));
    assert!(
        r.body
            .contains("name=\"remove_exclude\" value=\"dev-lang/rust\"")
    );
    assert!(r.body.contains("name=\"add_exclude\""));
    // "Riammetti": the plan is recomputed without that atom.
    let r = get(
        &t.base,
        "/updates?opts=1&deep=on&newuse=on&exclude=dev-lang%2Frust+sys-apps%2Fportage&remove_exclude=dev-lang%2Frust",
    )
    .await;
    assert!(
        r.body.contains("Il piano esclude 1 pacchetto"),
        "{}",
        r.body
    );
    assert!(
        argv_log(&t).contains("emerge -puDN --exclude sys-apps/portage @world --json"),
        "argv: {}",
        argv_log(&t)
    );
    // Fragment (htmx) path.
    let r = get(
        &t.base,
        "/fragments/updates-plan?opts=1&deep=on&newuse=on&add_exclude=app-misc%2Ffoo",
    )
    .await;
    assert!(
        r.body.contains("Il piano esclude 1 pacchetto"),
        "{}",
        r.body
    );
    assert!(
        argv_log(&t).contains("emerge -puDN --exclude app-misc/foo @world --json"),
        "argv: {}",
        argv_log(&t)
    );
}

#[tokio::test]
async fn updates_form_post_passes_exclude_to_job_without_marking_it_extra() {
    let t = setup().await;
    let r = post_form(
        &t.base,
        "/updates",
        "opts=1&target=world&deep=on&exclude=dev-lang%2Frust+app-misc%2Ffoo&extra=--oneshot",
    )
    .await;
    assert_eq!(r.status, 303, "{}", r.body);
    let id = r
        .header("location")
        .unwrap()
        .trim_start_matches("/queue?job=")
        .to_owned();
    let job = wait_terminal(&t.base, &id).await;
    let argv: Vec<&str> = job["argv"]
        .as_array()
        .unwrap()
        .iter()
        .skip(1)
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        argv,
        [
            "emerge",
            "-uD",
            "--exclude",
            "dev-lang/rust",
            "--exclude",
            "app-misc/foo",
            "--oneshot",
            "@world"
        ]
    );
    assert_eq!(job["user_extra"], serde_json::json!([7]));
}

#[tokio::test]
async fn updates_invalid_exclude_atom_starts_nothing() {
    let t = setup().await;
    let count = |t: &TestApp| {
        let base = t.base.clone();
        async move {
            get(&base, "/api/v1/jobs")
                .await
                .json()
                .as_array()
                .unwrap()
                .len()
        }
    };
    let before = count(&t).await;
    let r = post_form(&t.base, "/updates", "opts=1&target=world&exclude=nope").await;
    assert_eq!(r.status, 422);
    let r = get(&t.base, "/updates?opts=1&add_exclude=a%2Fb%3Bc").await;
    assert_eq!(r.status, 422);
    for body in [
        r#"{"target":"world","exclude":["ok/pkg","bad;atom"]}"#,
        r#"{"target":"world","exclude":"nope"}"#,
    ] {
        let r = post_json(&t.base, "/api/v1/operations/update", body).await;
        assert_eq!(r.status, 422, "{body}");
        assert_eq!(r.json()["error"]["code"], "invalid_atom", "{body}");
    }
    assert_eq!(before, count(&t).await);
}

#[tokio::test]
async fn operations_update_accepts_exclude_array_or_string() {
    let t = setup().await;
    for (body, want) in [
        (
            r#"{"target":"world","exclude":["dev-lang/rust","app-misc/foo"]}"#,
            "--exclude dev-lang/rust --exclude app-misc/foo @world",
        ),
        (
            r#"{"target":"system","exclude":"dev-lang/rust"}"#,
            "--exclude dev-lang/rust @system",
        ),
    ] {
        let r = post_json(&t.base, "/api/v1/operations/update", body).await;
        assert_eq!(r.status, 202, "{}", r.body);
        let id = r.json()["job_id"].as_str().unwrap().to_owned();
        let job = wait_terminal(&t.base, &id).await;
        let line = job["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(line.ends_with(&format!("emerge -uDN {want}")), "{line}");
        assert!(job.get("user_extra").is_none());
    }
}

#[tokio::test]
async fn updates_sync_button_enqueues_sync_job() {
    let t = setup().await;
    let r = post_form(&t.base, "/updates/sync", "").await;
    assert_eq!(r.status, 303);
    let id = r
        .header("location")
        .unwrap()
        .trim_start_matches("/queue?job=")
        .to_owned();
    let job = wait_terminal(&t.base, &id).await;
    assert_eq!(job["kind"], "sync");
}

// --- Coda ---------------------------------------------------------------

#[tokio::test]
async fn queue_lists_active_queued_history_with_log_window() {
    let t = setup().await;
    let done = post_json(&t.base, "/api/v1/operations/sync", "{}")
        .await
        .json()["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_terminal(&t.base, &done).await;
    let slow = post_json(
        &t.base,
        "/api/v1/operations/install",
        r#"{"atom":"sys-apps/slow"}"#,
    )
    .await
    .json()["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let queued = post_json(
        &t.base,
        "/api/v1/operations/install",
        r#"{"atom":"app-misc/queued"}"#,
    )
    .await
    .json()["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Wait until the slow job is running.
    for _ in 0..50 {
        if get(&t.base, &format!("/api/v1/jobs/{slow}")).await.json()["status"] == "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let page = get(&t.base, "/queue").await;
    assert_eq!(page.status, 200);
    let html = page.body;
    assert!(html.contains("Attivo") && html.contains("In coda") && html.contains("Storico"));
    assert!(html.contains(&format!("/queue?job={slow}")));
    assert!(html.contains(&format!("/queue?job={queued}")));
    assert!(html.contains(&format!("/queue?job={done}")));
    assert!(
        html.contains("in esecuzione") && html.contains("in attesa") && html.contains("completato")
    );
    // Default selection is the running job: <ponte-log> + cancel + the three tabs.
    assert!(html.contains(&format!("<ponte-log job=\"{slow}\"")));
    assert!(html.contains(&format!("action=\"/queue/{slow}/cancel\"")));
    assert!(html.contains(&format!("href=\"/queue?job={slow}&amp;tab=packages\"")));
    assert!(html.contains(&format!("href=\"/queue?job={slow}&amp;tab=elog\"")));
    assert!(
        !html.contains("richiede portuale-agent"),
        "the tabs work now, nothing is waiting for the agent"
    );
    assert!(
        html.contains("hx-get=\"/fragments/queue-job?job="),
        "active head polls"
    );

    // Queued job: waiting state.
    let q = get(&t.base, &format!("/fragments/queue-job?job={queued}")).await;
    assert!(
        q.body
            .contains("In attesa: parte quando il job precedente termina")
    );

    // Finished job: no cancel, has retry + done note, head no longer polls.
    let d = get(&t.base, &format!("/fragments/queue-job?job={done}")).await;
    assert!(d.body.contains("Completato"));
    assert!(d.body.contains(&format!("action=\"/queue/{done}/retry\"")));
    assert!(!d.body.contains("/cancel\""));
    assert!(!d.body.contains("hx-trigger"));

    // Cancel (plain form): redirect, job ends cancelled.
    let r = post_form(&t.base, &format!("/queue/{slow}/cancel"), "").await;
    assert_eq!(r.status, 303);
    assert_eq!(wait_terminal(&t.base, &slow).await["status"], "cancelled");
    // The queued one now runs and finishes; cancelled jobs can be retried.
    wait_terminal(&t.base, &queued).await;
    let c = get(&t.base, &format!("/fragments/queue-job?job={slow}")).await;
    assert!(c.body.contains("Annullato"));
    assert!(c.body.contains(&format!("action=\"/queue/{slow}/retry\"")));
}

#[tokio::test]
async fn queue_retry_requeues_stored_argv_and_log_downloads() {
    let t = setup().await;
    let first = post_json(
        &t.base,
        "/api/v1/operations/install",
        r#"{"atom":"app-misc/hello"}"#,
    )
    .await
    .json()["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let job = wait_terminal(&t.base, &first).await;
    let r = post_form(&t.base, &format!("/queue/{first}/retry"), "").await;
    assert_eq!(r.status, 303);
    let new_id = r
        .header("location")
        .unwrap()
        .trim_start_matches("/queue?job=")
        .to_owned();
    assert_ne!(new_id, first);
    let again = wait_terminal(&t.base, &new_id).await;
    assert_eq!(again["argv"], job["argv"]);
    assert_eq!(again["kind"], "install");

    let log = get(&t.base, &format!("/queue/{new_id}/log")).await;
    assert_eq!(log.status, 200);
    assert!(
        log.header("content-type")
            .unwrap()
            .starts_with("text/plain")
    );
    assert!(
        log.header("content-disposition")
            .unwrap()
            .contains(&format!("{new_id}.log"))
    );
    assert!(log.body.contains("line one"));

    let missing = post_form(&t.base, "/queue/NOPE/retry", "").await;
    assert_eq!(missing.status, 404);
    let page = get(&t.base, "/queue?job=NOPE").await;
    assert_eq!(page.status, 404);
}

#[tokio::test]
async fn queue_empty_state_renders() {
    let t = setup().await;
    let r = get(&t.base, "/queue").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("Nessun job selezionato"));
    assert!(r.body.contains("Ancora nessun job concluso"));
}

// --- Configurazione -------------------------------------------------------

#[tokio::test]
async fn config_world_add_and_remove_are_atomic_and_rendered() {
    let t = setup().await;
    let r = get(&t.base, "/config").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("Il file world è vuoto"));
    let r = post_form(&t.base, "/config/world", "add=app-editors%2Fvim").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("Aggiunto al world: app-editors/vim"));
    assert!(r.body.contains("name=\"remove\" value=\"app-editors/vim\""));
    assert_eq!(
        std::fs::read_to_string(t.dir.join("world")).unwrap(),
        "app-editors/vim\n"
    );
    let r = post_form(&t.base, "/config/world", "remove=app-editors%2Fvim").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("Tolto dal world"));
    assert_eq!(
        std::fs::read_to_string(t.dir.join("world")).unwrap().trim(),
        ""
    );
    // Invalid input: 422 with the API message, file untouched.
    let r = post_form(&t.base, "/config/world", "add=%3B+rm+-rf").await;
    assert_eq!(r.status, 422);
    assert!(r.body.contains("role=\"alert\""));
}

#[tokio::test]
async fn config_use_add_list_and_remove_exact_line() {
    let t = setup().await;
    let r = post_form(
        &t.base,
        "/config/use",
        "atom=media-video%2Fffmpeg&value=vaapi+-vdpau",
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("Aggiunta la riga"));
    let file = t.dir.join("package.use");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "media-video/ffmpeg vaapi -vdpau\n"
    );
    let page = get(&t.base, "/config?s=use").await.body;
    assert!(page.contains("media-video/ffmpeg") && page.contains("vaapi -vdpau"));
    assert!(page.contains("package.use"), "file column");
    // Add a second line, then remove only the first.
    post_form(
        &t.base,
        "/config/use",
        "atom=app-editors%2Fvim&value=python",
    )
    .await;
    let r = post_form(
        &t.base,
        "/config/use",
        "atom=media-video%2Fffmpeg&value=vaapi+-vdpau&remove=on",
    )
    .await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("Eliminata la riga"));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "app-editors/vim python\n"
    );
    // API: remove through the JSON endpoint too.
    let r = post_json(
        &t.base,
        "/api/v1/config/use",
        r#"{"atom":"app-editors/vim","value":"python","remove":true}"#,
    )
    .await;
    assert_eq!(r.status, 202);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "");
    // Bad flag value is rejected.
    let r = post_form(&t.base, "/config/use", "atom=a%2Fb&value=x%3By").await;
    assert_eq!(r.status, 422);
}

#[tokio::test]
async fn config_keywords_tab_reads_file_and_directory() {
    let t = setup().await;
    let path = t.dir.join("package.accept_keywords");
    // Missing path: a clear message, never an error.
    let r = get(&t.base, "/config?s=keywords").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("file non presente"), "{}", r.body);
    // Plain file: atom and keywords are split, comments skipped.
    std::fs::write(
        &path,
        "# comment\napp-editors/vim ~amd64\ndev-lang/rust ~amd64\n",
    )
    .unwrap();
    let html = get(&t.base, "/config?s=keywords").await.body;
    assert!(html.contains("app-editors/vim") && html.contains("~amd64"));
    assert!(html.contains("package.accept_keywords"), "source file");
    assert!(!html.contains("in arrivo"), "tab is implemented: {html}");
    // Directory layout: every file is read, sorted, and labelled.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("00-base"), "sys-apps/portage ~amd64\n").unwrap();
    std::fs::write(path.join("10-local"), "app-misc/tool **\n").unwrap();
    let html = get(&t.base, "/config?s=keywords").await.body;
    assert!(html.contains("package.accept_keywords/00-base"), "{html}");
    assert!(html.contains("package.accept_keywords/10-local"), "{html}");
    assert!(html.contains("sys-apps/portage") && html.contains("app-misc/tool"));
}

#[tokio::test]
async fn config_mask_tab_shows_mask_and_unmask() {
    let t = setup().await;
    let r = get(&t.base, "/config?s=mask").await;
    assert_eq!(r.status, 200);
    assert_eq!(
        r.body.matches("file non presente").count(),
        2,
        "both sections report the missing files: {}",
        r.body
    );
    std::fs::write(t.dir.join("package.mask"), ">=sys-apps/portage-3.0\n").unwrap();
    std::fs::write(t.dir.join("package.unmask"), "sys-apps/portage\n").unwrap();
    let html = get(&t.base, "/config?s=mask").await.body;
    assert!(html.contains("package.mask") && html.contains("package.unmask"));
    assert!(html.contains("sys-apps/portage-3.0"), "{html}");
    assert!(html.contains("sys-apps/portage"));
    assert!(!html.contains("file non presente"), "{html}");
}

#[tokio::test]
async fn config_mask_tab_reads_directories() {
    let t = setup().await;
    for (name, line) in [
        ("package.mask", "app-editors/vim\n"),
        ("package.unmask", "app-editors/vim\n"),
    ] {
        let path = t.dir.join(name);
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("00-base"), line).unwrap();
        std::fs::write(path.join("10-local"), "dev-lang/rust\n").unwrap();
    }
    let html = get(&t.base, "/config?s=mask").await.body;
    for label in [
        "package.mask/00-base",
        "package.mask/10-local",
        "package.unmask/00-base",
        "package.unmask/10-local",
    ] {
        assert!(html.contains(label), "missing {label}: {html}");
    }
}

#[tokio::test]
async fn config_make_conf_hides_secret_values() {
    let t = setup().await;
    let r = get(&t.base, "/config?s=make-conf").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("file non presente"), "{}", r.body);
    std::fs::write(
        t.dir.join("make.conf"),
        "# comment\nCFLAGS=\"-O2 -pipe\"\nexport GENTOO_MIRRORS=https://example.invalid\nAPI_TOKEN=\"tok-123\"\nSECRET_KEY=abc\nPASSWORD= hunter2\nsource /etc/portage/make.conf.local\n",
    )
    .unwrap();
    let html = get(&t.base, "/config?s=make-conf").await.body;
    assert!(
        html.contains("CFLAGS") && html.contains("-O2 -pipe"),
        "{html}"
    );
    assert!(html.contains("GENTOO_MIRRORS") && html.contains("https://example.invalid"));
    assert!(html.contains("API_TOKEN") && html.contains("SECRET_KEY") && html.contains("PASSWORD"));
    assert_eq!(html.matches("••• nascosto").count(), 3, "{html}");
    for secret in ["tok-123", "abc", "hunter2"] {
        assert!(!html.contains(secret), "secret {secret} leaked: {html}");
    }
}

#[tokio::test]
async fn config_make_conf_reads_directory() {
    let t = setup().await;
    let dir = t.dir.join("make.conf");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("00-base.conf"), "CFLAGS=\"-O2\"\n").unwrap();
    std::fs::write(dir.join("10-local.conf"), "MAKEOPTS=\"-j8\"\n").unwrap();
    let html = get(&t.base, "/config?s=make-conf").await.body;
    assert!(html.contains("make.conf/00-base.conf"), "{html}");
    assert!(html.contains("make.conf/10-local.conf"), "{html}");
    assert!(html.contains("CFLAGS") && html.contains("MAKEOPTS"));
}

#[tokio::test]
async fn config_news_lists_unread_items_with_agent_gated_actions() {
    let t = setup().await;
    let html = get(&t.base, "/config?s=news").await.body;
    assert!(html.contains("Primo titolo") && html.contains("Secondo titolo"));
    assert!(html.contains("2026-11-28"));
    assert!(html.contains("richiede portuale-agent"));
    // The badge shows the unread count on every section.
    let world = get(&t.base, "/config").await.body;
    assert!(world.contains("<span class=\"ops-n\">2</span>"));
}

#[tokio::test]
async fn config_files_shows_diff_of_pending_update() {
    let t = setup().await;
    let html = get(&t.base, "/config?s=files").await.body;
    assert!(html.contains("sshd_config"));
    assert!(html.contains("._cfg0000_sshd_config"));
    assert!(
        html.contains("ops-d-r\">-PermitRootLogin no"),
        "removed line: {html}"
    );
    assert!(html.contains("ops-d-a\">+#PermitRootLogin prohibit-password"));
    assert!(html.contains("Tieni il mio") && html.contains("richiede portuale-agent"));
    assert!(html.contains("href=\"/shell\""));
}

#[tokio::test]
async fn config_pages_work_without_pending_files_or_news_backend() {
    let t = setup().await;
    std::fs::remove_dir_all(t.dir.join("etc")).unwrap();
    let html = get(&t.base, "/config?s=files").await.body;
    assert!(html.contains("Nessun file da aggiornare"));
    // Unknown section falls back to World.
    let r = get(&t.base, "/config?s=bogus").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("Aggiungi al world"));
}

// Installati: depclean preview and apply.

async fn latest_job_argv(t: &TestApp, id: &str) -> (Value, Vec<String>) {
    let job = wait_terminal(&t.base, id).await;
    let argv = job["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    (job, argv)
}

#[tokio::test]
async fn installed_depclean_preview_is_rendered_with_confirmed_form() {
    let t = setup().await;
    let page = get(&t.base, "/installed").await;
    assert!(page.body.contains("Anteprima depclean"), "{}", page.body);
    assert!(
        !page.body.contains("Esegui depclean"),
        "no apply button before the preview"
    );
    for path in ["/installed?depclean=1", "/fragments/depclean-preview"] {
        let r = get(&t.base, path).await;
        assert_eq!(r.status, 200, "{path}");
        assert!(r.body.contains("2 pacchetti da rimuovere"), "{}", r.body);
        assert!(r.body.contains("sys-apps/old-1.0 (slot 0)"), "{}", r.body);
        assert!(r.body.contains("dev-libs/orphan-2.3-r1"), "{}", r.body);
        assert!(r.body.contains("libfoo.so.1"), "{}", r.body);
        assert!(
            r.body.contains("action=\"/api/v1/operations/depclean\""),
            "{}",
            r.body
        );
        assert!(r.body.contains("name=\"apply\" value=\"true\""));
        assert!(r.body.contains("window.confirm"), "confirmation step");
    }
    let log = argv_log(&t);
    assert!(
        log.contains("emerge --depclean --pretend --json"),
        "pretend argv: {log}"
    );
}

#[tokio::test]
async fn installed_depclean_preview_rejects_bad_atoms_without_running() {
    let t = setup().await;
    let r = get(&t.base, "/fragments/depclean-preview?atoms=a%3Bb+--force").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("class=\"error\""), "{}", r.body);
    assert!(!r.body.contains("Esegui depclean"));
    assert!(!argv_log(&t).contains("--depclean"), "nothing was run");
}

#[tokio::test]
async fn depclean_post_starts_a_job_with_the_exact_argv() {
    let t = setup().await;
    let r = post_form(
        &t.base,
        "/api/v1/operations/depclean",
        "apply=true&atoms=sys-apps%2Fold+dev-libs%2Forphan",
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    let id = r.json()["job_id"].as_str().unwrap().to_owned();
    let (job, argv) = latest_job_argv(&t, &id).await;
    assert_eq!(job["kind"], "depclean");
    assert_eq!(
        argv[1..],
        ["emerge", "--depclean", "sys-apps/old", "dev-libs/orphan"]
    );
    let r = post_json(&t.base, "/api/v1/operations/depclean", r#"{"apply":true}"#).await;
    let id = r.json()["job_id"].as_str().unwrap().to_owned();
    let (_, argv) = latest_job_argv(&t, &id).await;
    assert_eq!(argv[1..], ["emerge", "--depclean"]);
}

#[tokio::test]
async fn depclean_invalid_atoms_start_no_job() {
    let t = setup().await;
    let jobs = |t: &TestApp| {
        let base = t.base.clone();
        async move {
            get(&base, "/api/v1/jobs")
                .await
                .json()
                .as_array()
                .unwrap()
                .len()
        }
    };
    let before = jobs(&t).await;
    for bad in ["--force", "a%3Bb", "foo", "sys-apps%2Fold+%24%28id%29"] {
        let r = post_form(
            &t.base,
            "/api/v1/operations/depclean",
            &format!("apply=true&atoms={bad}"),
        )
        .await;
        assert_eq!(r.status, 422, "{bad}: {}", r.body);
        assert_eq!(r.json()["error"]["code"], "invalid_atom", "{bad}");
    }
    let r = post_json(
        &t.base,
        "/api/v1/operations/depclean",
        r#"{"apply":true,"atoms":["sys-apps/old","--force"]}"#,
    )
    .await;
    assert_eq!(r.status, 422, "{}", r.body);
    assert_eq!(jobs(&t).await, before, "no job started");
    assert!(!argv_log(&t).contains("--depclean"));
}

#[tokio::test]
async fn depclean_api_pretend_lists_removals_and_takes_atoms() {
    let t = setup().await;
    let r = post_json(
        &t.base,
        "/api/v1/operations/depclean",
        r#"{"apply":false,"atoms":["sys-apps/old"]}"#,
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let j = r.json();
    assert_eq!(j["count"], 2);
    assert_eq!(j["removal"][0]["package"], "old");
    assert_eq!(j["preserved"][0], "libfoo.so.1");
    assert!(
        argv_log(&t).contains("--depclean --pretend --json sys-apps/old"),
        "{}",
        argv_log(&t)
    );
}

#[tokio::test]
async fn config_make_conf_shows_profile_and_effective_values() {
    let t = setup().await;
    let html = get(&t.base, "/config?s=make-conf").await.body;
    assert!(html.contains("profilo non rilevato"), "{html}");
    std::os::unix::fs::symlink(
        "../../var/db/repos/gentoo/profiles/default/linux/amd64/23.0/desktop",
        t.dir.join("make.profile"),
    )
    .unwrap();
    std::fs::write(
        t.dir.join("make.conf"),
        "CFLAGS=\"-O2 -pipe\"\nUSE=\"alsa\"\n",
    )
    .unwrap();
    let html = get(&t.base, "/config?s=make-conf").await.body;
    assert!(html.contains("default/linux/amd64/23.0/desktop"), "{html}");
    assert!(
        html.contains("var/db/repos/gentoo/profiles/default"),
        "{html}"
    );
    assert!(html.contains("Valori effettivi"), "{html}");
    assert!(html.contains("MAKEOPTS") && html.contains("-j4"), "{html}");
    assert!(html.contains("http://mirror.invalid"), "{html}");
    // CFLAGS equal to make.conf, USE combined, MAKEOPTS from profile/env.
    assert!(
        html.contains("<td class=\"muted\">make.conf</td>"),
        "{html}"
    );
    assert!(
        html.contains("make.conf, combinato con profilo/ambiente"),
        "{html}"
    );
    assert!(html.contains("dal profilo/ambiente"), "{html}");
    // Incremental variable: token level, the make.conf one stands out.
    assert!(
        html.contains("<span class=\"tok-conf\">alsa</span>"),
        "{html}"
    );
    assert!(html.contains("<span>dbus</span>"), "{html}");
    assert!(html.contains("in evidenza"), "{html}");
    // ONE portageq invocation for all variables (cached afterwards).
    let log = std::fs::read_to_string(t.dir.join("argv.log")).unwrap();
    let calls: Vec<&str> = log
        .lines()
        .filter(|l| l.starts_with("portageq envvar -v"))
        .collect();
    assert_eq!(calls.len(), 1, "{log}");
    assert!(calls[0].contains("ARCH") && calls[0].contains("GENTOO_MIRRORS"));
}

#[tokio::test]
async fn config_make_conf_survives_portageq_failure() {
    let t = setup().await;
    std::fs::write(t.dir.join("portageq.fail"), "").unwrap();
    std::os::unix::fs::symlink("/r/profiles/vivo/desktop", t.dir.join("make.profile")).unwrap();
    std::fs::write(t.dir.join("make.conf"), "CFLAGS=\"-O2\"\n").unwrap();
    let r = get(&t.base, "/config?s=make-conf").await;
    assert_eq!(r.status, 200);
    assert!(
        r.body.contains("valori effettivi non disponibili"),
        "{}",
        r.body
    );
    assert!(
        r.body.contains("vivo/desktop") && r.body.contains("CFLAGS"),
        "{}",
        r.body
    );
}

#[tokio::test]
async fn config_make_conf_follows_source_and_lists_profiles() {
    let t = setup().await;
    let repo = t.dir.join("repo/profiles");
    // Keep the host's own repository out of the list.
    // SAFETY: only this binary's tests read the variable, none writes it.
    unsafe { std::env::set_var("PONTE_PROFILE_REPOS", t.dir.join("none")) };
    std::fs::create_dir_all(repo.join("default/linux/amd64/23.0")).unwrap();
    std::fs::write(
        repo.join("profiles.desc"),
        "amd64 default/linux/amd64/23.0 stable\namd64 default/linux/amd64/23.0/desktop exp\narm64 default/linux/arm64/23.0 stable\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        repo.join("default/linux/amd64/23.0"),
        t.dir.join("make.profile"),
    )
    .unwrap();
    std::fs::write(t.dir.join("extra.conf"), "USE=\"alsa\"\n").unwrap();
    std::fs::write(
        t.dir.join("make.conf"),
        "source extra.conf\nCFLAGS=\"-O2 -pipe\"\n",
    )
    .unwrap();
    let html = get(&t.base, "/config?s=make-conf").await.body;
    // Sourced variable with its origin file (table and effective origin).
    let extra = t.dir.join("extra.conf").to_string_lossy().into_owned();
    assert!(
        html.contains(&format!("<td class=\"mono muted\">{extra}</td>")),
        "{html}"
    );
    assert!(
        html.contains(&format!("combinato con profilo/ambiente ({extra})")),
        "{html}"
    );
    assert!(html.contains("Profili disponibili"), "{html}");
    assert!(html.contains("default/linux/amd64/23.0/desktop"), "{html}");
    assert!(html.contains("<strong>(attivo)</strong>"), "{html}");
    assert!(html.contains("exp"), "{html}");
    // Default: only the host arch; `all=1` lists the others too.
    assert!(!html.contains("default/linux/arm64/23.0"), "{html}");
    assert!(html.contains("mostra tutti (3)"), "{html}");
    let all = get(&t.base, "/config?s=make-conf&all=1").await.body;
    assert!(all.contains("default/linux/arm64/23.0"), "{all}");
    assert!(all.contains("solo arch amd64"), "{all}");
}

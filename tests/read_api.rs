//! Integration tests for the read API (`GET /api/v1/...`).
//!
//! The real axum app is booted on an ephemeral port and spoken to over
//! plain HTTP/1.1 (no test-only HTTP client dependency, same as
//! `tests/health.rs`). The privileged CLIs are replaced by stub shell
//! scripts: a fake `sestante` answering `eix --json` with canned JSON
//! lines and a fake `portuale` answering `emerge -puDN @world --json`
//! with `tests/pretend_fixture.json`. `PONTE_EIX_CACHE` points at a
//! scratch file except in the 409 test, where it points at `/nonexistent`.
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
    "PONTE_NEWS_DIR",
    "PONTE_MAKE_PROFILE",
    "PATH",
];

struct TestApp {
    base: String,
    dir: PathBuf,
    cache: ponte_daemon::cache::ReadCache,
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

fn write_stub(dir: &std::path::Path, name: &str, body: &str) {
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write stub");
    let mut perms = std::fs::metadata(&path)
        .expect("stub metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).expect("chmod stub");
}

/// Boot the app with stub CLIs. `world` is the content of the fake world
/// file; `with_cache` controls whether `PONTE_EIX_CACHE` exists.
async fn setup(world: &str, with_cache: bool) -> TestApp {
    // Recover from poisoning: a failed sibling test panics while holding
    // the lock, but `setup` re-establishes every key below, so the state
    // is deterministic either way.
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-read-api-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");

    // Fake `sestante eix --json`: 250 search lines (first 5 installed),
    // `--installed` gives 2 lines, `--exact` gives the bash detail line.
    let search_gen = r#"for i in $(seq 1 250); do
  if [ "$i" -le 5 ]; then inst='[{"version":"1.0","slot":"0"}]'; else inst='[]'; fi
  printf '{"category":"app-editors","name":"vim-%d","description":"vi clone","homepage":"https://vim.org","licenses":"vim","versions":[{"version":"9.1","slot":"0","keywords":"amd64","eapi":"8","repo":"gentoo","masked":false}],"installed":%s}\n' "$i" "$inst"
done"#;
    // Fake `sestante qdepends` / `qlist` (the dependency graph, P49).
    let qdepends_file = dir.join("qdepends.json").display().to_string();
    let qlist_file = dir.join("qlist.txt").display().to_string();
    std::fs::write(
        &qdepends_file,
        concat!(
            r#"{"cpv":"app-misc/a-1","deps":{"RDEPEND":["lib/b:2",">=lib/c-1","!lib/old"],"PDEPEND":[]}}"#, "\n",
            r#"{"cpv":"lib/b-2","deps":{"RDEPEND":["lib/c"],"PDEPEND":[]}}"#, "\n",
            r#"{"cpv":"lib/c-1-r1","deps":{"RDEPEND":[],"PDEPEND":[]}}"#, "\n",
            r#"{"cpv":"z/z-9","deps":{"RDEPEND":[],"PDEPEND":[]}}"#, "\n",
        ),
    )
    .expect("qdepends fixture");
    std::fs::write(
        &qlist_file,
        "app-misc/a-1:0::gentoo\nlib/b-2:2::gentoo\nlib/c-1-r1:0::gentoo\nz/z-9:0::gentoo\n",
    )
    .expect("qlist fixture");
    let sestante = format!(
        "#!/bin/bash\necho \"$*\" >> \"{}\"\nif [[ \"$*\" == qdepends* ]]; then\ncat \"{qdepends_file}\"\nelif [[ \"$*\" == qlist* ]]; then\ncat \"{qlist_file}\"\nelif [[ \"$*\" == equery\\ uses* ]]; then\necho '+ssl'\necho '-doc'\nelif [[ \"$*\" == *--exact* ]]; then\necho '{{\"category\":\"app-shells\",\"name\":\"bash\",\"description\":\"Bourne-Again SHell\",\"homepage\":\"https://gnu.org\",\"licenses\":\"GPL-3\",\"versions\":[{{\"version\":\"5.2\",\"slot\":\"0\",\"keywords\":\"amd64\",\"eapi\":\"8\",\"repo\":\"gentoo\",\"masked\":false}}],\"installed\":[{{\"version\":\"5.2\",\"slot\":\"0\"}}]}}'\nelif [[ \"$*\" == *--installed* ]]; then\necho '{{\"category\":\"app-shells\",\"name\":\"bash\",\"description\":\"Bourne-Again SHell\",\"homepage\":\"https://gnu.org\",\"licenses\":\"GPL-3\",\"versions\":[{{\"version\":\"5.2\",\"slot\":\"0\",\"keywords\":\"amd64\",\"eapi\":\"8\",\"repo\":\"gentoo\",\"masked\":false}}],\"installed\":[{{\"version\":\"5.2\",\"slot\":\"0\"}}]}}'\necho '{{\"category\":\"sys-apps\",\"name\":\"portage\",\"description\":\"package manager\",\"homepage\":\"https://gentoo.org\",\"licenses\":\"GPL-2\",\"versions\":[{{\"version\":\"3.0.66\",\"slot\":\"0\",\"keywords\":\"amd64\",\"eapi\":\"8\",\"repo\":\"gentoo\",\"masked\":false}}],\"installed\":[{{\"version\":\"3.0.65\",\"slot\":\"0\"}}]}}'\nelse\n{search_gen}\nfi\n",
        dir.join("sestante-calls").display()
    );
    write_stub(&dir, "sestante", &sestante);
    // Fake `portuale`: pretend emerge serves the shared pretend fixture.
    std::fs::write(
        dir.join("pretend.json"),
        include_str!("pretend_fixture.json"),
    )
    .expect("pretend fixture");
    let portuale = format!(
        "#!/bin/bash\necho \"$*\" >> \"{}\"\nif [[ \"$1\" == portageq ]]; then echo amd64; exit 0\nelif [[ \"$*\" == *--json* ]]; then cat \"{}\"\nelse echo \"fake-portuale: unexpected argv: $*\" >&2; exit 1\nfi\n",
        dir.join("portuale-calls").display(),
        dir.join("pretend.json").display()
    );
    write_stub(&dir, "portuale", &portuale);

    // Fake `eselect news list new`: one unread item, every run logged.
    write_stub(
        &dir,
        "eselect",
        &format!(
            "#!/bin/bash\necho \"$*\" >> \"{}\"\necho 'News items:'\necho '  [1]  2026-11-28  Primo titolo'\n",
            dir.join("eselect-calls").display()
        ),
    );

    let cache = dir.join("portage.eix");
    if with_cache {
        std::fs::write(&cache, "fake-eix-cache").expect("cache file");
    }
    std::fs::write(dir.join("world"), world).expect("world file");

    // SAFETY: env is locked for the whole test body via the returned guard.
    unsafe {
        for k in KEYS.iter().filter(|k| **k != "PATH") {
            std::env::remove_var(k);
        }
        std::env::set_var(
            "PATH",
            format!(
                "{}:{}",
                dir.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        );
        std::env::set_var("PONTE_PORTUALE_BIN", dir.join("portuale").to_str().unwrap());
        std::env::set_var("PONTE_SESTANTE_BIN", dir.join("sestante").to_str().unwrap());
        std::env::set_var(
            "PONTE_EIX_CACHE",
            if with_cache {
                cache.to_str().unwrap().to_owned()
            } else {
                "/nonexistent-ponte-eix-cache".to_owned()
            },
        );
        std::env::set_var("PONTE_WORLD_FILE", dir.join("world").to_str().unwrap());
        // No profile chain: the host's own must not leak into the tests.
        std::env::set_var(
            "PONTE_MAKE_PROFILE",
            dir.join("no-such-profile").to_str().unwrap(),
        );
    }
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let state = AppState::new(config, jobs);
    let cache = state.cache.clone();
    tokio::spawn(async move {
        axum::serve(listener, app(state))
            .await
            .expect("serve test app");
    });
    TestApp {
        base: format!("http://{addr}"),
        dir,
        cache,
        _lock: lock,
        saved,
    }
}

/// Minimal HTTP/1.1 GET; returns `(status, json_body or Null)`.
async fn get(base: &str, path: &str) -> (u16, Value) {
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
    let text = String::from_utf8_lossy(&raw);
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
    let json: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    (status, json)
}

/// Like [`get`] for HTML pages: `(status, body)`.
async fn get_text(base: &str, path: &str) -> (u16, String) {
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
    tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut raw))
        .await
        .expect("read timeout")
        .expect("read body");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("response has head/body");
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .expect("status");
    (status, body.to_owned())
}

const WORLD: &str = "app-shells/bash\nsys-apps/portage\n# a comment\n\n";

#[tokio::test]
async fn search_clamps_huge_limit() {
    let t = setup(WORLD, true).await;
    let res = get(&t.base, "/api/v1/packages/search?q=vim&limit=1000000").await;
    assert_eq!(res.0, 200);
    assert!(res.1["items"].as_array().unwrap().len() <= 200);
}

#[tokio::test]
async fn missing_eix_cache_is_409() {
    let t = setup(WORLD, false).await;
    let (status, body) = get(&t.base, "/api/v1/packages/search?q=x").await;
    assert_eq!(status, 409);
    assert_eq!(body["error"]["code"], "eix_cache_missing");
}

#[tokio::test]
async fn search_returns_items_with_limit_default() {
    let t = setup(WORLD, true).await;
    let (status, body) = get(&t.base, "/api/v1/packages/search?q=vim").await;
    assert_eq!(status, 200);
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 50);
    assert_eq!(items[0]["category"], "app-editors");
    assert!(items[0]["package"].as_str().unwrap().starts_with("vim-"));
}

#[tokio::test]
async fn search_installed_only_filters() {
    let t = setup(WORLD, true).await;
    let (status, body) = get(
        &t.base,
        "/api/v1/packages/search?q=vim&installed_only=true&limit=200",
    )
    .await;
    assert_eq!(status, 200);
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 5);
    assert!(
        items
            .iter()
            .all(|i| !i["installed"].as_array().unwrap().is_empty())
    );
}

#[tokio::test]
async fn search_rejects_empty_query() {
    let t = setup(WORLD, true).await;
    let (status, body) = get(&t.base, "/api/v1/packages/search").await;
    assert_eq!(status, 422);
    assert_eq!(body["error"]["code"], "missing_query");
}

#[tokio::test]
async fn detail_returns_package() {
    let t = setup(WORLD, true).await;
    let (status, body) = get(&t.base, "/api/v1/packages/app-shells/bash").await;
    assert_eq!(status, 200);
    assert_eq!(body["cp"], "app-shells/bash");
    assert_eq!(body["installed_version"], "5.2");
}

#[tokio::test]
async fn detail_rejects_bad_atom() {
    let t = setup(WORLD, true).await;
    let (status, body) = get(&t.base, "/api/v1/packages/BAD/pkg").await;
    assert_eq!(status, 422);
    assert_eq!(body["error"]["code"], "invalid_atom");
}

#[tokio::test]
async fn installed_returns_list() {
    let t = setup(WORLD, true).await;
    let (status, body) = get(&t.base, "/api/v1/installed").await;
    assert_eq!(status, 200);
    let items = body.as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["cp"], "app-shells/bash");
}

#[tokio::test]
async fn updates_returns_pretend_entries() {
    let t = setup(WORLD, true).await;
    let (status, body) = get(&t.base, "/api/v1/updates").await;
    assert_eq!(status, 200);
    assert_eq!(body["count"], 3);
    let entries = body["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert!(entries.iter().any(|e| e["outcome"] == "upgrade"
        && e["category"] == "sys-apps"
        && e["package"] == "portage"));
}

#[tokio::test]
async fn world_returns_atoms() {
    let t = setup(WORLD, true).await;
    let (status, body) = get(&t.base, "/api/v1/world").await;
    assert_eq!(status, 200);
    assert_eq!(
        body["atoms"],
        serde_json::json!(["app-shells/bash", "sys-apps/portage"])
    );
}

#[tokio::test]
async fn openapi_is_served() {
    let t = setup(WORLD, true).await;
    let (status, body) = get(&t.base, "/api/v1/openapi.json").await;
    assert_eq!(status, 200);
    assert!(body["paths"]["/api/v1/packages/search"].is_object());
    assert!(body["paths"]["/api/v1/updates"].is_object());
}

/// The stub document must list every mounted route (top-level `/health`,
/// all `/api/v1/*`, all pages/fragments/`/static/*`).
#[tokio::test]
async fn openapi_lists_every_mounted_route() {
    let t = setup(WORLD, true).await;
    let (status, body) = get(&t.base, "/api/v1/openapi.json").await;
    assert_eq!(status, 200);
    let paths = body["paths"].as_object().expect("paths object");
    for route in [
        "/health",
        "/api/v1/packages/search",
        "/api/v1/packages/{cat}/{pkg}",
        "/api/v1/installed",
        "/api/v1/updates",
        "/api/v1/world",
        "/api/v1/news",
        "/api/v1/openapi.json",
        "/api/v1/operations/install",
        "/api/v1/operations/remove",
        "/api/v1/operations/update",
        "/api/v1/operations/depclean",
        "/api/v1/operations/sync",
        "/api/v1/config/world",
        "/api/v1/config/use",
        "/api/v1/config/keywords",
        "/api/v1/config/mask",
        "/api/v1/jobs",
        "/api/v1/jobs/{id}",
        "/api/v1/jobs/{id}/cancel",
        "/api/v1/jobs/{id}/log",
        "/api/v1/events",
        "/",
        "/discover",
        "/installed",
        "/updates",
        "/queue",
        "/config",
        "/fragments/search-rows",
        "/fragments/package-detail",
        "/fragments/jobs",
        "/fragments/installed-rows",
        "/static/style.css",
        "/static/htmx.min.js",
        "/static/htmx-ext-sse.js",
        "/tools",
        "/tools/{slug}",
        "/tools/{slug}/job",
        "/api/v1/tools/{slug}",
        "/logs",
        "/logs/elog",
        "/logs/build",
        "/api/v1/logs/elog",
        "/api/v1/logs/build",
        "/shell",
        "/fragments/queue-dock",
        "/fragments/sidebar-status",
        "/static/ponte.js",
        "/static/xterm.js",
        "/updates/sync",
        "/queue/{id}/cancel",
        "/queue/{id}/retry",
        "/queue/{id}/log",
        "/fragments/queue-list",
        "/fragments/queue-job",
        "/config/world",
        "/config/use",
    ] {
        assert!(paths.contains_key(route), "openapi missing {route}");
    }
}

/// P29: detail, search and installed go through the read cache: a repeat
/// of the same read does not spawn the backend again (shared with the
/// pages), and a change of the system (invalidation) recomputes it.
#[tokio::test]
async fn eix_reads_of_the_api_are_cached_until_invalidated() {
    let t = setup(WORLD, true).await;
    let calls = |t: &TestApp| {
        std::fs::read_to_string(t.dir.join("sestante-calls"))
            .map(|l| l.lines().filter(|c| c.starts_with("eix ")).count())
            .unwrap_or(0)
    };
    let paths = [
        "/api/v1/packages/app-shells/bash",
        "/api/v1/packages/search?q=vim",
        "/api/v1/installed",
    ];
    let mut first = Vec::new();
    for p in paths {
        let (status, body) = get(&t.base, p).await;
        assert_eq!(status, 200, "{p}");
        first.push(body);
    }
    let n = calls(&t);
    assert_eq!(n, 3, "one spawn per distinct read");
    for (p, before) in paths.iter().zip(&first) {
        let (status, body) = get(&t.base, p).await;
        assert_eq!((status, &body), (200, before), "{p}");
    }
    // The detail page shares the `eix --exact` slot with the API.
    get(&t.base, "/packages/app-shells/bash").await;
    assert_eq!(calls(&t), n, "repeats served from the cache");
    t.cache.invalidate();
    for p in paths {
        assert_eq!(get(&t.base, p).await.0, 200, "{p}");
    }
    assert_eq!(calls(&t), n + 3, "recomputed after the invalidation");
}

/// Runs of a stub, from its call log: lines starting with `prefix`.
fn count_calls(t: &TestApp, log: &str, prefix: &str) -> usize {
    std::fs::read_to_string(t.dir.join(log))
        .map(|l| l.lines().filter(|c| c.starts_with(prefix)).count())
        .unwrap_or(0)
}

/// P32: `equery uses`, the host keywords (`portageq envvar`) and the news
/// list go through the read cache: repeated page loads and API calls do not
/// respawn them, and an invalidation (a job, or the watcher seeing make.conf,
/// the profile, the VDB, the news state) recomputes them.
#[tokio::test]
async fn uses_host_keywords_and_news_are_cached_until_invalidated() {
    let t = setup(WORLD, true).await;
    let counts = |t: &TestApp| {
        (
            count_calls(t, "sestante-calls", "equery uses"),
            count_calls(t, "portuale-calls", "portageq envvar"),
            count_calls(t, "eselect-calls", "news list new"),
        )
    };
    for _ in 0..3 {
        assert_eq!(get_text(&t.base, "/packages/app-shells/bash").await.0, 200);
        assert_eq!(get(&t.base, "/api/v1/news").await.0, 200);
    }
    // ARCH + ACCEPT_KEYWORDS once each.
    assert_eq!(counts(&t), (1, 2, 1), "one spawn per distinct read");
    let (status, body) = get(&t.base, "/api/v1/news").await;
    assert_eq!((status, body["count"].as_u64()), (200, Some(1)));
    assert_eq!(counts(&t), (1, 2, 1));
    t.cache.invalidate();
    assert_eq!(get_text(&t.base, "/packages/app-shells/bash").await.0, 200);
    assert_eq!(get(&t.base, "/api/v1/news").await.0, 200);
    assert_eq!(counts(&t), (2, 4, 2), "recomputed after the invalidation");
}

/// P32: the news state directory is watched (it is not in `/etc/portage`
/// nor in the VDB), so the cached unread list cannot outlive an external
/// `eselect news read` by more than a poll.
#[tokio::test]
async fn news_state_dir_is_watched() {
    let t = setup(WORLD, true).await;
    let news = t.dir.join("news-state");
    // SAFETY: env is locked for the whole test body via the guard.
    unsafe { std::env::set_var("PONTE_NEWS_DIR", &news) };
    let roots = ponte_daemon::cache::watch_roots(&Config::from_env());
    assert!(
        roots.iter().any(|(p, d)| p == &news && *d >= 1),
        "{roots:?}"
    );
}

#[tokio::test]
async fn depgraph_resolves_edges_and_clusters() {
    let app = setup("app-misc/a\n", true).await;
    let (status, body) = get(&app.base, "/api/v1/depgraph").await;
    assert_eq!(status, 200, "{body}");
    let cpvs: Vec<&str> = body["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["cpv"].as_str().unwrap())
        .collect();
    assert_eq!(cpvs, ["app-misc/a-1", "lib/b-2", "lib/c-1-r1", "z/z-9"]);
    // a -> b (slot 2), a -> c, b -> c; the blocker is not an edge.
    assert_eq!(body["edges"], serde_json::json!([[0, 1], [0, 2], [1, 2]]));
    let by_cp = |cp: &str| {
        body["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["cp"] == cp)
            .unwrap()
            .clone()
    };
    assert_eq!(by_cp("app-misc/a")["cluster"], "world");
    assert_eq!(by_cp("app-misc/a")["direct"], serde_json::json!(["world"]));
    assert_eq!(by_cp("lib/c")["cluster"], "world");
    assert_eq!(by_cp("lib/c")["needed_by"], 2);
    assert_eq!(by_cp("z/z")["cluster"], "none");
    assert_eq!(body["clusters"]["none"], 1);
    assert_eq!(body["clusters"]["world"], 3);
}

#[tokio::test]
async fn graph_page_loads_the_graph_script_and_links_back() {
    let app = setup("", true).await;
    let (status, html) = get_text(&app.base, "/graph").await;
    assert_eq!(status, 200);
    assert!(html.contains("<ponte-depgraph"), "{html}");
    assert!(html.contains("/static/cytoscape.min.js"));
    assert!(html.contains("id=\"dg-q\""), "the search field");
    let (status, js) = get_text(&app.base, "/static/depgraph.js").await;
    assert_eq!(status, 200);
    assert!(js.contains("export function whyPath"));
    let (status, installed) = get_text(&app.base, "/installed").await;
    assert_eq!(status, 200);
    assert!(installed.contains("href=\"/graph\""), "link to the graph");
}

#[tokio::test]
async fn graph_table_lists_filters_and_follows_dependencies() {
    let app = setup("app-misc/a\n", true).await;
    let rows = |html: &str| html.matches("<th scope=\"row\"").count();
    let (status, html) = get_text(&app.base, "/graph/table").await;
    assert_eq!(status, 200);
    assert_eq!(rows(&html), 4, "{html}");
    let (_, html) = get_text(&app.base, "/graph/table?set=none").await;
    assert_eq!(rows(&html), 1);
    assert!(html.contains("/packages/z/z"));
    let (_, html) = get_text(&app.base, "/graph/table?q=LIB").await;
    assert_eq!(rows(&html), 2);
    let (_, html) = get_text(&app.base, "/graph/table?of=app-misc%2Fa-1&rel=needs").await;
    assert_eq!(rows(&html), 2, "a needs b and c");
    let (_, html) = get_text(&app.base, "/graph/table?of=lib%2Fb-2&rel=needed").await;
    assert_eq!(rows(&html), 1);
    assert!(html.contains("/packages/app-misc/a"));
    let (_, html) = get_text(&app.base, "/graph/table?of=no%2Fsuch-1").await;
    assert_eq!(rows(&html), 0, "an unknown package selects nothing");
}

#[tokio::test]
async fn graph_revision_changes_with_the_sets() {
    let app = setup("app-misc/a\n", true).await;
    let (_, graph) = get(&app.base, "/api/v1/depgraph").await;
    let (status, first) = get(&app.base, "/api/v1/depgraph/revision").await;
    assert_eq!(status, 200);
    assert_eq!(first["revision"], graph["revision"]);
    std::fs::write(app.dir.join("world"), "z/z\n").expect("world file");
    let (_, second) = get(&app.base, "/api/v1/depgraph/revision").await;
    assert_ne!(first["revision"], second["revision"]);
}

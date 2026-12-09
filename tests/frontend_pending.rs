//! Pages that read through the cache show "calcolo in corso" with the
//! elapsed time and the last stderr line instead of blocking (backlog
//! P23): Installati, Scopri (rows and detail preview) and the depclean
//! preview. The backends are stubs that write to stderr and sleep.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use ponte_daemon::{AppState, app, config::Config, jobs::JobManager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn write_exec(path: &PathBuf, body: &str) {
    std::fs::write(path, body).expect("write stub");
    let mut perms = std::fs::metadata(path).expect("meta").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).expect("chmod");
}

/// Boot the app with a slow `portuale` and a slow `sestante`. `slow_secs`
/// is how long they take; the eix cache file exists.
async fn setup(slow_secs: u32) -> (String, PathBuf) {
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ponte-pending-{}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let stub =
        format!("#!/bin/bash\necho '[gentoo] Local <copy>' >&2\nsleep {slow_secs}\necho '{{}}'\n");
    let portuale = dir.join("portuale");
    let sestante = dir.join("sestante");
    write_exec(&portuale, &stub);
    write_exec(&sestante, &stub);
    let eix = dir.join("portage.eix");
    std::fs::write(&eix, "x").unwrap();
    // SAFETY: only this test binary's tests call it, all with the same value.
    unsafe { std::env::set_var("PONTE_EIX_CACHE", &eix) };
    let config = Config {
        listen: "127.0.0.1:0".to_owned(),
        portuale_bin: portuale.to_string_lossy().into_owned(),
        sestante_bin: sestante.to_string_lossy().into_owned(),
        max_jobs: 1,
        job_dir: dir.join("jobs").to_string_lossy().into_owned(),
        world_file: dir.join("world"),
        use_file: dir.join("package.use"),
        keywords_file: dir.join("package.keywords"),
        mask_file: dir.join("package.mask"),
        unmask_file: dir.join("package.unmask"),
        package_env_file: dir.join("package.env"),
        env_dir: dir.join("env"),
        make_conf: dir.join("make.conf"),
        make_profile: dir.join("make.profile"),
        log_dir: dir.join("log"),
        clients_file: dir.join("clients.json"),
        pkgdir: None,
    };
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = AppState::new(config, jobs);
    tokio::spawn(async move {
        axum::serve(listener, app(state)).await.unwrap();
    });
    (format!("127.0.0.1:{}", addr.port()), dir)
}

async fn get(host: &str, path: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut raw))
        .await
        .expect("read timeout")
        .unwrap();
    String::from_utf8_lossy(&raw).into_owned()
}

/// Assert the answer is the pending block polling `url`, within a second or
/// so of the 1.5 s wait, not after the whole 4 s computation.
fn assert_pending(body: &str, url: &str) {
    assert!(body.contains("Calcolo in corso"), "{body}");
    assert!(body.contains("In corso da"), "{body}");
    assert!(body.contains("[gentoo] Local &#60;copy&#62;"), "{body}");
    assert!(
        body.contains(&format!("hx-get=\"{url}\"")),
        "expected {url} in {body}"
    );
    assert!(body.contains("hx-trigger=\"load delay:1s\""), "{body}");
}

#[tokio::test]
async fn installed_rows_show_progress_instead_of_blocking() {
    let (host, _dir) = setup(4).await;
    let t = std::time::Instant::now();
    let body = get(&host, "/fragments/installed-rows").await;
    assert!(t.elapsed() < Duration::from_secs(3), "did not block");
    assert_pending(&body, "/fragments/installed-rows");
    assert!(body.contains("<tr class=\"ops-progress\""), "{body}");
    assert!(body.contains("colspan=\"8\""), "{body}");
}

#[tokio::test]
async fn search_rows_show_progress_and_keep_the_query() {
    let (host, _dir) = setup(4).await;
    let body = get(&host, "/fragments/search-rows?q=a%20b&installed_only=true").await;
    assert_pending(
        &body,
        "/fragments/search-rows?q=a%20b&#38;installed_only=true&#38;limit=50",
    );
}

#[tokio::test]
async fn depclean_preview_shows_progress() {
    let (host, _dir) = setup(4).await;
    let body = get(&host, "/fragments/depclean-preview?atoms=sys-apps%2Fold").await;
    assert_pending(&body, "/fragments/depclean-preview?atoms=sys-apps%2Fold");
    assert!(body.starts_with("HTTP/1.1 200"), "{body}");
}

#[tokio::test]
async fn package_detail_preview_shows_progress_while_the_rest_renders() {
    let (host, dir) = setup(4).await;
    // A fast sestante answering the exact search; the slow portuale
    // (the `emerge --pretend` preview) is the one that is pending.
    let eix = r#"{"category":"app-shells","name":"bash","description":"Bourne-Again SHell","versions":[{"version":"5.1","slot":"0","keywords":"amd64","repo":"gentoo","masked":false}],"installed":[{"version":"5.1","slot":"0"}]}"#;
    write_exec(
        &dir.join("sestante"),
        &format!("#!/bin/bash\ncase \"$1\" in eix) echo '{eix}';; *) echo amd64;; esac\n"),
    );
    write_exec(
        &dir.join("portuale"),
        "#!/bin/bash\n[ \"$1\" = portageq ] && { echo amd64; exit 0; }\necho '[gentoo] Local <copy>' >&2\nsleep 4\necho '{}'\n",
    );
    let t = std::time::Instant::now();
    let body = get(&host, "/fragments/package-detail?cp=app-shells%2Fbash").await;
    assert!(t.elapsed() < Duration::from_secs(3), "did not block");
    assert!(body.contains("Bourne-Again SHell"), "{body}");
    assert!(body.contains("Calcolo in corso"), "{body}");
    // Only the preview block polls, not the whole panel.
    assert!(
        body.contains("hx-get=\"/fragments/package-preview/app-shells/bash?v=box\""),
        "{body}"
    );
    assert!(!body.contains("package-detail"), "{body}");
    assert!(body.contains("hx-target=\"this\""), "{body}");
}

#[tokio::test]
async fn pending_resolves_once_the_computation_finishes() {
    let (host, _dir) = setup(2).await;
    let first = get(&host, "/fragments/installed-rows").await;
    assert!(first.contains("Calcolo in corso"), "{first}");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let later = get(&host, "/fragments/installed-rows").await;
    assert!(!later.contains("Calcolo in corso"), "{later}");
}

/// A fast `sestante` answering the exact search (each call appends a line
/// to `eix-calls`) and a slow `portuale` for the `emerge --pretend` preview.
fn package_stubs(dir: &std::path::Path, preview_secs: u32) {
    let eix = r#"{"category":"app-shells","name":"bash","description":"Bourne-Again SHell","versions":[{"version":"5.1","slot":"0","keywords":"amd64","repo":"gentoo","masked":false}],"installed":[{"version":"5.1","slot":"0"}]}"#;
    let calls = dir.join("eix-calls");
    write_exec(
        &dir.join("sestante"),
        &format!(
            "#!/bin/bash\ncase \"$1\" in eix) echo x >> {}; echo '{eix}';; *) echo amd64;; esac\n",
            calls.display()
        ),
    );
    write_exec(
        &dir.join("portuale"),
        &format!(
            "#!/bin/bash\n[ \"$1\" = portageq ] && {{ echo amd64; exit 0; }}\necho '[gentoo] Local <copy>' >&2\nsleep {preview_secs}\necho '{{}}'\n"
        ),
    );
}

#[tokio::test]
async fn package_page_renders_at_once_and_only_the_preview_polls() {
    let (host, dir) = setup(4).await;
    package_stubs(&dir, 3);
    let t = std::time::Instant::now();
    let body = get(&host, "/packages/app-shells/bash?use=net").await;
    assert!(t.elapsed() < Duration::from_secs(2), "did not block");
    assert!(body.contains("Bourne-Again SHell"), "{body}");
    assert!(body.contains("Calcolo in corso"), "{body}");
    assert!(
        body.contains("hx-get=\"/fragments/package-preview/app-shells/bash\""),
        "{body}"
    );
    assert!(body.contains("hx-target=\"this\""), "{body}");
    // No-JS fallback: bounded meta refresh that keeps the query.
    assert!(
        body.contains("<noscript><meta http-equiv=\"refresh\" content=\"2;url=/packages/app-shells/bash?use=net&#38;r=1\""),
        "{body}"
    );
    // The fragment alone, still pending.
    let frag = get(&host, "/fragments/package-preview/app-shells/bash").await;
    assert_pending(&frag, "/fragments/package-preview/app-shells/bash");
    assert!(!frag.contains("http-equiv"), "{frag}");
    // After the cap the page stops reloading, the link stays.
    let capped = get(&host, "/packages/app-shells/bash?r=15").await;
    assert!(capped.contains("Calcolo in corso"), "{capped}");
    assert!(!capped.contains("http-equiv=\"refresh\""), "{capped}");
    assert!(capped.contains("Ricarica"), "{capped}");
    // Once computed, the whole page carries the preview: no polling.
    tokio::time::sleep(Duration::from_millis(3500)).await;
    let done = get(&host, "/packages/app-shells/bash").await;
    assert!(!done.contains("Calcolo in corso"), "{done}");
    assert!(!done.contains("package-preview"), "{done}");
    assert!(!done.contains("http-equiv=\"refresh\""), "{done}");
    let frag = get(&host, "/fragments/package-preview/app-shells/bash").await;
    assert!(!frag.contains("Calcolo in corso"), "{frag}");
}

#[tokio::test]
async fn package_preview_fragment_rejects_a_bad_atom() {
    let (host, _dir) = setup(4).await;
    let body = get(&host, "/fragments/package-preview/BAD/%3Bx").await;
    assert!(body.starts_with("HTTP/1.1 200"), "{body}");
    assert!(!body.contains("Calcolo in corso"), "{body}");
}

#[tokio::test]
async fn detail_reads_the_exact_search_through_the_cache() {
    let (host, dir) = setup(4).await;
    package_stubs(&dir, 0);
    let cp = "/fragments/package-detail?cp=app-shells%2Fbash";
    get(&host, cp).await;
    get(&host, cp).await;
    get(&host, "/packages/app-shells/bash").await;
    let calls = std::fs::read_to_string(dir.join("eix-calls")).unwrap();
    assert_eq!(calls.lines().count(), 1, "eix ran again: {calls}");
}

#[tokio::test]
async fn detail_panel_shows_progress_while_the_exact_search_computes() {
    let (host, _dir) = setup(4).await;
    let body = get(&host, "/fragments/package-detail?cp=app-shells%2Fbash").await;
    assert_pending(&body, "/fragments/package-detail?cp=app-shells%2Fbash");
    assert!(body.contains("hx-target=\"#detail\""), "{body}");
}

#[tokio::test]
async fn whole_pages_get_a_bounded_noscript_refresh() {
    let (host, _dir) = setup(4).await;
    let body = get(&host, "/installed").await;
    assert!(body.contains("Calcolo in corso"), "{body}");
    assert!(
        body.contains("<noscript><meta http-equiv=\"refresh\" content=\"2;url=/installed?r=1\""),
        "{body}"
    );
    let body = get(&host, "/discover?q=a%20b&r=3").await;
    assert!(
        body.contains("content=\"2;url=/discover?q=a%20b&#38;r=4\""),
        "{body}"
    );
    // Fragments never carry a meta refresh.
    let frag = get(&host, "/fragments/installed-rows").await;
    assert!(!frag.contains("http-equiv"), "{frag}");
}

#[tokio::test]
async fn updates_and_config_pages_get_a_bounded_noscript_refresh() {
    let (host, _dir) = setup(4).await;
    let body = get(&host, "/updates").await;
    assert!(
        body.contains("<noscript><meta http-equiv=\"refresh\" content=\"2;url=/updates?r=1\""),
        "{body}"
    );
    // The forcing parameter is not carried into the reload.
    let body = get(&host, "/updates?refresh=1&r=2").await;
    assert!(body.contains("content=\"2;url=/updates?r=3\""), "{body}");
    // Bounded: past the limit only the manual link remains.
    let body = get(&host, "/updates?r=15").await;
    assert!(!body.contains("http-equiv"), "{body}");
    let body = get(&host, "/config?s=make-conf").await;
    assert!(body.contains("Calcolo in corso"), "{body}");
    assert!(
        body.contains("content=\"2;url=/config?s=make-conf&#38;r=1\""),
        "{body}"
    );
    let body = get(&host, "/config?s=make-conf&r=15").await;
    assert!(!body.contains("http-equiv"), "{body}");
    // Sections without the pending block do not reload.
    let body = get(&host, "/config?s=world").await;
    assert!(!body.contains("http-equiv"), "{body}");
}

#[tokio::test]
async fn config_effective_values_render_at_once_and_the_block_polls() {
    let (host, dir) = setup(4).await;
    write_exec(
        &dir.join("portuale"),
        "#!/bin/bash\necho '[gentoo] Local <copy>' >&2\nsleep 3\nprintf '%s\\n' \"ARCH=amd64\" \"USE='alsa dbus'\"\n",
    );
    std::os::unix::fs::symlink("/r/profiles/vivo/desktop", dir.join("make.profile")).unwrap();
    std::fs::write(dir.join("make.conf"), "USE=\"alsa\"\n").unwrap();
    let t = std::time::Instant::now();
    let page = get(&host, "/config?s=make-conf").await;
    assert!(t.elapsed() < Duration::from_secs(2), "did not block");
    // Profile and file are there, the effective block is the pending one.
    assert!(page.contains("vivo/desktop"), "{page}");
    assert!(page.contains("Variabili di"), "{page}");
    assert_pending(&page, "/fragments/config-effective");
    assert!(page.contains("hx-target=\"this\""), "{page}");
    assert!(
        page.contains("<noscript> <a href=\"\">Ricarica</a>"),
        "{page}"
    );
    assert!(!page.contains("valori effettivi non disponibili"), "{page}");
    // The fragment alone, still pending.
    let frag = get(&host, "/fragments/config-effective").await;
    assert_pending(&frag, "/fragments/config-effective");
    // Once computed the fragment is the table, with token origins.
    tokio::time::sleep(Duration::from_millis(3000)).await;
    let frag = get(&host, "/fragments/config-effective").await;
    assert!(!frag.contains("Calcolo in corso"), "{frag}");
    assert!(
        frag.contains("<span class=\"tok-conf\">alsa</span>"),
        "{frag}"
    );
    assert!(frag.contains("<span>dbus</span>"), "{frag}");
    let page = get(&host, "/config?s=make-conf").await;
    assert!(!page.contains("Calcolo in corso"), "{page}");
    assert!(page.contains("tok-conf"), "{page}");
}

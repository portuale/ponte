//! T31: pagina «Installati» di un client (`/installed?client=…`).
//!
//! La app reale gira su una porta effimera; `portuale` e' uno stub che per
//! `--remote-list-installed` stampa un array JSON con 3 pacchetti, fallisce
//! con una riga nota per gli host `unreachable`/`mergefail`, con una riga
//! ignota per gli host `fail`, e dorme per gli host `slow` (job in corso).
//! Le variabili d'ambiente sono globali: ogni test tiene `ENV_LOCK`.

#![allow(clippy::await_holding_lock)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use ponte_daemon::client_installed::{InstalledPkg, Snapshot};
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
    "PONTE_CLIENTS_FILE",
    "PONTE_STATE_DIR",
    "PONTE_CLIENT_INSTALLED_TTL",
    "PONTE_AGENT_SOCKET",
    "PONTE_AGENT_ADDR",
];

struct TestApp {
    base: String,
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<String>)>,
}

impl Drop for TestApp {
    fn drop(&mut self) {
        // SAFETY: il lock e' tenuto per tutto il corpo del test.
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
    let saved: Vec<(&'static str, Option<String>)> =
        KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "ponte-client-installed-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    let probe = r#"#!/bin/bash
if [[ "$*" == *slow* ]]; then exec sleep 30
elif [[ "$*" == *--remote-list-installed* ]]; then
  if [[ "$*" == *unreachable* ]]; then echo "mrg: client unreachable: connection refused" >&2; exit 1
  elif [[ "$*" == *mergefail* ]]; then echo "mrg: client merge failed: emerge exited 1"; exit 1
  elif [[ "$*" == *fail* ]]; then echo "remote failed"; exit 1
  else echo '[{"cpv":"dev-libs/alpha-1.2","slot":"0/1","repository":"gentoo","build_time":1700000000},{"cpv":"app-shells/bash-5.2","slot":"0","repository":"gentoo","build_time":1700000001},{"cpv":"sys-apps/portage-3.0","slot":"0","repository":null,"build_time":null}]'; exit 0
  fi
else echo "remote ok"; exit 0
fi
"#;
    let bin = dir.join("portuale");
    std::fs::write(&bin, probe).expect("write probe");
    let mut perms = std::fs::metadata(&bin)
        .expect("probe metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&bin, perms).expect("chmod probe");
    // SAFETY: env bloccato dal guard per tutto il corpo del test.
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
        _lock: lock,
        saved,
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn installed_dir() -> PathBuf {
    Config::from_env().client_installed_dir()
}

fn pkg(cpv: &str, slot: &str, repo: Option<&str>, build: Option<u64>) -> InstalledPkg {
    InstalledPkg {
        cpv: cpv.to_owned(),
        slot: slot.to_owned(),
        repository: repo.map(str::to_owned),
        build_time: build,
    }
}

fn snap(at: u64, packages: Vec<InstalledPkg>) -> Snapshot {
    Snapshot { at, packages }
}

fn write_snap(client: &str, snapshot: &Snapshot) {
    ponte_daemon::client_installed::write_snapshot(&installed_dir(), client, snapshot)
        .expect("write snapshot");
}

async fn request(
    base: &str,
    method: &str,
    path: &str,
    ctype: &str,
    body: &str,
) -> (u16, Vec<(String, String)>, String) {
    let host = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host)
        .await
        .expect("connect test app");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(req.as_bytes())
        .await
        .expect("write request");
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut raw))
        .await
        .expect("read timeout")
        .expect("read body");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("head/body");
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
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_owned()))
        .collect();
    (status, headers, body.to_owned())
}

async fn get_text(base: &str, path: &str) -> (u16, String) {
    let (st, _, body) = request(base, "GET", path, "text/plain", "").await;
    (st, body)
}

async fn get_json(base: &str, path: &str) -> (u16, Value) {
    let (st, _, body) = request(base, "GET", path, "text/plain", "").await;
    let json: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    (st, json)
}

async fn post_empty(base: &str, path: &str) -> (u16, Vec<(String, String)>, String) {
    request(base, "POST", path, "application/x-www-form-urlencoded", "").await
}

async fn register(base: &str, name: &str, host: &str) {
    let body = serde_json::json!({"name": name, "host": host}).to_string();
    let (st, _, raw) = request(base, "POST", "/api/v1/clients", "application/json", &body).await;
    assert_eq!(st, 201, "register {name}: {raw}");
}

fn jobs_of(body: &Value, client: &str) -> Vec<Value> {
    body.as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|j| j["kind"] == "client-installed" && j["target_host"] == client)
        .collect()
}

async fn wait_terminal(base: &str, id: &str) -> Value {
    for _ in 0..200 {
        let (st, body) = get_json(base, &format!("/api/v1/jobs/{id}")).await;
        assert_eq!(st, 200, "job {id} visible: {body}");
        if !matches!(body["status"].as_str(), Some("queued" | "running")) {
            return body;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("job {id} never reached a terminal status");
}

#[tokio::test]
async fn installed_selector_lists_clients_only_when_there_are_some() {
    let t = setup().await;
    let (st, page) = get_text(&t.base, "/installed").await;
    assert_eq!(st, 200, "local page: {page}");
    assert!(
        !page.contains("Questo host"),
        "senza client nessun selettore: {page}"
    );
    assert!(
        !page.contains("/installed?client="),
        "senza client nessun link: {page}"
    );
    register(&t.base, "sel-01", "sel-01.example.lan").await;
    let (st, page) = get_text(&t.base, "/installed").await;
    assert_eq!(st, 200, "local page con client: {page}");
    assert!(page.contains("Questo host"), "selettore: {page}");
    assert!(page.contains("sel-01"), "nome client: {page}");
    assert!(
        page.contains("/installed?client=sel-01"),
        "link al client: {page}"
    );
}

#[tokio::test]
async fn local_installed_page_is_unchanged() {
    let t = setup().await;
    let (st, page) = get_text(&t.base, "/installed").await;
    assert_eq!(st, 200, "local page: {page}");
    assert!(page.contains("id=\"sel-all\""), "seleziona tutti: {page}");
    assert!(
        page.contains("Anteprima depclean"),
        "sezione depclean: {page}"
    );
    for head in [
        "Pacchetto",
        "Versione",
        "Slot",
        "Repo",
        "Installato",
        "Motivo",
    ] {
        assert!(page.contains(&format!("<th>{head}</th>")), "{head}: {page}");
    }
    assert!(
        !page.contains("aggiornamento in corso"),
        "niente messaggio client: {page}"
    );
}

#[tokio::test]
async fn unknown_client_is_404() {
    let t = setup().await;
    let (st, page) = get_text(&t.base, "/installed?client=nope-01").await;
    assert_eq!(st, 404, "client ignoto: {page}");
    assert!(
        page.contains("Client non trovato."),
        "messaggio 404: {page}"
    );
}

#[tokio::test]
async fn no_snapshot_starts_a_listing_job_with_list_installed_argv() {
    let t = setup().await;
    register(&t.base, "list-01", "list-01.example.lan").await;
    let (st, page) = get_text(&t.base, "/installed?client=list-01").await;
    assert_eq!(st, 200, "pagina client: {page}");
    assert!(
        page.contains("aggiornamento in corso"),
        "messaggio di aggiornamento: {page}"
    );
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    let mine = jobs_of(&jobs, "list-01");
    assert_eq!(mine.len(), 1, "un solo job di lettura: {jobs}");
    let argv = mine[0]["argv"].as_array().expect("argv array");
    let words: Vec<&str> = argv.iter().filter_map(|v| v.as_str()).collect();
    assert!(
        words.contains(&"--remote-list-installed"),
        "flag di elenco: {words:?}"
    );
    assert_eq!(
        words.last(),
        Some(&"--remote-list-installed"),
        "il flag chiude l'argv: {words:?}"
    );
    assert!(
        !words.contains(&"--getbinpkgonly"),
        "mai --getbinpkgonly qui: {words:?}"
    );
    assert!(
        words.contains(&"--remote-hostname=list-01.example.lan"),
        "hostname del client: {words:?}"
    );
}

#[tokio::test]
async fn fresh_snapshot_does_not_start_a_job() {
    let t = setup().await;
    register(&t.base, "fresh-01", "fresh-01.example.lan").await;
    write_snap(
        "fresh-01",
        &snap(
            now_secs(),
            vec![pkg(
                "dev-libs/alpha-1.2",
                "0/1",
                Some("gentoo"),
                Some(1_700_000_000),
            )],
        ),
    );
    let (st, page) = get_text(&t.base, "/installed?client=fresh-01").await;
    assert_eq!(st, 200, "pagina client: {page}");
    assert!(
        page.contains("dev-libs/alpha-1.2"),
        "righe dallo snapshot: {page}"
    );
    assert!(
        !page.contains("aggiornamento in corso"),
        "cache fresca, nessun aggiornamento: {page}"
    );
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert!(
        jobs_of(&jobs, "fresh-01").is_empty(),
        "nessun job partito: {jobs}"
    );
}

#[tokio::test]
async fn stale_snapshot_is_shown_and_a_job_starts() {
    let t = setup().await;
    register(&t.base, "stale-01", "stale-01.example.lan").await;
    write_snap(
        "stale-01",
        &snap(
            now_secs().saturating_sub(4000),
            vec![pkg(
                "dev-libs/old-1.0",
                "0",
                Some("gentoo"),
                Some(1_600_000_000),
            )],
        ),
    );
    let (st, page) = get_text(&t.base, "/installed?client=stale-01").await;
    assert_eq!(st, 200, "pagina client: {page}");
    assert!(
        page.contains("dev-libs/old-1.0"),
        "i dati vecchi si mostrano subito: {page}"
    );
    assert!(page.contains("dati di"), "età dei dati: {page}");
    assert!(
        page.contains("aggiornamento in corso"),
        "ricarica in corso: {page}"
    );
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(
        jobs_of(&jobs, "stale-01").len(),
        1,
        "un job di rilettura: {jobs}"
    );
}

#[tokio::test]
async fn running_listing_job_is_not_duplicated() {
    let t = setup().await;
    register(&t.base, "slow-01", "slow-01.example.lan").await;
    let (st, _) = get_text(&t.base, "/installed?client=slow-01").await;
    assert_eq!(st, 200);
    let (st, _) = get_text(&t.base, "/installed?client=slow-01").await;
    assert_eq!(st, 200);
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(
        jobs_of(&jobs, "slow-01").len(),
        1,
        "un solo job in corso: {jobs}"
    );
}

#[tokio::test]
async fn finished_job_is_absorbed_and_rows_are_shown() {
    let t = setup().await;
    register(&t.base, "abs-01", "abs-01.example.lan").await;
    let (st, _) = get_text(&t.base, "/installed?client=abs-01").await;
    assert_eq!(st, 200);
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    let mine = jobs_of(&jobs, "abs-01");
    assert_eq!(mine.len(), 1, "il job parte: {jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let done = wait_terminal(&t.base, &id).await;
    assert_eq!(done["status"], "done", "lo stub esce 0: {done}");
    let (st, page) = get_text(&t.base, "/installed?client=abs-01").await;
    assert_eq!(st, 200, "pagina dopo il job: {page}");
    for cpv in [
        "dev-libs/alpha-1.2",
        "app-shells/bash-5.2",
        "sys-apps/portage-3.0",
    ] {
        assert!(page.contains(cpv), "riga {cpv}: {page}");
    }
    assert!(page.contains("0/1"), "slot: {page}");
    assert!(
        page.contains(r#"href="/updates?dest=abs-01&amp;packages=dev-libs%2Falpha&amp;oneshot=on""#),
        "azione di aggiornamento: {page}"
    );
    assert!(
        page.contains(r#"href="/clients/abs-01/remove?atoms=dev-libs%2Falpha""#),
        "azione di rimozione: {page}"
    );
    let (_, update) = get_text(&t.base, "/updates?dest=abs-01&packages=dev-libs%2Falpha").await;
    assert!(
        update.contains(r#"value="dev-libs/alpha""#),
        "campo precompilato: {update}"
    );
    assert!(page.contains("gentoo"), "repository: {page}");
    assert!(
        !page.contains("aggiornamento in corso"),
        "dopo l'assorbimento niente attesa: {page}"
    );
}

#[tokio::test]
async fn search_filters_by_cpv_substring() {
    let t = setup().await;
    register(&t.base, "q-01", "q-01.example.lan").await;
    write_snap(
        "q-01",
        &snap(
            now_secs(),
            vec![
                pkg(
                    "dev-libs/alpha-1.2",
                    "0/1",
                    Some("gentoo"),
                    Some(1_700_000_000),
                ),
                pkg(
                    "app-shells/bash-5.2",
                    "0",
                    Some("gentoo"),
                    Some(1_700_000_001),
                ),
                pkg("sys-apps/portage-3.0", "0", None, None),
            ],
        ),
    );
    let (st, page) = get_text(&t.base, "/installed?client=q-01&q=ALPHA").await;
    assert_eq!(st, 200, "ricerca maiuscola: {page}");
    assert!(page.contains("dev-libs/alpha-1.2"), "{page}");
    assert!(!page.contains("app-shells/bash-5.2"), "{page}");
    assert!(!page.contains("sys-apps/portage-3.0"), "{page}");
    let (_, page) = get_text(&t.base, "/installed?client=q-01&q=bash").await;
    assert!(page.contains("app-shells/bash-5.2"), "{page}");
    assert!(!page.contains("dev-libs/alpha-1.2"), "{page}");
}

#[tokio::test]
async fn failed_listing_shows_diagnosis_and_old_data() {
    let t = setup().await;
    register(&t.base, "unreachable-01", "unreachable-01.example.lan").await;
    write_snap(
        "unreachable-01",
        &snap(
            now_secs().saturating_sub(4000),
            vec![pkg(
                "dev-libs/old-9.9",
                "0",
                Some("gentoo"),
                Some(1_600_000_000),
            )],
        ),
    );
    let (st, _) = get_text(&t.base, "/installed?client=unreachable-01").await;
    assert_eq!(st, 200);
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    let mine = jobs_of(&jobs, "unreachable-01");
    assert_eq!(mine.len(), 1, "{jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let done = wait_terminal(&t.base, &id).await;
    assert_eq!(done["status"], "failed", "{done}");
    let (st, page) = get_text(&t.base, "/installed?client=unreachable-01").await;
    assert_eq!(st, 200, "{page}");
    assert!(
        page.contains("Il client non risponde: la connessione SSH si è interrotta."),
        "diagnosi: {page}"
    );
    assert!(
        page.contains("Controlla che il client sia acceso e raggiungibile in rete, poi riprova."),
        "rimedio: {page}"
    );
    assert!(
        page.contains("dev-libs/old-9.9"),
        "i dati vecchi restano: {page}"
    );
}

#[tokio::test]
async fn failed_listing_with_unknown_cause_shows_last_log_line() {
    let t = setup().await;
    register(&t.base, "dg-fail-01", "dg-fail-01.example.lan").await;
    write_snap(
        "dg-fail-01",
        &snap(
            now_secs().saturating_sub(4000),
            vec![pkg(
                "dev-libs/old-9.9",
                "0",
                Some("gentoo"),
                Some(1_600_000_000),
            )],
        ),
    );
    let (st, _) = get_text(&t.base, "/installed?client=dg-fail-01").await;
    assert_eq!(st, 200);
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    let mine = jobs_of(&jobs, "dg-fail-01");
    assert_eq!(mine.len(), 1, "{jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let done = wait_terminal(&t.base, &id).await;
    assert_eq!(done["status"], "failed", "{done}");
    let (st, page) = get_text(&t.base, "/installed?client=dg-fail-01").await;
    assert_eq!(st, 200, "{page}");
    assert!(page.contains("remote failed"), "ultima riga: {page}");
    assert!(
        page.contains("dev-libs/old-9.9"),
        "i dati vecchi restano: {page}"
    );
}

#[tokio::test]
async fn refresh_post_redirects_and_starts_a_job() {
    let t = setup().await;
    register(&t.base, "ref-01", "ref-01.example.lan").await;
    let (st, headers, _) = post_empty(&t.base, "/clients/ref-01/installed/refresh").await;
    assert_eq!(st, 303, "il refresh reindirizza: {headers:?}");
    let loc = headers
        .iter()
        .find(|(k, _)| k == "location")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    assert!(
        loc.contains("/installed?client=ref-01"),
        "verso la pagina: {loc}"
    );
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(jobs_of(&jobs, "ref-01").len(), 1, "{jobs}");
    let (st, _, _) = post_empty(&t.base, "/clients/nope-01/installed/refresh").await;
    assert_eq!(st, 404, "client ignoto");
}

#[tokio::test]
async fn rows_are_html_escaped() {
    let t = setup().await;
    register(&t.base, "esc-01", "esc-01.example.lan").await;
    write_snap(
        "esc-01",
        &snap(
            now_secs(),
            vec![pkg("<script>alert(1)</script>", "<b>", Some("<i>"), None)],
        ),
    );
    let (st, page) = get_text(&t.base, "/installed?client=esc-01").await;
    assert_eq!(st, 200, "{page}");
    assert!(!page.contains("<script>"), "niente tag vivi: {page}");
    assert!(page.contains("&lt;script&gt;"), "cpv escapato: {page}");
}

#[tokio::test]
async fn underscore_client_name_has_a_working_cache() {
    let t = setup().await;
    register(&t.base, "client_01", "client-01.example.lan").await;
    let dir = installed_dir();
    assert!(
        ponte_daemon::client_installed::cache_file(&dir, "client_01").is_some(),
        "nome con _ valido"
    );
    write_snap(
        "client_01",
        &snap(
            now_secs(),
            vec![pkg(
                "dev-libs/alpha-1.2",
                "0/1",
                Some("gentoo"),
                Some(1_700_000_000),
            )],
        ),
    );
    let back = ponte_daemon::client_installed::read_snapshot(&dir, "client_01")
        .expect("rilettura snapshot con _");
    assert_eq!(back.packages.len(), 1, "{back:?}");
    let (st, page) = get_text(&t.base, "/installed?client=client_01").await;
    assert_eq!(st, 200, "{page}");
    assert!(page.contains("dev-libs/alpha-1.2"), "{page}");
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert!(
        jobs_of(&jobs, "client_01").is_empty(),
        "cache fresca, nessun loop di job: {jobs}"
    );
}

#[tokio::test]
async fn fragment_serves_rows_directly() {
    let t = setup().await;
    register(&t.base, "frag-01", "frag-01.example.lan").await;
    write_snap(
        "frag-01",
        &snap(
            now_secs(),
            vec![
                pkg(
                    "dev-libs/alpha-1.2",
                    "0/1",
                    Some("gentoo"),
                    Some(1_700_000_000),
                ),
                pkg("sys-apps/portage-3.0", "0", None, None),
            ],
        ),
    );
    let (st, frag) = get_text(&t.base, "/fragments/client-installed?client=frag-01").await;
    assert_eq!(st, 200, "{frag}");
    assert!(frag.contains("dev-libs/alpha-1.2"), "{frag}");
    assert!(frag.contains("sys-apps/portage-3.0"), "{frag}");
}

#[tokio::test]
async fn fragment_unknown_client_is_404() {
    let t = setup().await;
    let (st, _) = get_text(&t.base, "/fragments/client-installed?client=nope-01").await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn failed_refresh_on_fresh_cache_shows_diagnosis() {
    let t = setup().await;
    register(&t.base, "freshfail-01", "unreachable-01.example.lan").await;
    write_snap(
        "freshfail-01",
        &snap(
            now_secs(),
            vec![pkg(
                "dev-libs/keep-1.0",
                "0",
                Some("gentoo"),
                Some(1_700_000_000),
            )],
        ),
    );
    let (st, headers, _) = post_empty(&t.base, "/clients/freshfail-01/installed/refresh").await;
    assert_eq!(st, 303, "{headers:?}");
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    let mine = jobs_of(&jobs, "freshfail-01");
    assert_eq!(mine.len(), 1, "{jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let done = wait_terminal(&t.base, &id).await;
    assert_eq!(done["status"], "failed", "{done}");
    let (st, page) = get_text(&t.base, "/installed?client=freshfail-01").await;
    assert_eq!(st, 200, "{page}");
    assert!(
        page.contains("Il client non risponde: la connessione SSH si è interrotta."),
        "diagnosi anche a cache fresca: {page}"
    );
    assert!(
        page.contains("dev-libs/keep-1.0"),
        "i dati vecchi restano: {page}"
    );
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(
        jobs_of(&jobs, "freshfail-01").len(),
        1,
        "nessun nuovo job a cache fresca: {jobs}"
    );
}

#[tokio::test]
async fn fragment_serves_status_after_success() {
    let t = setup().await;
    register(&t.base, "fragok-01", "fragok-01.example.lan").await;
    let (st, _) = get_text(&t.base, "/installed?client=fragok-01").await;
    assert_eq!(st, 200);
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    let mine = jobs_of(&jobs, "fragok-01");
    assert_eq!(mine.len(), 1, "{jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let done = wait_terminal(&t.base, &id).await;
    assert_eq!(done["status"], "done", "{done}");
    let (st, frag) = get_text(&t.base, "/fragments/client-installed?client=fragok-01").await;
    assert_eq!(st, 200, "{frag}");
    assert!(frag.contains("dev-libs/alpha-1.2"), "righe: {frag}");
    assert!(frag.contains("dati di"), "età nello stato: {frag}");
    assert!(
        !frag.contains("aggiornamento in corso"),
        "niente attesa dopo il successo: {frag}"
    );
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(
        jobs_of(&jobs, "fragok-01").len(),
        1,
        "il poll non avvia altri job: {jobs}"
    );
}

#[tokio::test]
async fn fragment_serves_diagnosis_after_failure() {
    let t = setup().await;
    register(&t.base, "fragfail-01", "unreachable-01.example.lan").await;
    write_snap(
        "fragfail-01",
        &snap(
            now_secs().saturating_sub(4000),
            vec![pkg(
                "dev-libs/old-9.9",
                "0",
                Some("gentoo"),
                Some(1_600_000_000),
            )],
        ),
    );
    let (st, _) = get_text(&t.base, "/installed?client=fragfail-01").await;
    assert_eq!(st, 200);
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    let mine = jobs_of(&jobs, "fragfail-01");
    assert_eq!(mine.len(), 1, "{jobs}");
    let id = mine[0]["id"].as_str().expect("job id").to_owned();
    let done = wait_terminal(&t.base, &id).await;
    assert_eq!(done["status"], "failed", "{done}");
    let (st, frag) = get_text(&t.base, "/fragments/client-installed?client=fragfail-01").await;
    assert_eq!(st, 200, "{frag}");
    assert!(
        frag.contains("Il client non risponde: la connessione SSH si è interrotta."),
        "diagnosi nel frammento: {frag}"
    );
    assert!(
        frag.contains("dev-libs/old-9.9"),
        "i dati vecchi nel frammento: {frag}"
    );
    assert!(
        !frag.contains("aggiornamento in corso"),
        "niente attesa infinita: {frag}"
    );
}

#[tokio::test]
async fn failed_job_does_not_respawn_on_fragment_poll() {
    let t = setup().await;
    register(&t.base, "noloop-01", "dg-fail-01.example.lan").await;
    write_snap(
        "noloop-01",
        &snap(
            now_secs().saturating_sub(4000),
            vec![pkg(
                "dev-libs/old-9.9",
                "0",
                Some("gentoo"),
                Some(1_600_000_000),
            )],
        ),
    );
    let (st, _) = get_text(&t.base, "/installed?client=noloop-01").await;
    assert_eq!(st, 200);
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(jobs_of(&jobs, "noloop-01").len(), 1, "{jobs}");
    let id = jobs_of(&jobs, "noloop-01")[0]["id"]
        .as_str()
        .expect("job id")
        .to_owned();
    let done = wait_terminal(&t.base, &id).await;
    assert_eq!(done["status"], "failed", "{done}");
    for _ in 0..3 {
        let (st, _) = get_text(&t.base, "/fragments/client-installed?client=noloop-01").await;
        assert_eq!(st, 200);
    }
    let (_, jobs) = get_json(&t.base, "/api/v1/jobs").await;
    assert_eq!(
        jobs_of(&jobs, "noloop-01").len(),
        1,
        "il poll non genera altri job: {jobs}"
    );
}

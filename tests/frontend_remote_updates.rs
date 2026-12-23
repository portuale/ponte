//! Pagina Aggiornamenti con destinazione remota (S20): anteprima del client (P62).
#![allow(clippy::await_holding_lock)]
use ponte_daemon::{AppState, app, config::Config, jobs::JobManager};
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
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
    "PONTE_CLIENTS_FILE",
    "PONTE_STATE_DIR",
    "PATH",
];
struct TestApp {
    base: String,
    dir: PathBuf,
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<String>)>,
}
impl Drop for TestApp {
    fn drop(&mut self) {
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
        "ponte-remote-upd-{}-{}",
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
  printf '%s\n' "ARCH=amd64" "CFLAGS='-O2 -pipe'" "MAKEOPTS='-j4'" "USE='alsa dbus'" "PORTAGE_BINHOST=''" "GENTOO_MIRRORS=http://mirror.invalid"; exit 1
elif [[ "$*" == *--depclean* && "$*" == *--pretend* ]]; then
  echo "Number to remove: 0"
elif [[ "$*" == *dev-libs/broken* ]]; then echo "no such package here"; exit 1
elif [[ "$1 $2" == "mrg --pretend" ]]; then
  printf '%s\n' "Remote: client-01" "[binary     U  ] dev-lang/python-3.12.2 [3.12.1]" "would ship 1 unit(s)"
elif [[ "$*" == *sys-apps/slow* ]]; then exec sleep 30
elif [[ "$*" == *--pretend* || "$1 $2" == "emerge -puDN" || "$2" == -p* ]]; then cat "{dir}/fixture.json"
else echo "remote ok"; exit 0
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
    let etc = dir.join("etc/ssh");
    std::fs::create_dir_all(&etc).unwrap();
    std::fs::write(etc.join("sshd_config"), "PermitRootLogin no\nPort 22\n").unwrap();
    std::fs::write(
        etc.join("._cfg0000_sshd_config"),
        "#PermitRootLogin prohibit-password\nPort 22\n",
    )
    .unwrap();
    let old_path = std::env::var("PATH").unwrap_or_default();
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
        std::env::set_var("PONTE_VDB_DIR", dir.join("vdb").to_str().unwrap());
        std::env::set_var("PONTE_PORTAGE_DIR", dir.join("portage").to_str().unwrap());
        std::env::set_var(
            "PONTE_TIMESTAMP_CHK",
            dir.join("timestamp.chk").to_str().unwrap(),
        );
        std::env::set_var(
            "PONTE_CLIENTS_FILE",
            dir.join("clients.json").to_str().unwrap(),
        );
    }
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = AppState::new(config, jobs);
    state.start_watcher_every(Duration::from_millis(100));
    tokio::spawn(async move {
        axum::serve(listener, app(state)).await.unwrap();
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
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}
async fn request(base: &str, method: &str, path: &str, ctype: &str, body: &str) -> Resp {
    let host = base.trim_start_matches("http://");
    // Come la lettura sotto, anche la connessione ha un limite: senza, un
    // loopback in stallo blocca il test (e gli altri in coda sul lock)
    // per sempre invece di fallire con un messaggio.
    let mut stream = tokio::time::timeout(
        Duration::from_secs(20),
        tokio::net::TcpStream::connect(host),
    )
    .await
    .expect("connect timeout")
    .unwrap();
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
async fn ensure_client(base: &str, name: &str, host: &str) {
    let r = post_json(
        base,
        "/api/v1/clients",
        &format!(r#"{{"name":"{name}","host":"{host}"}}"#),
    )
    .await;
    assert_eq!(r.status, 201, "registra {name}: {}", r.body);
}
/// L'età del piano («Piano calcolato 0 s fa.») cambia tra le esecuzioni:
/// la si normalizza prima di confrontare con lo snapshot.
fn norm_age(s: &str) -> String {
    let mut out = s.to_owned();
    let mut from = 0;
    while let Some(rel) = out[from..].find("Piano calcolato ") {
        let start = from + rel;
        let rest = &out[start + "Piano calcolato ".len()..];
        if let Some(end) = rest.find(" fa.") {
            out.replace_range(
                start..start + "Piano calcolato ".len() + end + " fa.".len(),
                "Piano calcolato SNAPSHOT fa.",
            );
            // Avanza oltre la sostituzione: il testo sostitutivo contiene
            // ancora il prefisso cercato, senza avanzare il ciclo è infinito.
            from = start + "Piano calcolato SNAPSHOT fa.".len();
        } else {
            break;
        }
    }
    out
}
#[tokio::test]
async fn dest_page_without_preview_shows_no_rows() {
    let t = setup().await;
    ensure_client(&t.base, "client-01", "client-01.example.lan").await;
    let r = get(&t.base, "/updates?dest=client-01").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(
        r.body
            .contains("solo pacchetti binari, nessuna compilazione sul client"),
        "avviso binari: {}",
        r.body
    );
    assert!(
        r.body.contains("premi «Anteprima»"),
        "istruzioni: {}",
        r.body
    );
    assert!(!r.body.contains("<table"), "nessuna riga: {}", r.body);
}
/// Chiede l'anteprima e aspetta che il job finisca; torna la pagina.
async fn preview_page(base: &str, packages: &str) -> (String, Resp) {
    let r = post_form(
        base,
        "/updates",
        &format!("opts=1&dest=client-01&preview=1&keep_going=on&packages={packages}"),
    )
    .await;
    assert_eq!(r.status, 303, "{}", r.body);
    let loc = r.header("location").unwrap_or("").to_owned();
    for _ in 0..100 {
        let page = get(base, &loc).await;
        if !page.body.contains("Anteprima in corso") {
            return (loc, page);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("anteprima mai finita: {loc}");
}
#[tokio::test]
async fn preview_runs_mrg_pretend_and_shows_the_rows() {
    let t = setup().await;
    ensure_client(&t.base, "client-01", "client-01.example.lan").await;
    let (loc, page) = preview_page(&t.base, "dev-lang%2Fpython").await;
    for want in [
        "dev-lang/python",
        "3.12.1",
        "3.12.2",
        "Pacchetti da inviare al client: 1.",
        r#"value="dev-lang/python""#,
        r#"name="keep_going" value="on" checked"#,
    ] {
        assert!(page.body.contains(want), "manca {want}: {}", page.body);
    }
    let log = std::fs::read_to_string(t.dir.join("argv.log")).unwrap();
    assert!(
        log.contains("mrg --pretend --getbinpkgonly --remote-hostname=client-01.example.lan"),
        "{log}"
    );
    // Il frammento interrogato da htmx è lo stesso blocco.
    let id = loc.rsplit("preview=").next().unwrap();
    let frag = get(
        &t.base,
        &format!("/fragments/client-preview?dest=client-01&preview={id}"),
    )
    .await;
    assert!(frag.body.contains("3.12.2"), "{}", frag.body);
    // Nell'elenco degli installati del client compare la versione prevista.
    ponte_daemon::client_installed::write_snapshot(
        &Config::from_env().client_installed_dir(),
        "client-01",
        &ponte_daemon::client_installed::Snapshot {
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            packages: vec![ponte_daemon::client_installed::InstalledPkg {
                cpv: "dev-lang/python-3.12.1".to_owned(),
                slot: "3.12".to_owned(),
                repository: None,
                build_time: None,
            }],
        },
    )
    .unwrap();
    let installed = get(&t.base, "/installed?client=client-01").await;
    assert!(installed.body.contains("→ 3.12.2"), "{}", installed.body);
    // Il job di un client non si vede dalla pagina di un altro.
    ensure_client(&t.base, "client-02", "client-02.example.lan").await;
    let other = get(&t.base, &format!("/updates?dest=client-02&preview={id}")).await;
    assert!(!other.body.contains("3.12.2"), "{}", other.body);
    assert!(other.body.contains("non c&#39;è più"), "{}", other.body);
}
#[tokio::test]
async fn failed_preview_says_so_and_shows_the_output() {
    let t = setup().await;
    ensure_client(&t.base, "client-01", "client-01.example.lan").await;
    let (_, page) = preview_page(&t.base, "dev-libs%2Fbroken").await;
    assert!(page.body.contains("Anteprima fallita."), "{}", page.body);
    assert!(page.body.contains("no such package here"), "{}", page.body);
    assert!(!page.body.contains("<table"), "{}", page.body);
}
#[tokio::test]
async fn dest_page_keep_going_checked_by_default() {
    let t = setup().await;
    ensure_client(&t.base, "client-01", "client-01.example.lan").await;
    let r = get(&t.base, "/updates?dest=client-01").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(
        r.body.contains(r#"name="keep_going" value="on" checked"#),
        "--keep-going acceso di default: {}",
        r.body
    );
    // «In evidenza» è un badge visibile (stili esistenti ops-st-warn),
    // non solo una classe: senza regole CSS proprie non si vedrebbe.
    assert!(
        r.body.contains("ops-keepgoing-hl"),
        "gancio keep-going: {}",
        r.body
    );
    assert!(
        r.body.contains("in evidenza") && r.body.contains("ops-st-warn"),
        "--keep-going visibilmente in evidenza: {}",
        r.body
    );
    let plain = get(&t.base, "/updates").await;
    assert_eq!(plain.status, 200);
    assert!(
        !plain
            .body
            .contains(r#"name="keep_going" value="on" checked"#),
        "senza dest resta spento di default"
    );
    assert!(
        !plain.body.contains("in evidenza"),
        "senza dest niente badge: {}",
        plain.body
    );
}
#[tokio::test]
async fn unknown_dest_is_404() {
    let t = setup().await;
    let r = get(&t.base, "/updates?dest=no-such-client").await;
    assert_eq!(r.status, 404, "dest sconosciuto: {}", r.body);
    assert!(
        r.body.contains("no-such-client"),
        "il messaggio nomina il client: {}",
        r.body
    );
    assert!(
        r.body.contains("client sconosciuto"),
        "messaggio 404: {}",
        r.body
    );
}
#[tokio::test]
async fn no_dest_page_unchanged() {
    let t = setup().await;
    let r = get(&t.base, "/updates").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(
        !r.body.contains("ops-client-preview"),
        "senza dest niente anteprima del client: {}",
        r.body
    );
    assert!(
        r.body.contains("Aggiorna tutto (2)"),
        "piano vero: {}",
        r.body
    );
    let snap_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/updates_no_dest.html");
    let snap = std::fs::read_to_string(&snap_path)
        .unwrap_or_else(|_| panic!("snapshot mancante: {}", snap_path.display()));
    assert!(
        !snap.contains("ops-client-preview"),
        "lo snapshot non ha il blocco del client"
    );
    assert_eq!(
        norm_age(&r.body),
        norm_age(&snap),
        "la pagina senza dest è cambiata rispetto allo snapshot"
    );
}
#[tokio::test]
async fn dest_page_never_runs_the_local_resolver() {
    let t = setup().await;
    ensure_client(&t.base, "client-01", "client-01.example.lan").await;
    let r = get(&t.base, "/updates?dest=client-01").await;
    assert_eq!(r.status, 200, "{}", r.body);
    for real in ["sys-apps/portage", "app-shells/bash", "sys-libs/glibc"] {
        assert!(
            !r.body.contains(real),
            "nessuna riga del piano locale ({real}): {}",
            r.body
        );
    }
    let log = std::fs::read_to_string(t.dir.join("argv.log")).unwrap_or_default();
    assert!(!log.contains("--json"), "niente piano locale: {log}");
}
#[tokio::test]
async fn start_with_dest_creates_one_item_batch() {
    let t = setup().await;
    ensure_client(&t.base, "client-01", "client-01.example.lan").await;
    let r = post_form(
        &t.base,
        "/updates",
        "opts=1&dest=client-01&packages=sys-apps%2Fportage&keep_going=on",
    )
    .await;
    assert_eq!(r.status, 303, "crea il lotto e redirige: {}", r.body);
    let loc = r.header("location").unwrap_or("").to_owned();
    assert!(loc.starts_with("/batches/"), "redirige al lotto: {loc}");
    let id = loc.trim_start_matches("/batches/").to_owned();
    assert!(!id.is_empty(), "id lotto: {loc}");
    let b = get(&t.base, &format!("/api/v1/batches/{id}")).await;
    assert_eq!(b.status, 200, "lotto leggibile: {}", b.body);
    let items = b.json()["items"].as_array().cloned().unwrap_or_default();
    assert_eq!(items.len(), 1, "lotto di un elemento: {}", b.body);
    assert_eq!(items[0]["client"], "client-01", "{}", b.body);
    let job_id = items[0]["job_id"].as_str().unwrap_or("").to_owned();
    assert!(!job_id.is_empty(), "job del lotto: {}", b.body);
    let j = get(&t.base, &format!("/api/v1/jobs/{job_id}")).await.json();
    let argv: Vec<String> = j["argv"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    assert!(
        argv.contains(&"--getbinpkgonly".to_owned()),
        "solo binari: {argv:?}"
    );
    assert!(
        argv.iter()
            .any(|a| a == "--remote-hostname=client-01.example.lan"),
        "destinazione: {argv:?}"
    );
    assert!(
        argv.iter().any(|a| a == "sys-apps/portage"),
        "pacchetti chiesti: {argv:?}"
    );
    assert!(
        argv.contains(&"--keep-going".to_owned()),
        "keep-going: {argv:?}"
    );
    assert_eq!(j["target_host"], "client-01", "job legato al client: {j}");
    let empty = post_form(&t.base, "/updates", "opts=1&dest=client-01&packages=").await;
    assert_eq!(empty.status, 422, "pacchetti vuoti: {}", empty.body);
    assert!(
        empty.body.contains("indica i pacchetti"),
        "messaggio pacchetti: {}",
        empty.body
    );
}
#[tokio::test]
async fn dest_page_hides_local_plan_controls() {
    let t = setup().await;
    ensure_client(&t.base, "client-01", "client-01.example.lan").await;
    let r = get(&t.base, "/updates?dest=client-01").await;
    assert_eq!(r.status, 200, "{}", r.body);
    // Il resolver non parte sulla pagina di un client: niente piano
    // locale, niente ricalcolo, niente sync, niente «Escludi».
    // (L'apostrofo di «l'anteprima» esce escapato da askama: si cerca
    // la parte senza apostrofo.)
    assert!(
        r.body.contains("solo i pacchetti indicati"),
        "intestazione della destinazione: {}",
        r.body
    );
    assert!(
        !r.body.contains("Sincronizza repository"),
        "niente sync col dest: {}",
        r.body
    );
    assert!(
        !r.body.contains("Ricalcola"),
        "niente ricalcolo sul client: {}",
        r.body
    );
    assert!(
        !r.body.contains("Escludi"),
        "niente escludi senza piano: {}",
        r.body
    );
    assert!(
        !r.body.contains("Piano di <code"),
        "niente comando del piano locale: {}",
        r.body
    );
}
#[tokio::test]
async fn dest_default_packages_submit_is_italian_422() {
    let t = setup().await;
    ensure_client(&t.base, "client-01", "client-01.example.lan").await;
    // Il campo è vuoto di default: se
    // torna il valore precompilato il submit predefinito cambia esito.
    let page = get(&t.base, "/updates?dest=client-01").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body
            .contains(r#"value="" placeholder="dev-lang/python""#),
        "campo pacchetti vuoto con suggerimento: {}",
        page.body
    );
    // Il submit predefinito (campo vuoto) è il 422 italiano promesso,
    // mai il messaggio inglese del validatore.
    let r = post_form(&t.base, "/updates", "opts=1&dest=client-01&packages=").await;
    assert_eq!(r.status, 422, "pacchetti vuoti di default: {}", r.body);
    assert!(
        r.body.contains("indica i pacchetti"),
        "messaggio italiano: {}",
        r.body
    );
    assert!(
        !r.body.contains("invalid atom"),
        "niente inglese del validatore: {}",
        r.body
    );
}
#[tokio::test]
async fn dest_world_set_submit_is_italian_422() {
    let t = setup().await;
    ensure_client(&t.base, "client-01", "client-01.example.lan").await;
    let r = post_form(
        &t.base,
        "/updates",
        "opts=1&dest=client-01&packages=%40world",
    )
    .await;
    assert_eq!(r.status, 422, "@world: {}", r.body);
    assert!(
        r.body.contains("non è ancora supportato per i client"),
        "messaggio italiano per i set: {}",
        r.body
    );
    assert!(r.body.contains("@world"), "nomina il set: {}", r.body);
    assert!(
        !r.body.contains("invalid atom"),
        "niente inglese del validatore: {}",
        r.body
    );
}
#[tokio::test]
async fn dest_invalid_atom_submit_is_italian_422() {
    let t = setup().await;
    ensure_client(&t.base, "client-01", "client-01.example.lan").await;
    let r = post_form(&t.base, "/updates", "opts=1&dest=client-01&packages=nope").await;
    assert_eq!(r.status, 422, "atomo non valido: {}", r.body);
    assert!(
        r.body.contains("atomo non valido"),
        "messaggio italiano: {}",
        r.body
    );
    assert!(
        !r.body.contains("invalid atom"),
        "niente inglese del validatore: {}",
        r.body
    );
}

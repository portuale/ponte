//! P69: gli argv dei job locali devono passare l'allowlist vera dell'agent.

use std::collections::HashMap;

use ponte_daemon::config::Config;
use ponte_daemon::jobs::JobManager;
use ponte_daemon::update_plan::UpdateOpts;
use ponte_daemon::{AppState, app};
use portuale_agent_proto::validate_argv;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const BIN: &str = "/usr/bin/portuale";

/// Il rifiuto dell'agent per `portuale emerge …`, se c'è.
fn refusal(argv: &[String], user_extra: &[usize]) -> Option<String> {
    assert_eq!(argv[1], "emerge", "{argv:?}");
    let shifted: Vec<usize> = user_extra.iter().map(|i| i - 2).collect();
    validate_argv("emerge", &argv[2..], &shifted)
        .err()
        .map(|e| format!("{:?}: {} ({})", &argv[2..], e.reason, e.token))
}

/// Ogni opzione che «Argomenti extra» accetta, nelle sue forme.
const EXTRAS: &[&str] = &[
    "--update",
    "-u",
    "--deep",
    "-D",
    "--newuse",
    "-N",
    "--changed-use",
    "-U",
    "--changed-deps",
    "--emptytree",
    "-e",
    "--keep-going",
    "--noreplace",
    "-n",
    "--oneshot",
    "-1",
    "--usepkg",
    "-k",
    "--usepkgonly",
    "-K",
    "--getbinpkg",
    "-g",
    "--getbinpkgonly",
    "-G",
    "--buildpkg",
    "-b",
    "--verbose",
    "-v",
    "--quiet",
    "-q",
    "--with-bdeps=y",
    "--with-bdeps n",
    "--exclude a/b",
    "--exclude=a/b",
    "--jobs 4",
    "--jobs=16",
    "-j4",
    "-j 4",
    "--backtrack 100",
    "--load-average 2.5",
    "--load-average=2.5",
    "-uDN",
];

#[test]
fn every_update_option_passes_the_agent_allowlist() {
    let mut refused = Vec::new();
    for extra in EXTRAS {
        let opts = UpdateOpts::from_lookup(|k| (k == "extra").then(|| json!(extra)))
            .unwrap_or_else(|e| panic!("ponte rifiuta {extra}: {}", e.message()));
        for target in ["@world", "@system", "sys-apps/portage"] {
            let (argv, user_extra) = opts.job_argv(BIN, target.to_owned());
            refused.extend(refusal(&argv, &user_extra.unwrap_or_default()));
        }
    }
    // Le caselle della pagina, tutte insieme.
    let boxes: HashMap<&str, Value> = ["deep", "newuse", "with_bdeps", "usepkg", "keep_going"]
        .into_iter()
        .map(|k| (k, json!(true)))
        .collect();
    let mut opts = UpdateOpts::from_lookup(|k| boxes.get(k).cloned()).expect("caselle");
    opts.apply_exclude(|k| (k == "exclude").then(|| json!("a/b c/d")))
        .expect("esclusi");
    let (argv, user_extra) = opts.job_argv(BIN, "@world".to_owned());
    refused.extend(refusal(&argv, &user_extra.unwrap_or_default()));
    assert!(refused.is_empty(), "{}", refused.join("\n"));
}

/// `POST /api/v1/operations/<op>`: lo stato HTTP della risposta.
async fn post(base: &str, operation: &str, body: &str) -> u16 {
    let host = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host).await.expect("connect");
    let request = format!(
        "POST /api/v1/operations/{operation} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.expect("read");
    raw.split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("status")
}

/// I limiti numerici di ponte sono quelli dell'agent.
#[test]
fn ponte_refuses_what_is_above_the_agent_limits() {
    for extra in [
        "--jobs",
        "-j",
        "-uj",
        "--jobs 17",
        "-j17",
        "--backtrack 101",
    ] {
        let got = UpdateOpts::from_lookup(|k| (k == "extra").then(|| json!(extra)));
        assert!(got.is_err(), "{extra}");
    }
}

/// `--complete-graph` è accettato da ponte e dall'agent (P70).
#[test]
fn complete_graph_passes_the_agent() {
    let argv: Vec<String> = [BIN, "emerge", "--complete-graph", "@world"]
        .map(str::to_owned)
        .to_vec();
    assert!(refusal(&argv, &[]).is_none());
}

/// Gli argv costruiti dagli endpoint. Il programma non esiste: i job
/// falliscono subito e conta solo l'argv registrato.
#[tokio::test]
async fn operation_jobs_pass_the_agent_allowlist() {
    let dir = std::env::temp_dir().join(format!("ponte-allowlist-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let mut config = Config::from_env();
    config.portuale_bin = "/nonexistent/usr/bin/portuale".to_owned();
    config.job_dir = dir.join("jobs").display().to_string();
    let jobs = JobManager::new(config.job_dir.clone(), 1);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let state = AppState::new(config, jobs.clone());
    tokio::spawn(async move { axum::serve(listener, app(state)).await.expect("serve") });

    let atom = "sys-apps/portage";
    let requests = [
        ("install", json!({"atom": atom})),
        (
            "install",
            json!({"atom": atom, "usepkg": true, "usepkgonly": true, "jobs": 4, "load_average": 2.5}),
        ),
        ("remove", json!({"atom": atom})),
        ("remove", json!({"atom": atom, "depclean": true})),
        ("depclean", json!({"apply": true})),
        ("depclean", json!({"apply": true, "atoms": [atom, "a/b"]})),
        ("sync", json!({})),
        ("update", json!({"target": "world"})),
        ("update", json!({"target": "system", "extra": "--oneshot"})),
    ];
    for (operation, body) in &requests {
        let status = post(&base, operation, &body.to_string()).await;
        assert_eq!(status, 202, "{operation} {body}");
    }
    let all = jobs.list();
    assert_eq!(all.len(), requests.len());
    let refused: Vec<String> = all
        .iter()
        .filter_map(|job| refusal(&job.argv, job.user_extra.as_deref().unwrap_or_default()))
        .collect();
    assert!(refused.is_empty(), "{}", refused.join("\n"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// I pulsanti del Terminale lanciano l'applet senza argomenti.
#[test]
fn terminal_programs_pass_the_agent_allowlist() {
    for applet in ["dispatch-conf", "etc-update"] {
        validate_argv(applet, &[], &[]).unwrap_or_else(|e| panic!("{applet}: {e:?}"));
    }
}

/// Gli argv verso un client (P63, P64): rimozione, `@world`, ledger.
#[test]
fn client_removal_world_and_ledger_argv_pass_the_agent() {
    use ponte_daemon::remote::{self, Removal, RunFlags};

    let client: ponte_daemon::clients::Client = serde_json::from_value(json!({
        "name": "client-01",
        "agent": "default",
        "host": "client-01.example.lan",
        "user": "root",
        "require_ledger_match": true,
    }))
    .expect("client");
    let program = [BIN.to_owned(), "mrg".to_owned()];
    let atom = ["dev-libs/alpha".to_owned()];
    let oneshot = RunFlags {
        keep_going: true,
        oneshot: true,
    };
    let world = [remote::WORLD.to_owned()];
    let mut argvs = vec![
        remote::list_ledger_argv(&program, &client),
        remote::install_argv(&program, &client, &atom, oneshot).unwrap(),
        remote::preview_argv(&program, &client, &atom, oneshot).unwrap(),
        remote::install_argv(&program, &client, &world, true).unwrap(),
        remote::preview_argv(&program, &client, &world, false).unwrap(),
    ];
    for pretend in [true, false] {
        for (what, atoms) in [
            (Removal::Unmerge, &atom[..]),
            (Removal::Depclean, &atom[..]),
            (Removal::Depclean, &[]),
        ] {
            argvs.push(remote::removal_argv(&program, &client, what, atoms, pretend).unwrap());
        }
    }
    for argv in argvs {
        if let Err(e) = validate_argv("mrg", &argv[2..], &[]) {
            panic!("{argv:?}: {} ({})", e.reason, e.token);
        }
    }
    assert!(remote::removal_argv(&program, &client, Removal::Unmerge, &[], true).is_err());
    assert!(remote::removal_argv(&program, &client, Removal::Depclean, &world, true).is_err());
}

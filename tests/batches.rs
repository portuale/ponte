//! Lotti multi-host (S12): un job per client, in sequenza.
//!
//! Programmi di prova locali (mai SSH): script che escono 0/1 in base
//! all'hostname o dormono, cosi` ogni client ha il proprio destino.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ponte_daemon::batches::{BatchManager, BatchStatus};
use ponte_daemon::clients::{Client, Placement, Side};
use ponte_daemon::jobs::{Job, JobManager, Status};

fn unique_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ponte-batches-{}-{}-{tag}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("test dir");
    dir
}

fn write_exec(path: &Path, body: &str) {
    std::fs::write(path, body).expect("write probe");
    let mut perms = std::fs::metadata(path).expect("meta").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).expect("chmod");
}

fn client_named(name: &str) -> Client {
    Client {
        name: name.to_owned(),
        agent: "default".to_owned(),
        host: format!("{name}.example.lan"),
        user: None,
        port: None,
        key_file: None,
        strict_host_key: None,
        root: None,
        etc_portage: Some(Placement {
            side: Side::Server,
            path: format!("/srv/etc-portage/{name}"),
        }),
        vdb: None,
        edb: None,
        portuale_dir: None,
        ssh_args: None,
        portuale_binary: None,
        timeout: None,
        max_clock_skew: None,
        require_ledger_match: false,
        note: None,
        last_check: None,
    }
}

/// Esce 1 quando un argomento contiene `fail`, altrimenti 0.
fn fail_probe(dir: &Path) -> Vec<String> {
    let path = dir.join("fail-probe.sh");
    write_exec(
        &path,
        r#"#!/bin/bash
for a in "$@"; do case "$a" in *fail*) exit 1;; esac; done
exit 0
"#,
    );
    vec![path.to_str().unwrap().to_owned()]
}

/// Registra gli hostname in `order.log` nell'ordine di esecuzione.
fn order_probe(dir: &Path) -> Vec<String> {
    let log = dir.join("order.log");
    let path = dir.join("order-probe.sh");
    write_exec(
        &path,
        &format!(
            r#"#!/bin/bash
for a in "$@"; do
  case "$a" in --remote-hostname=*) echo "${{a#--remote-hostname=}}" >> "{}";; esac
done
exit 0
"#,
            log.display()
        ),
    );
    vec![path.to_str().unwrap().to_owned()]
}

/// Dorme a lungo, ignorando gli argomenti del lotto.
fn slow_probe(dir: &Path) -> Vec<String> {
    let path = dir.join("slow-probe.sh");
    write_exec(&path, "#!/bin/bash\nexec sleep 30\n");
    vec![path.to_str().unwrap().to_owned()]
}

fn atoms() -> Vec<String> {
    vec!["sys-apps/portage".to_owned()]
}

fn setup() -> (JobManager, BatchManager, PathBuf) {
    let base = unique_dir("base");
    let jobs = JobManager::new(base.join("jobs"), 1);
    let batches = BatchManager::new(jobs.clone(), base.join("batches"));
    (jobs, batches, base)
}

async fn wait_terminal(jobs: &JobManager, id: &str) -> Job {
    for _ in 0..200 {
        let job = jobs.get(id).expect("job never lost");
        if job.status.is_terminal() {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("job {id} did not finish");
}

async fn wait_status(jobs: &JobManager, id: &str, want: Status) {
    for _ in 0..200 {
        if jobs.get(id).expect("job never lost").status == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("job {id} never became {want:?}");
}

async fn wait_batch_status(batches: &BatchManager, id: &str, want: BatchStatus) {
    for _ in 0..200 {
        if batches.status(id) == Some(want) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("batch {id} never became {want:?}");
}

#[tokio::test]
async fn one_job_per_client_in_order() {
    let (jobs, batches, base) = setup();
    let program = order_probe(&base);
    let clients = vec![
        client_named("c-01"),
        client_named("c-02"),
        client_named("c-03"),
    ];
    let batch = batches
        .start("install", &program, &clients, &atoms(), false, false)
        .expect("batch starts");
    assert_eq!(batch.items.len(), 3, "un job per client");
    let names: Vec<_> = batch.items.iter().map(|i| i.client.as_str()).collect();
    assert_eq!(names, ["c-01", "c-02", "c-03"], "ordine dei client");
    for item in &batch.items {
        wait_terminal(&jobs, &item.job_id).await;
    }
    let log = std::fs::read_to_string(base.join("order.log")).expect("order log");
    let lines: Vec<_> = log.lines().collect();
    assert_eq!(
        lines,
        ["c-01.example.lan", "c-02.example.lan", "c-03.example.lan"],
        "esecuzione in sequenza"
    );
}

#[tokio::test]
async fn jobs_carry_batch_id_and_target_host() {
    let (jobs, batches, base) = setup();
    let program = fail_probe(&base);
    let clients = vec![client_named("alpha-01"), client_named("beta-01")];
    let batch = batches
        .start("install", &program, &clients, &atoms(), true, false)
        .expect("batch starts");
    assert_eq!(batch.items.len(), 2);
    for item in &batch.items {
        let job = jobs.get(&item.job_id).expect("job exists");
        assert_eq!(job.batch_id.as_deref(), Some(batch.id.as_str()));
        assert_eq!(job.target_host.as_deref(), Some(item.client.as_str()));
        assert!(
            job.argv.iter().any(|a| a.starts_with("--remote-hostname=")),
            "argv col proprio host: {:?}",
            job.argv
        );
    }
    // Ogni client ha il proprio `etc-portage`, quindi argv diversi.
    let a = jobs.get(&batch.items[0].job_id).unwrap();
    let b = jobs.get(&batch.items[1].job_id).unwrap();
    assert_ne!(a.argv, b.argv, "argv per host");
    assert!(a.argv.iter().any(|x| x.contains("alpha-01")));
    assert!(b.argv.iter().any(|x| x.contains("beta-01")));
    for item in &batch.items {
        wait_terminal(&jobs, &item.job_id).await;
    }
}

#[tokio::test]
async fn failure_does_not_stop_the_rest_by_default() {
    let (jobs, batches, base) = setup();
    let program = fail_probe(&base);
    let clients = vec![client_named("fail-01"), client_named("ok-01")];
    let batch = batches
        .start("install", &program, &clients, &atoms(), false, false)
        .expect("batch starts");
    assert!(!batch.stop_on_error, "default spento");
    let first = wait_terminal(&jobs, &batch.items[0].job_id).await;
    assert_eq!(first.status, Status::Failed, "il primo fallisce");
    let second = wait_terminal(&jobs, &batch.items[1].job_id).await;
    assert_eq!(
        second.status,
        Status::Done,
        "senza stop_on_error il secondo corre ancora"
    );
}

#[tokio::test]
async fn failure_cancels_queued_when_stop_on_error() {
    let (jobs, batches, base) = setup();
    let program = fail_probe(&base);
    let clients = vec![client_named("fail-01"), client_named("ok-01")];
    let batch = batches
        .start("install", &program, &clients, &atoms(), false, true)
        .expect("batch starts");
    assert!(batch.stop_on_error);
    let first = wait_terminal(&jobs, &batch.items[0].job_id).await;
    assert_eq!(first.status, Status::Failed);
    let second = wait_terminal(&jobs, &batch.items[1].job_id).await;
    assert_eq!(
        second.status,
        Status::Cancelled,
        "il Queued dello stesso lotto viene annullato"
    );
}

#[tokio::test]
async fn stop_on_error_only_affects_its_own_batch() {
    let (jobs, batches, base) = setup();
    let program = fail_probe(&base);
    let batch_a = batches
        .start(
            "install",
            &program,
            &[client_named("fail-01"), client_named("ok-a2")],
            &atoms(),
            false,
            true,
        )
        .expect("batch A starts");
    let batch_b = batches
        .start(
            "install",
            &program,
            &[client_named("ok-b1")],
            &atoms(),
            false,
            false,
        )
        .expect("batch B starts");
    let a1 = wait_terminal(&jobs, &batch_a.items[0].job_id).await;
    assert_eq!(a1.status, Status::Failed);
    let a2 = wait_terminal(&jobs, &batch_a.items[1].job_id).await;
    assert_eq!(a2.status, Status::Cancelled, "lotto A fermato");
    let b1 = wait_terminal(&jobs, &batch_b.items[0].job_id).await;
    assert_eq!(
        b1.status,
        Status::Done,
        "il lotto B non viene toccato dal lotto A"
    );
}

#[tokio::test]
async fn cancel_batch_cancels_only_queued() {
    let (jobs, batches, base) = setup();
    let program = slow_probe(&base);
    let batch = batches
        .start(
            "install",
            &program,
            &[client_named("slow-01"), client_named("slow-02")],
            &atoms(),
            false,
            false,
        )
        .expect("batch starts");
    wait_status(&jobs, &batch.items[0].job_id, Status::Running).await;
    assert_eq!(
        jobs.get(&batch.items[1].job_id).unwrap().status,
        Status::Queued
    );
    let outside = jobs.create("install", vec!["echo".to_owned(), "outside".to_owned()]);
    assert!(batches.cancel_batch(&batch.id), "lotto noto");
    // Il Queued del lotto viene annullato subito, quello fuori no.
    wait_status(&jobs, &batch.items[1].job_id, Status::Cancelled).await;
    assert_eq!(
        jobs.get(&outside).unwrap().status,
        Status::Queued,
        "il job fuori dal lotto resta in coda"
    );
    // Il Running segue SIGINT e si annulla; poi tocca al job esterno.
    let first = wait_terminal(&jobs, &batch.items[0].job_id).await;
    assert_eq!(first.status, Status::Cancelled);
    assert!(!batches.cancel_batch("01UNKNOWN-BATCH"), "sconosciuto");
    let done = wait_terminal(&jobs, &outside).await;
    assert_eq!(done.status, Status::Done);
}

#[tokio::test]
async fn batch_file_written_atomically() {
    let (jobs, batches, base) = setup();
    let program = fail_probe(&base);
    let batch = batches
        .start(
            "install",
            &program,
            &[client_named("atom-01")],
            &atoms(),
            false,
            false,
        )
        .expect("batch starts");
    let file = base.join("batches").join(format!("{}.json", batch.id));
    assert!(file.is_file(), "il file del lotto esiste");
    let leftovers: Vec<_> = std::fs::read_dir(base.join("batches"))
        .expect("read batches")
        .flatten()
        .filter(|e| {
            e.path()
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x == "tmp")
        })
        .collect();
    assert!(leftovers.is_empty(), "nessun .tmp residuo: {leftovers:?}");
    let raw = std::fs::read_to_string(&file).expect("batch on disk");
    assert!(raw.contains(&batch.items[0].job_id), "il job e` su disco");
    let back: serde_json::Value = serde_json::from_str(&raw).expect("JSON valido");
    assert_eq!(back["id"], batch.id.as_str());
    for item in &batch.items {
        wait_terminal(&jobs, &item.job_id).await;
    }
}

#[tokio::test]
async fn batch_status_is_derived_from_jobs() {
    let (jobs, batches, base) = setup();
    // Completato.
    let ok = batches
        .start(
            "install",
            &fail_probe(&base),
            &[client_named("ok-01")],
            &atoms(),
            false,
            false,
        )
        .expect("ok batch");
    wait_batch_status(&batches, &ok.id, BatchStatus::Running).await;
    wait_terminal(&jobs, &ok.items[0].job_id).await;
    assert_eq!(batches.status(&ok.id), Some(BatchStatus::Done));
    // Fallito (senza fermare gli altri, ma qui resta solo il fallimento).
    let bad = batches
        .start(
            "install",
            &fail_probe(&base),
            &[client_named("fail-01")],
            &atoms(),
            false,
            false,
        )
        .expect("bad batch");
    wait_terminal(&jobs, &bad.items[0].job_id).await;
    assert_eq!(batches.status(&bad.id), Some(BatchStatus::Failed));
    // Annullato.
    let slow = batches
        .start(
            "install",
            &slow_probe(&base),
            &[client_named("slow-01"), client_named("slow-02")],
            &atoms(),
            false,
            false,
        )
        .expect("slow batch");
    wait_status(&jobs, &slow.items[0].job_id, Status::Running).await;
    assert_eq!(batches.status(&slow.id), Some(BatchStatus::Running));
    assert!(batches.cancel_batch(&slow.id));
    for item in &slow.items {
        wait_terminal(&jobs, &item.job_id).await;
    }
    assert_eq!(batches.status(&slow.id), Some(BatchStatus::Cancelled));
    assert_eq!(batches.status("01UNKNOWN"), None);
}

#[tokio::test]
async fn unknown_jobs_after_restart_mark_batch_interrupted() {
    let (_jobs, batches, base) = setup();
    let program = fail_probe(&base);
    let batch = batches
        .start(
            "install",
            &program,
            &[client_named("gone-01"), client_named("gone-02")],
            &atoms(),
            false,
            false,
        )
        .expect("batch starts");
    // Simula il riavvio: nuovo JobManager vuoto, stessa directory lotti.
    let fresh_jobs = JobManager::new(base.join("jobs-restart"), 1);
    let again = BatchManager::new(fresh_jobs, base.join("batches"));
    let loaded = again.get(&batch.id).expect("il lotto si rilegge");
    assert_eq!(loaded.items.len(), 2, "gli host restano elencati");
    assert_eq!(
        again.status(&batch.id),
        Some(BatchStatus::Interrupted),
        "job sconosciuti dopo il riavvio"
    );
}

#[tokio::test]
async fn start_rejects_empty_clients_and_atoms() {
    let (jobs, batches, base) = setup();
    let program = fail_probe(&base);
    let no_clients = batches.start("install", &program, &[], &atoms(), false, false);
    assert_eq!(
        no_clients.unwrap_err(),
        "no clients in batch",
        "lotto senza client rifiutato"
    );
    let no_atoms = batches.start(
        "install",
        &program,
        &[client_named("ok-01")],
        &[],
        false,
        false,
    );
    assert_eq!(
        no_atoms.unwrap_err(),
        "no atoms in batch",
        "lotto senza atomi rifiutato"
    );
    assert!(batches.list().is_empty(), "nessun lotto registrato");
    assert!(jobs.list().is_empty(), "nessun job creato");
}

#[tokio::test]
async fn save_failure_rolls_back_created_jobs() {
    let base = unique_dir("save-fails");
    let jobs = JobManager::new(base.join("jobs"), 1);
    // Un file dove dovrebbe stare la directory dei lotti: il salvataggio
    // fallisce sempre e il lotto deve sparire dalla mappa.
    let blocked = base.join("batches-blocked");
    std::fs::write(&blocked, "not a dir").expect("block the dir");
    let batches = BatchManager::new(jobs.clone(), blocked);
    let program = slow_probe(&base);
    let failed = batches.start(
        "install",
        &program,
        &[client_named("slow-01"), client_named("slow-02")],
        &atoms(),
        false,
        false,
    );
    let why = failed.unwrap_err();
    assert!(why.contains("cannot create"), "salvataggio fallito: {why}");
    assert!(
        batches.list().is_empty(),
        "il lotto non resta nella mappa dopo il rollback"
    );
    let created = jobs.list();
    assert_eq!(created.len(), 2, "i job erano gia` stati creati");
    for job in &created {
        let done = wait_terminal(&jobs, &job.id).await;
        assert_eq!(
            done.status,
            Status::Cancelled,
            "il rollback annulla i job creati"
        );
    }
}

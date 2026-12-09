//! Scheduler per agent (S42): una coda per agent con un solo job `Running`
//! per agent, i job senza agent sotto `max_jobs`, code indipendenti.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ponte_daemon::agent::AgentLink;
use ponte_daemon::config::AgentConfig;
use ponte_daemon::jobs::{Job, JobManager, Status};
use portuale_agent_proto::{
    JobId, JobInfo, JobState, LogResponse, Request, Response, decode_json, encode_json, read_frame,
    write_frame,
};

const OUTPUT: &[u8] = b"line1\nline2\n";

/// Fake agent copiato da `tests/jobs_agent.rs`: resta `Running` finché
/// `block` è acceso (l'argv `block` lo accende, il test lo spegne).
struct Fake {
    runs: AtomicUsize,
    gets: AtomicUsize,
    cancels: AtomicUsize,
    block: Mutex<bool>,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            runs: AtomicUsize::new(0),
            gets: AtomicUsize::new(0),
            cancels: AtomicUsize::new(0),
            block: Mutex::new(false),
        }
    }
}

fn info(state: JobState, exit: Option<i32>) -> JobInfo {
    JobInfo {
        job: JobId::new("j1"),
        state,
        argv: vec![],
        user_extra: None,
        cols: 160,
        rows: 48,
        created_at_ms: 1,
        started_at_ms: None,
        ended_at_ms: None,
        exit,
        total_lines: 2,
        last_event: None,
    }
}

async fn serve_one(mut s: tokio::net::UnixStream, fake: Arc<Fake>) {
    while let Ok(payload) = read_frame(&mut s).await {
        let reply = match decode_json::<Request>(&payload).unwrap() {
            Request::Run(r) => {
                fake.runs.fetch_add(1, Ordering::SeqCst);
                *fake.block.lock().unwrap() = r.argv.iter().any(|a| a == "block");
                Response::Run {
                    job: JobId::new("j1"),
                }
            }
            Request::Get { .. } => {
                let n = fake.gets.fetch_add(1, Ordering::SeqCst) + 1;
                let cancelled = fake.cancels.load(Ordering::SeqCst) > 0;
                let blocked = *fake.block.lock().unwrap();
                Response::Get {
                    job: if cancelled {
                        info(JobState::Failed, Some(130))
                    } else if blocked || n < 3 {
                        info(JobState::Running, None)
                    } else {
                        info(JobState::Done, Some(0))
                    },
                }
            }
            Request::Log(l) => {
                let from = usize::try_from(l.from_byte).unwrap().min(OUTPUT.len());
                Response::Log(LogResponse {
                    from_byte: l.from_byte,
                    total_bytes: OUTPUT.len() as u64,
                    data: OUTPUT[from..].to_vec(),
                })
            }
            Request::Cancel { job } => {
                fake.cancels.fetch_add(1, Ordering::SeqCst);
                Response::Cancel {
                    job,
                    state: JobState::Running,
                }
            }
            Request::SubscribeEvents { .. } => Response::SubscribeEvents,
            Request::List => Response::List { jobs: vec![] },
            _ => Response::SubscribeEvents,
        };
        let bytes = encode_json(&reply).unwrap();
        if write_frame(&mut s, &bytes).await.is_err() {
            return;
        }
    }
}

fn scratch(tag: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ponte-jobs-parallel-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn registry_with(tag: &str, entries: &[(&str, &str)]) -> (JobManager, PathBuf, Vec<Arc<Fake>>) {
    let dir = scratch(tag);
    let mut by_name = std::collections::HashMap::new();
    let mut fakes = Vec::new();
    for (name, sock) in entries {
        let fake = Arc::new(Fake::default());
        let sock_path = dir.join(sock);
        let listener = tokio::net::UnixListener::bind(&sock_path).unwrap();
        let served = fake.clone();
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(serve_one(s, served.clone()));
            }
        });
        let link = Arc::new(AgentLink::from_config(&AgentConfig {
            socket: Some(sock_path),
            ..AgentConfig::default()
        }));
        by_name.insert((*name).to_owned(), link);
        fakes.push(fake);
    }
    let manager = JobManager::new(dir.join("jobs"), 1);
    manager.set_agents(ponte_daemon::agent::link::AgentRegistry { by_name });
    (manager, dir, fakes)
}

async fn wait_for(manager: &JobManager, id: &str, done: impl Fn(&Job) -> bool) -> Job {
    for _ in 0..200 {
        let job = manager.get(id).expect("job never lost");
        if done(&job) {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "job {id} never reached the expected state: {:?}",
        manager.get(id)
    );
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(ToString::to_string).collect()
}

fn release(fake: &Arc<Fake>) {
    *fake.block.lock().unwrap() = false;
}

/// Aspetta che il fake abbia ricevuto `n` richieste `Run`: la pompa segna
/// `Running` prima che il worker contatti l'agent, e `release` prima del
/// `Run` sarebbe cancellato dal `Run` stesso (che riaccende `block`).
async fn wait_runs(fake: &Arc<Fake>, n: usize) {
    for _ in 0..200 {
        if fake.runs.load(Ordering::SeqCst) >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("fake never reached {n} runs");
}

#[tokio::test]
async fn two_agents_run_concurrently() {
    let (manager, _dir, fakes) =
        registry_with("two", &[("alpha", "alpha.sock"), ("beta", "beta.sock")]);
    let a = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        None,
        None,
        Some("alpha".to_owned()),
    );
    let b = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        None,
        None,
        Some("beta".to_owned()),
    );
    wait_for(&manager, &a, |j| j.status == Status::Running).await;
    wait_for(&manager, &b, |j| j.status == Status::Running).await;
    // Entrambi `Running` insieme: con un solo contatore globale il secondo
    // resterebbe `Queued` dietro al primo. Si aspetta il `Run`: la pompa
    // segna `Running` prima che il worker contatti l'agent.
    wait_runs(&fakes[0], 1).await;
    wait_runs(&fakes[1], 1).await;
    assert_eq!(manager.get(&a).unwrap().status, Status::Running);
    assert_eq!(manager.get(&b).unwrap().status, Status::Running);
    assert_eq!(fakes[0].runs.load(Ordering::SeqCst), 1);
    assert_eq!(fakes[1].runs.load(Ordering::SeqCst), 1);
    release(&fakes[0]);
    release(&fakes[1]);
    assert_eq!(
        wait_for(&manager, &a, |j| j.status.is_terminal())
            .await
            .status,
        Status::Done
    );
    assert_eq!(
        wait_for(&manager, &b, |j| j.status.is_terminal())
            .await
            .status,
        Status::Done
    );
}

#[tokio::test]
async fn same_agent_runs_in_sequence() {
    let (manager, _dir, fakes) =
        registry_with("seq", &[("alpha", "alpha.sock"), ("beta", "beta.sock")]);
    let first = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        None,
        None,
        Some("alpha".to_owned()),
    );
    wait_for(&manager, &first, |j| j.status == Status::Running).await;
    wait_runs(&fakes[0], 1).await;
    let second = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "-p", "@world"]),
        None,
        None,
        Some("alpha".to_owned()),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Lo stesso agent esegue un solo job alla volta.
    assert_eq!(manager.get(&first).unwrap().status, Status::Running);
    assert_eq!(
        manager.get(&second).unwrap().status,
        Status::Queued,
        "second waits behind the first on the same agent"
    );
    assert_eq!(
        fakes[0].runs.load(Ordering::SeqCst),
        1,
        "the queued job never reached the agent"
    );
    release(&fakes[0]);
    assert_eq!(
        wait_for(&manager, &first, |j| j.status.is_terminal())
            .await
            .status,
        Status::Done
    );
    assert_eq!(
        wait_for(&manager, &second, |j| j.status.is_terminal())
            .await
            .status,
        Status::Done
    );
    assert_eq!(fakes[0].runs.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn local_jobs_still_limited_by_max_jobs() {
    let dir = scratch("local");
    let manager = JobManager::new(dir.join("jobs"), 1);
    let first = manager.create("update", argv(&["sleep", "30"]));
    wait_for(&manager, &first, |j| j.status == Status::Running).await;
    let second = manager.create("install", argv(&["echo", "second-local"]));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(manager.get(&first).unwrap().status, Status::Running);
    assert_eq!(
        manager.get(&second).unwrap().status,
        Status::Queued,
        "local jobs stay single-flight under max_jobs = 1"
    );
    assert!(manager.cancel(&first));
    assert_eq!(
        wait_for(&manager, &first, |j| j.status.is_terminal())
            .await
            .status,
        Status::Cancelled
    );
    let done = wait_for(&manager, &second, |j| j.status.is_terminal()).await;
    assert_eq!(done.status, Status::Done);
    let log = std::fs::read_to_string(dir.join("jobs").join(format!("{second}.log"))).unwrap();
    assert!(
        log.contains("second-local"),
        "queued job ran after the slot freed"
    );
}

#[tokio::test]
async fn cancel_queued_job_of_busy_agent() {
    let (manager, _dir, fakes) =
        registry_with("cancel", &[("alpha", "alpha.sock"), ("beta", "beta.sock")]);
    let busy = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        None,
        None,
        Some("alpha".to_owned()),
    );
    wait_for(&manager, &busy, |j| j.status == Status::Running).await;
    wait_runs(&fakes[0], 1).await;
    let queued = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "-p", "@world"]),
        None,
        None,
        Some("alpha".to_owned()),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(manager.get(&queued).unwrap().status, Status::Queued);
    // L'altra coda non è bloccata dall'agent occupato.
    let other = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        None,
        None,
        Some("beta".to_owned()),
    );
    wait_for(&manager, &other, |j| j.status == Status::Running).await;
    wait_runs(&fakes[1], 1).await;
    assert_eq!(manager.get(&busy).unwrap().status, Status::Running);
    assert!(manager.cancel(&queued));
    assert_eq!(
        manager.get(&queued).unwrap().status,
        Status::Cancelled,
        "queued jobs cancel without ever starting"
    );
    assert_eq!(
        fakes[0].runs.load(Ordering::SeqCst),
        1,
        "the cancelled job never reached alpha"
    );
    assert_eq!(manager.get(&busy).unwrap().status, Status::Running);
    assert_eq!(manager.get(&other).unwrap().status, Status::Running);
    release(&fakes[0]);
    release(&fakes[1]);
    assert_eq!(
        wait_for(&manager, &busy, |j| j.status.is_terminal())
            .await
            .status,
        Status::Done
    );
    assert_eq!(
        wait_for(&manager, &other, |j| j.status.is_terminal())
            .await
            .status,
        Status::Done
    );
}

#[tokio::test]
async fn finish_of_one_agent_starts_next_of_same_agent_only() {
    let (manager, _dir, fakes) =
        registry_with("next", &[("alpha", "alpha.sock"), ("beta", "beta.sock")]);
    let a1 = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        None,
        None,
        Some("alpha".to_owned()),
    );
    let b1 = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        None,
        None,
        Some("beta".to_owned()),
    );
    wait_for(&manager, &a1, |j| j.status == Status::Running).await;
    wait_for(&manager, &b1, |j| j.status == Status::Running).await;
    wait_runs(&fakes[0], 1).await;
    wait_runs(&fakes[1], 1).await;
    let a2 = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        None,
        None,
        Some("alpha".to_owned()),
    );
    let b2 = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        None,
        None,
        Some("beta".to_owned()),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(manager.get(&a2).unwrap().status, Status::Queued);
    assert_eq!(manager.get(&b2).unwrap().status, Status::Queued);
    // Finisce alpha: parte solo il prossimo di alpha.
    release(&fakes[0]);
    assert_eq!(
        wait_for(&manager, &a1, |j| j.status.is_terminal())
            .await
            .status,
        Status::Done
    );
    wait_for(&manager, &a2, |j| j.status == Status::Running).await;
    wait_runs(&fakes[0], 2).await;
    assert_eq!(
        manager.get(&b2).unwrap().status,
        Status::Queued,
        "beta still runs its first job"
    );
    assert_eq!(manager.get(&b1).unwrap().status, Status::Running);
    assert_eq!(fakes[1].runs.load(Ordering::SeqCst), 1);
    // Finisce beta: parte solo il prossimo di beta, alpha resta dov'è.
    release(&fakes[1]);
    assert_eq!(
        wait_for(&manager, &b1, |j| j.status.is_terminal())
            .await
            .status,
        Status::Done
    );
    wait_for(&manager, &b2, |j| j.status == Status::Running).await;
    wait_runs(&fakes[1], 2).await;
    assert_eq!(manager.get(&a2).unwrap().status, Status::Running);
    release(&fakes[0]);
    release(&fakes[1]);
    assert_eq!(
        wait_for(&manager, &a2, |j| j.status.is_terminal())
            .await
            .status,
        Status::Done
    );
    assert_eq!(
        wait_for(&manager, &b2, |j| j.status.is_terminal())
            .await
            .status,
        Status::Done
    );
}

#[tokio::test]
async fn batch_across_two_agents_runs_in_parallel_within_each_agent_sequential() {
    let (manager, _dir, fakes) =
        registry_with("batch", &[("alpha", "alpha.sock"), ("beta", "beta.sock")]);
    let batch = "01BATCHPARALLEL";
    let a1 = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        Some("host-a1".to_owned()),
        Some(batch.to_owned()),
        Some("alpha".to_owned()),
    );
    let b1 = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        Some("host-b1".to_owned()),
        Some(batch.to_owned()),
        Some("beta".to_owned()),
    );
    let a2 = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        Some("host-a2".to_owned()),
        Some(batch.to_owned()),
        Some("alpha".to_owned()),
    );
    let b2 = manager.create_remote_with_agent(
        "update",
        argv(&["/usr/bin/portuale", "emerge", "block"]),
        Some("host-b2".to_owned()),
        Some(batch.to_owned()),
        Some("beta".to_owned()),
    );
    wait_for(&manager, &a1, |j| j.status == Status::Running).await;
    wait_for(&manager, &b1, |j| j.status == Status::Running).await;
    wait_runs(&fakes[0], 1).await;
    wait_runs(&fakes[1], 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(manager.get(&a2).unwrap().status, Status::Queued);
    assert_eq!(manager.get(&b2).unwrap().status, Status::Queued);
    // Ogni job porta il lotto, l'host e l'agent.
    for (id, host, agent) in [
        (&a1, "host-a1", "alpha"),
        (&a2, "host-a2", "alpha"),
        (&b1, "host-b1", "beta"),
        (&b2, "host-b2", "beta"),
    ] {
        let job = manager.get(id).unwrap();
        assert_eq!(job.batch_id.as_deref(), Some(batch), "{id}");
        assert_eq!(job.target_host.as_deref(), Some(host), "{id}");
        assert_eq!(job.agent.as_deref(), Some(agent), "{id}");
    }
    release(&fakes[0]);
    assert_eq!(
        wait_for(&manager, &a1, |j| j.status.is_terminal())
            .await
            .status,
        Status::Done
    );
    wait_for(&manager, &a2, |j| j.status == Status::Running).await;
    wait_runs(&fakes[0], 2).await;
    assert_eq!(
        manager.get(&b2).unwrap().status,
        Status::Queued,
        "within beta the second job still waits"
    );
    release(&fakes[1]);
    assert_eq!(
        wait_for(&manager, &b1, |j| j.status.is_terminal())
            .await
            .status,
        Status::Done
    );
    wait_for(&manager, &b2, |j| j.status == Status::Running).await;
    wait_runs(&fakes[1], 2).await;
    release(&fakes[0]);
    release(&fakes[1]);
    for id in [&a2, &b2] {
        assert_eq!(
            wait_for(&manager, id, |j| j.status.is_terminal())
                .await
                .status,
            Status::Done,
            "{id}"
        );
    }
}

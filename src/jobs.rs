//! Async write path: in-memory `JobManager` with a single-flight FIFO queue.
//!
//! The daemon crashes lose jobs (accepted per spec §5: only memory plus
//! log files, no SQLite). Every spawn uses `tokio::process::Command` with
//! a vectorized argv and no shell; stdout and stderr both append to
//! `$JOB_DIR/<id>.log`. Cancel is cooperative: a oneshot signal makes the
//! worker send SIGINT (^C) to the child and wait for it to exit, with no
//! time limit (portuale #980: the package being merged is completed
//! first). Until then the job stays `Running` with `cancelling` set; the
//! final status is decided only when the process exits. Retry is client-side: a
//! new `POST` with the same body, reusing the argv pinned in `api.rs`.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;
use ulid::Ulid;

/// Poll interval of the SSE tail in `events.rs` (spec: 500 ms).
pub const SSE_POLL_MS: u64 = 500;

/// Lifecycle of one write operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl Status {
    /// Terminal states never change again.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

/// One write operation: `GET /api/v1/jobs*` serves this shape.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Job {
    pub id: String,
    pub kind: String,
    pub argv: Vec<String>,
    /// Indices into `argv` of the tokens typed in the free-text "Argomenti
    /// extra" field (same meaning as portuale's `RunRequest.user_extra`).
    /// `None`: no free-text tokens, or unknown (job files written before
    /// the field existed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_extra: Option<Vec<usize>>,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Why the job could not start (log not writable, program missing):
    /// kept here because the log itself may be what failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_at: u64,
    /// Epoch seconds of the first cancel of a running job. Absent in job
    /// files written before the field existed.
    #[serde(default)]
    pub cancel_requested_at: Option<u64>,
    /// A cancel was requested and the process has not exited yet (the
    /// status is still `running`). Cleared when the job settles.
    #[serde(default)]
    pub cancelling: bool,
}

/// Internal record: the served snapshot plus the cancel signal for a
/// running worker. The `tokio::process::Child` itself stays owned by the
/// worker task (waiting and killing both need `&mut`), so cancel goes
/// through `cancel_tx` and the `cancel_requested` flag instead of a
/// shared child handle.
struct Record {
    job: Job,
    cancel_tx: Option<oneshot::Sender<()>>,
    cancel_requested: bool,
    /// Insertion order: `created_at` has 1 s resolution and ULIDs are
    /// time-plus-random, so neither orders same-second jobs; the
    /// sequence does (FIFO).
    seq: u64,
}

struct Inner {
    jobs: HashMap<String, Record>,
    queue: VecDeque<String>,
    running: usize,
    max_jobs: usize,
    next_seq: u64,
}

/// Single-flight (`max_jobs = 1`) FIFO queue of write operations.
#[derive(Clone)]
pub struct JobManager {
    inner: std::sync::Arc<std::sync::Mutex<Inner>>,
    job_dir: PathBuf,
    on_finish: std::sync::Arc<std::sync::Mutex<Option<FinishHook>>>,
    /// Where write jobs run: the agent when it is configured, else here.
    agent: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<crate::agent::AgentLink>>>>,
}

/// Called whenever a job reaches a terminal state.
type FinishHook = std::sync::Arc<dyn Fn() + Send + Sync>;

impl std::fmt::Debug for JobManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobManager")
            .field("job_dir", &self.job_dir)
            .finish_non_exhaustive()
    }
}

impl JobManager {
    /// `max_jobs` below 1 is clamped to 1 (spec default: single-flight).
    pub fn new(job_dir: impl Into<PathBuf>, max_jobs: usize) -> Self {
        Self {
            inner: std::sync::Arc::new(std::sync::Mutex::new(Inner {
                jobs: HashMap::new(),
                queue: VecDeque::new(),
                running: 0,
                max_jobs: max_jobs.max(1),
                next_seq: 0,
            })),
            job_dir: job_dir.into(),
            on_finish: std::sync::Arc::new(std::sync::Mutex::new(None)),
            agent: std::sync::Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Run write jobs on the agent behind `link` when it is configured
    /// (read-only `tool` jobs and local file edits stay here).
    pub fn set_agent(&self, link: std::sync::Arc<crate::agent::AgentLink>) {
        *self.agent.lock().expect("agent lock") = Some(link);
    }

    /// Run `hook` each time a job finishes (done, failed or cancelled):
    /// the daemon uses it to invalidate the read cache (backlog P17).
    pub fn set_on_finish(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self.on_finish.lock().expect("hook lock") = Some(std::sync::Arc::new(hook));
    }

    /// A write job is running or waiting to run (the eager cache refresh
    /// stays off meanwhile, backlog P23).
    pub fn is_active(&self) -> bool {
        let inner = self.inner.lock().expect("jobs lock");
        inner.running > 0 || !inner.queue.is_empty()
    }

    pub(crate) fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    /// Enqueue a write operation; returns the stable id (`202 {job_id}`).
    /// The pump starts it immediately when a slot is free, else FIFO.
    pub fn create(&self, kind: impl Into<String>, argv: Vec<String>) -> String {
        self.create_with_extra(kind, argv, None)
    }

    /// Like `create`, recording which `argv` indices came from free text.
    pub fn create_with_extra(
        &self,
        kind: impl Into<String>,
        argv: Vec<String>,
        user_extra: Option<Vec<usize>>,
    ) -> String {
        let id = Ulid::new().to_string();
        {
            let mut inner = self.inner.lock().expect("jobs lock");
            let seq = inner.next_seq;
            inner.next_seq += 1;
            inner.jobs.insert(
                id.clone(),
                Record {
                    job: Job {
                        id: id.clone(),
                        kind: kind.into(),
                        argv,
                        user_extra,
                        status: Status::Queued,
                        exit_code: None,
                        error: None,
                        created_at: Self::now_secs(),
                        cancel_requested_at: None,
                        cancelling: false,
                    },
                    cancel_tx: None,
                    cancel_requested: false,
                    seq,
                },
            );
            inner.queue.push_back(id.clone());
        }
        self.pump();
        id
    }

    /// Record an already-finished operation (synchronous config-file
    /// edits): `Done` with exit 0 and an empty log, still served as `202`.
    pub fn create_done(&self, kind: impl Into<String>, argv: Vec<String>) -> String {
        let id = Ulid::new().to_string();
        let path = self.log_path_for(&id);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, "");
        let mut inner = self.inner.lock().expect("jobs lock");
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner.jobs.insert(
            id.clone(),
            Record {
                job: Job {
                    id: id.clone(),
                    kind: kind.into(),
                    argv,
                    user_extra: None,
                    status: Status::Done,
                    exit_code: Some(0),
                    error: None,
                    created_at: Self::now_secs(),
                    cancel_requested_at: None,
                    cancelling: false,
                },
                cancel_tx: None,
                cancel_requested: false,
                seq,
            },
        );
        id
    }

    /// Cancel a queued or running job. Queued jobs never start; running
    /// workers observe the signal, kill the child, and land on
    /// `Cancelled`. Returns false for unknown or already-terminal ids.
    /// A running job stays `Running` (with `cancelling`) until its process
    /// really exits; a repeated cancel changes nothing.
    pub fn cancel(&self, id: &str) -> bool {
        let mut inner = self.inner.lock().expect("jobs lock");
        let Some(record) = inner.jobs.get_mut(id) else {
            return false;
        };
        match record.job.status {
            Status::Queued => {
                record.job.status = Status::Cancelled;
                record.cancel_requested = true;
                inner.queue.retain(|queued| queued != id);
                true
            }
            Status::Running => {
                record.cancel_requested = true;
                if record.job.cancel_requested_at.is_none() {
                    record.job.cancel_requested_at = Some(Self::now_secs());
                    record.job.cancelling = true;
                }
                if let Some(tx) = record.cancel_tx.take() {
                    let _ = tx.send(());
                }
                true
            }
            Status::Done | Status::Failed | Status::Cancelled => false,
        }
    }

    /// Snapshot of one job, if it was never lost (cancel never drops jobs).
    pub fn get(&self, id: &str) -> Option<Job> {
        self.inner
            .lock()
            .expect("jobs lock")
            .jobs
            .get(id)
            .map(|record| record.job.clone())
    }

    /// All jobs, oldest first (insertion sequence: FIFO).
    pub fn list(&self) -> Vec<Job> {
        let inner = self.inner.lock().expect("jobs lock");
        let mut records: Vec<&Record> = inner.jobs.values().collect();
        records.sort_by_key(|r| r.seq);
        records.iter().map(|r| r.job.clone()).collect()
    }

    /// Log file for a known job only; unknown ids yield `None` so raw
    /// user input can never become a path (the id itself is a ULID).
    pub fn log_path(&self, id: &str) -> Option<PathBuf> {
        let inner = self.inner.lock().expect("jobs lock");
        inner.jobs.contains_key(id).then(|| self.log_path_for(id))
    }

    fn log_path_for(&self, id: &str) -> PathBuf {
        self.job_dir.join(format!("{id}.log"))
    }

    /// Start queued jobs while slots are free (single-flight by default).
    fn pump(&self) {
        loop {
            let (id, cancel_rx) = {
                let mut inner = self.inner.lock().expect("jobs lock");
                if inner.running >= inner.max_jobs {
                    return;
                }
                let Some(id) = inner.queue.pop_front() else {
                    return;
                };
                let Some(record) = inner.jobs.get_mut(&id) else {
                    continue;
                };
                // A cancel that landed between `create` and this pop leaves
                // the record `Cancelled`: never start it, never count it.
                if record.cancel_requested || record.job.status != Status::Queued {
                    continue;
                }
                record.job.status = Status::Running;
                let (tx, rx) = oneshot::channel();
                record.cancel_tx = Some(tx);
                inner.running += 1;
                (id, rx)
            };
            let owned = self.clone();
            tokio::spawn(async move {
                owned.run_job(id, cancel_rx).await;
            });
        }
    }

    /// Worker: spawn vectorized (no shell), append both streams to the
    /// log, then settle on Done/Failed/Cancelled and pump the next job.
    async fn run_job(&self, id: String, cancel_rx: oneshot::Receiver<()>) {
        // A cancel that landed after the pump pop but before this task ran
        // must not spawn: settle back to `Cancelled` and free the slot.
        {
            let mut inner = self.inner.lock().expect("jobs lock");
            if inner.jobs.get(&id).is_some_and(|r| r.cancel_requested) {
                if let Some(record) = inner.jobs.get_mut(&id) {
                    record.job.status = Status::Cancelled;
                    record.job.cancelling = false;
                    record.cancel_tx = None;
                }
                inner.running = inner.running.saturating_sub(1);
                drop(inner);
                self.pump();
                return;
            }
        }
        let (argv, log_path, kind, user_extra) = {
            let inner = self.inner.lock().expect("jobs lock");
            let job = &inner.jobs.get(&id).expect("pumped job exists").job;
            (
                job.argv.clone(),
                self.log_path_for(&id),
                job.kind.clone(),
                job.user_extra.clone(),
            )
        };
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let link = self.agent.lock().expect("agent lock").clone();
        if kind != "tool"
            && let Some(link) = link
            && !matches!(link.route(), Ok(None))
        {
            self.run_job_on_agent(&id, &link, argv, user_extra, log_path, cancel_rx)
                .await;
            return;
        }
        // Truncate: one log per job id, ids are unique per creation.
        let log_open = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&log_path);
        let spawn_result: Result<tokio::process::Child, String> = match log_open {
            Ok(_) => match argv.split_first() {
                // Vectorized argv, never a shell: `argv[0]` is the program.
                Some((program, args)) => tokio::process::Command::new(program)
                    .args(args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|e| e.to_string()),
                None => Err("empty argv: no program to run".to_owned()),
            },
            Err(e) => Err(format!("cannot open log {}: {e}", log_path.display())),
        };
        let mut child = match spawn_result {
            Ok(child) => child,
            Err(cause) => {
                eprintln!("ponte: job {id} could not start: {cause}");
                let _ = std::fs::write(&log_path, format!("ponte: spawn failed: {cause}\n"));
                if let Some(r) = self.inner.lock().expect("jobs lock").jobs.get_mut(&id) {
                    r.job.error = Some(cause);
                }
                self.settle(&id, Status::Failed, None);
                return;
            }
        };
        // Both streams append to the same log via separate handles; a
        // chatty child on one stream cannot deadlock the other because
        // each drains in its own task (same pattern as `cli::run_read`).
        let mut out_pipe = child.stdout.take();
        let mut err_pipe = child.stderr.take();
        let out_task = tokio::spawn(async move {
            let Ok(mut file) = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .await
            else {
                return;
            };
            if let Some(pipe) = out_pipe.as_mut() {
                let _ = tokio::io::copy(pipe, &mut file).await;
            }
            let _ = file.flush().await;
        });
        let err_path = self.log_path_for(&id);
        let err_task = tokio::spawn(async move {
            let Ok(mut file) = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&err_path)
                .await
            else {
                return;
            };
            if let Some(pipe) = err_pipe.as_mut() {
                let _ = tokio::io::copy(pipe, &mut file).await;
            }
            let _ = file.flush().await;
        });
        enum End {
            Exited(std::io::Result<std::process::ExitStatus>),
            Cancelled,
        }
        let end = tokio::select! {
            status = child.wait() => End::Exited(status),
            _ = cancel_rx => End::Cancelled,
        };
        let cancelled_by_signal = matches!(end, End::Cancelled);
        if cancelled_by_signal {
            // Graceful ^C, then wait without a time limit: the job stays
            // `Running` + `cancelling` until the process really exits.
            if let Some(pid) = child.id().and_then(|p| libc::pid_t::try_from(p).ok()) {
                // SAFETY: plain signal to our own, still unreaped child.
                unsafe {
                    libc::kill(pid, libc::SIGINT);
                }
            }
            let _ = child.wait().await;
        }
        let exit = match end {
            End::Exited(Ok(status)) => Some(status.code().unwrap_or(-1)),
            End::Exited(Err(_)) => None,
            End::Cancelled => None,
        };
        let _ = out_task.await;
        let _ = err_task.await;
        let cancelled = cancelled_by_signal
            || self
                .inner
                .lock()
                .expect("jobs lock")
                .jobs
                .get(&id)
                .is_some_and(|r| r.cancel_requested);
        if cancelled {
            self.settle(&id, Status::Cancelled, None);
        } else if exit == Some(0) || verdict_exit_is_ok(&argv, exit) {
            self.settle(&id, Status::Done, exit);
        } else {
            self.settle(&id, Status::Failed, exit);
        }
    }

    /// Worker for a job that runs on the agent: the output is mirrored into
    /// the job's log file, `cancel` becomes one `^C` on the agent (no kill,
    /// no time limit), and the final state is the agent's.
    async fn run_job_on_agent(
        &self,
        id: &str,
        link: &crate::agent::AgentLink,
        argv: Vec<String>,
        user_extra: Option<Vec<usize>>,
        log_path: PathBuf,
        cancel_rx: oneshot::Receiver<()>,
    ) {
        use crate::agent::job::{AgentOutcome, run};
        use portuale_agent_proto::JobState;

        // Truncate: one log per job id, as for a local job.
        let outcome = match (std::fs::write(&log_path, b""), link.route()) {
            (Err(e), _) => {
                AgentOutcome::Failed(format!("cannot open log {}: {e}", log_path.display()))
            }
            (Ok(()), Err(why)) => AgentOutcome::Failed(format!("configurazione dell'agent: {why}")),
            (Ok(()), Ok(None)) => unreachable!("routed to the agent only when configured"),
            (Ok(()), Ok(Some(transport))) => {
                run(transport, argv.clone(), user_extra, &log_path, cancel_rx).await
            }
        };
        let cancel_requested = self
            .inner
            .lock()
            .expect("jobs lock")
            .jobs
            .get(id)
            .is_some_and(|r| r.cancel_requested);
        match outcome {
            AgentOutcome::Failed(cause) => {
                eprintln!("ponte: job {id} failed on the agent: {cause}");
                let mut log = std::fs::read(&log_path).unwrap_or_default();
                log.extend_from_slice(format!("ponte: {cause}\n").as_bytes());
                let _ = std::fs::write(&log_path, log);
                if let Some(r) = self.inner.lock().expect("jobs lock").jobs.get_mut(id) {
                    r.job.error = Some(cause);
                }
                self.settle(id, Status::Failed, None);
            }
            AgentOutcome::Finished { state, exit } => {
                if cancel_requested || state == JobState::Cancelled {
                    self.settle(id, Status::Cancelled, None);
                } else if state == JobState::Done || verdict_exit_is_ok(&argv, exit) {
                    self.settle(id, Status::Done, exit);
                } else {
                    self.settle(id, Status::Failed, exit);
                }
            }
        }
    }

    /// Record the terminal state, free the slot, and pump the next job.
    fn settle(&self, id: &str, status: Status, exit_code: Option<i32>) {
        {
            let mut inner = self.inner.lock().expect("jobs lock");
            if let Some(record) = inner.jobs.get_mut(id) {
                record.job.status = status;
                record.job.exit_code = exit_code;
                record.job.cancelling = false;
                record.cancel_tx = None;
            }
            inner.running = inner.running.saturating_sub(1);
        }
        let hook = self.on_finish.lock().expect("hook lock").clone();
        if let Some(hook) = hook {
            hook();
        }
        self.pump();
    }
}

/// `sestante qcheck` exits 1 when it *found* modified files: that is its
/// result, not a failure of the job (exit >= 2 stays a failure).
fn verdict_exit_is_ok(argv: &[String], exit: Option<i32>) -> bool {
    // `qcheck` (files changed) and `revdep-rebuild` (broken libraries
    // found) answer 1 as a verdict; their errors are 2.
    exit == Some(1)
        && argv
            .get(1)
            .is_some_and(|a| a == "qcheck" || a == "revdep-rebuild")
        && argv.first().is_some_and(|p| p.ends_with("sestante"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> (JobManager, PathBuf) {
        let dir: PathBuf = std::env::temp_dir().join(format!(
            "ponte-jobs-unit-{}-{}",
            std::process::id(),
            Ulid::new()
        ));
        std::fs::create_dir_all(&dir).expect("test dir");
        (JobManager::new(dir.clone(), 1), dir)
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    #[tokio::test]
    async fn user_extra_round_trips_and_old_files_load() {
        let (m, _dir) = manager();
        let id = m.create_with_extra("update", s(&["p", "emerge", "--oneshot"]), Some(vec![2]));
        let job = m.get(&id).unwrap();
        let json = serde_json::to_string(&job).unwrap();
        assert!(json.contains("\"user_extra\":[2]"), "{json}");
        let back: Job = serde_json::from_str(&json).unwrap();
        assert_eq!(back.user_extra, Some(vec![2]));

        let plain = m.get(&m.create("sync", s(&["p"]))).unwrap();
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("user_extra"), "{json}");
        let old =
            r#"{"id":"X","kind":"sync","argv":["p"],"status":"done","exit_code":0,"created_at":1}"#;
        let back: Job = serde_json::from_str(old).unwrap();
        assert_eq!(back.user_extra, None);
        assert_eq!(back.status, Status::Done);
    }

    async fn wait_terminal(manager: &JobManager, id: &str) -> Job {
        for _ in 0..100 {
            let job = manager.get(id).expect("job never lost");
            if job.status.is_terminal() {
                return job;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("job {id} never reached a terminal status");
    }

    #[tokio::test]
    async fn echo_job_completes_with_log() {
        // Direct binary, no shell (shell stubs live only in tests/jobs_api.rs).
        let (manager, dir) = manager();
        let id = manager.create("install", s(&["echo", "hello-jobs"]));
        let job = wait_terminal(&manager, &id).await;
        assert_eq!(job.status, Status::Done);
        assert_eq!(job.exit_code, Some(0));
        let log = std::fs::read_to_string(dir.join(format!("{id}.log"))).expect("log file");
        assert!(log.contains("hello-jobs"), "stdout is logged: {log:?}");
    }

    #[tokio::test]
    async fn finish_hook_runs_once_per_finished_job() {
        let (manager, _dir) = manager();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = calls.clone();
        manager.set_on_finish(move || {
            c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let ok = manager.create("t", s(&["true"]));
        wait_terminal(&manager, &ok).await;
        let bad = manager.create("t", s(&["false"]));
        wait_terminal(&manager, &bad).await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn failing_exit_is_failed() {
        let (manager, _) = manager();
        let id = manager.create("remove", s(&["false"]));
        let job = wait_terminal(&manager, &id).await;
        assert_eq!(job.status, Status::Failed);
        assert_eq!(job.exit_code, Some(1));
    }

    #[tokio::test]
    async fn unwritable_log_dir_keeps_the_cause_on_the_job() {
        let dir = std::env::temp_dir().join(format!("ponte-jobs-ro-{}", Ulid::new()));
        std::fs::write(&dir, "a file, not a directory").expect("blocker file");
        let manager = JobManager::new(dir.join("jobs"), 1);
        let id = manager.create("tool", s(&["echo", "x"]));
        let job = wait_terminal(&manager, &id).await;
        let _ = std::fs::remove_file(&dir);
        assert_eq!(job.status, Status::Failed);
        let err = job.error.expect("cause recorded");
        assert!(err.contains("cannot open log"), "{err}");
    }

    #[tokio::test]
    async fn missing_program_keeps_the_cause_on_the_job() {
        let (manager, _) = manager();
        let id = manager.create("tool", s(&["/nonexistent/ponte-test-bin"]));
        let job = wait_terminal(&manager, &id).await;
        assert_eq!(job.status, Status::Failed);
        assert!(job.error.is_some());
    }

    #[test]
    fn qcheck_exit_1_is_a_verdict_not_a_failure() {
        let q = |p: &str| s(&[p, "qcheck", "sys-apps/portage"]);
        assert!(verdict_exit_is_ok(&q("/usr/bin/sestante"), Some(1)));
        assert!(!verdict_exit_is_ok(&q("/usr/bin/sestante"), Some(2)));
        assert!(!verdict_exit_is_ok(&q("/usr/bin/sestante"), Some(0)));
        assert!(!verdict_exit_is_ok(&q("/usr/bin/other"), Some(1)));
        assert!(!verdict_exit_is_ok(&s(&["false"]), Some(1)));
        let r = s(&["/usr/bin/sestante", "revdep-rebuild", "--pretend"]);
        assert!(verdict_exit_is_ok(&r, Some(1)));
        assert!(!verdict_exit_is_ok(&r, Some(2)));
    }

    #[tokio::test]
    async fn cancel_running_job_is_cancelled() {
        let (manager, _) = manager();
        let id = manager.create("install", s(&["sleep", "30"]));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(manager.get(&id).unwrap().status, Status::Running);
        assert!(manager.cancel(&id));
        let job = wait_terminal(&manager, &id).await;
        assert_eq!(job.status, Status::Cancelled);
    }

    #[tokio::test]
    async fn is_active_while_a_job_runs_and_not_after() {
        let (manager, _) = manager();
        assert!(!manager.is_active());
        let id = manager.create("install", s(&["sleep", "30"]));
        assert!(manager.is_active());
        assert!(manager.cancel(&id));
        wait_terminal(&manager, &id).await;
        assert!(!manager.is_active());
    }

    #[tokio::test]
    async fn second_job_waits_fifo_and_queued_cancel_never_runs() {
        let (manager, dir) = manager();
        let first = manager.create("update", s(&["sleep", "30"]));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let second = manager.create("install", s(&["echo", "must-never-run"]));
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        // Single-flight: the second job is still queued behind the first.
        assert_eq!(manager.get(&second).unwrap().status, Status::Queued);
        assert!(manager.cancel(&second));
        assert_eq!(manager.get(&second).unwrap().status, Status::Cancelled);
        assert!(
            !dir.join(format!("{second}.log")).exists(),
            "a queued-cancelled job never spawns, so no log exists"
        );
        // Freeing the first slot settles it as cancelled too.
        assert!(manager.cancel(&first));
        assert_eq!(
            wait_terminal(&manager, &first).await.status,
            Status::Cancelled
        );
    }

    #[tokio::test]
    async fn cancel_unknown_and_terminal_is_false() {
        let (manager, _) = manager();
        assert!(!manager.cancel("01KNOWN-NONEXISTENT"));
        let id = manager.create("sync", s(&["echo", "quick"]));
        assert_eq!(wait_terminal(&manager, &id).await.status, Status::Done);
        assert!(!manager.cancel(&id));
    }

    #[tokio::test]
    async fn list_is_oldest_first() {
        let (manager, _) = manager();
        let a = manager.create("sync", s(&["echo", "a"]));
        let b = manager.create("sync", s(&["echo", "b"]));
        let ids: Vec<String> = manager.list().iter().map(|j| j.id.clone()).collect();
        assert_eq!(ids, vec![a.clone(), b.clone()]);
        wait_terminal(&manager, &a).await;
        wait_terminal(&manager, &b).await;
    }

    #[test]
    fn old_job_files_load_without_cancel_fields() {
        let old = r#"{"id":"X","kind":"k","argv":["a"],"status":"running","created_at":5}"#;
        let job: Job = serde_json::from_str(old).expect("old file loads");
        assert_eq!(job.cancel_requested_at, None);
        assert!(!job.cancelling);
        let v = serde_json::to_value(&job).unwrap();
        assert!(v["cancel_requested_at"].is_null());
        assert_eq!(v["cancelling"], false);
        let new: Job = serde_json::from_value(serde_json::json!({
            "id":"X","kind":"k","argv":[],"status":"running","created_at":5,
            "cancel_requested_at":7,"cancelling":true
        }))
        .unwrap();
        assert_eq!(new.cancel_requested_at, Some(7));
        assert!(new.cancelling);
    }

    /// Stub that ignores SIGINT/SIGTERM for a while (shell only in tests).
    fn stubborn(secs: u32) -> Vec<String> {
        s(&[
            "sh",
            "-c",
            &format!("trap '' INT TERM; sleep {secs}; exit 0"),
        ])
    }

    #[tokio::test]
    async fn cancel_of_stubborn_job_stays_running_then_settles() {
        let (manager, _) = manager();
        let id = manager.create("update", stubborn(2));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(manager.cancel(&id));
        let first = manager.get(&id).unwrap();
        assert_eq!(first.status, Status::Running);
        assert!(first.cancelling);
        let at = first.cancel_requested_at.expect("timestamp set");
        // Idempotent: a second cancel changes nothing.
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        assert!(manager.cancel(&id));
        let again = manager.get(&id).unwrap();
        assert_eq!(again.cancel_requested_at, Some(at));
        assert_eq!(again.status, Status::Running, "still ignoring the signal");
        assert!(again.cancelling);
        let job = wait_terminal(&manager, &id).await;
        assert_eq!(job.status, Status::Cancelled);
        assert!(!job.cancelling);
        assert_eq!(job.cancel_requested_at, Some(at));
    }

    #[tokio::test]
    async fn cancel_of_finished_or_queued_job_sets_no_timestamp() {
        let (manager, _) = manager();
        let done = manager.create("sync", s(&["echo", "x"]));
        wait_terminal(&manager, &done).await;
        assert!(!manager.cancel(&done));
        assert_eq!(manager.get(&done).unwrap().cancel_requested_at, None);
        let first = manager.create("a", s(&["sleep", "30"]));
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let queued = manager.create("b", s(&["echo", "never"]));
        assert!(manager.cancel(&queued));
        let q = manager.get(&queued).unwrap();
        assert_eq!(q.status, Status::Cancelled);
        assert_eq!(q.cancel_requested_at, None);
        assert!(!q.cancelling);
        manager.cancel(&first);
        wait_terminal(&manager, &first).await;
    }
}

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

/// What a job on the agent reports about itself through the event lines
/// portuale writes (`plan`, `pkg_start`, `phase`, `fetch`, `pkg_done`,
/// `prompt`). Only the latest picture is kept, never a history.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct JobProgress {
    /// Packages in the plan, when its `plan` line was seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u32>,
    /// The package being merged (1-based) and how many there are.
    pub n: u32,
    pub of: u32,
    /// The package and its phase right now (`compile`, `install`, ...).
    pub cpv: String,
    pub phase: String,
    /// The download in progress, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch: Option<FetchProgress>,
    /// Packages finished successfully so far.
    pub done: u32,
    /// A question the job waits on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Prompt>,
}

/// A download in progress.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FetchProgress {
    pub file: String,
    pub bytes: u64,
    /// `None` when the size is not known.
    pub total: Option<u64>,
}

/// A question a job asks on its terminal.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Prompt {
    pub id: String,
    pub question: String,
    pub choices: Vec<String>,
}

impl JobProgress {
    /// Fold one event line into the picture. Lines that are not JSON, or are
    /// of a kind this does not follow, change nothing.
    pub fn apply(&mut self, line: &str) {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(line) {
            self.apply_value(&value);
        }
    }

    /// [`Self::apply`] for a line already parsed.
    pub fn apply_value(&mut self, value: &serde_json::Value) {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned()
        };
        let number = |key: &str| {
            value
                .get(key)
                .and_then(serde_json::Value::as_u64)
                .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
        };
        match value.get("ev").and_then(|v| v.as_str()) {
            Some("plan") => {
                self.total = value
                    .get("entries")
                    .and_then(|e| e.as_array())
                    .and_then(|a| u32::try_from(a.len()).ok());
            }
            Some("pkg_start") => {
                self.n = number("n");
                self.of = number("of");
                self.cpv = text("cpv");
                self.phase.clear();
                self.fetch = None;
                self.prompt = None;
            }
            Some("phase") => {
                self.cpv = text("cpv");
                self.phase = text("phase");
                self.prompt = None;
            }
            Some("fetch") => {
                let bytes = value.get("bytes").and_then(serde_json::Value::as_u64);
                self.fetch = bytes.map(|bytes| FetchProgress {
                    file: text("file"),
                    bytes,
                    total: value.get("total").and_then(serde_json::Value::as_u64),
                });
            }
            Some("pkg_done") => {
                if value.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
                    self.done += 1;
                }
                self.fetch = None;
                self.prompt = None;
            }
            Some("prompt") => {
                let choices = value
                    .get("choices")
                    .and_then(|c| c.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|c| c.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                self.prompt = Some(Prompt {
                    id: text("id"),
                    question: text("question"),
                    choices,
                });
            }
            _ => {}
        }
    }
}

/// Where a package of the plan is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PkgState {
    /// In the plan, not started.
    Pending,
    /// Being merged; the phase (`compile`, ...) may still be unknown.
    Running(String),
    Done,
    Failed,
}

/// One package of a job's plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRow {
    pub cpv: String,
    /// `new`, `upgrade`, `downgrade`, `reinstall` (empty when the plan line
    /// was not seen).
    pub outcome: String,
    pub state: PkgState,
    pub duration_ms: Option<u64>,
}

/// One elog message of a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElogMsg {
    pub cpv: String,
    /// Lower-case class: `log`, `info`, `warn`, `error`, `qa`.
    pub level: String,
    pub msg: String,
}

/// What a job on the agent did, package by package, and what it said
/// (elog). Kept apart from [`Job`] because it can be large (a plan of
/// thousands of packages) and the job list is served often.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobDetail {
    pub packages: Vec<PackageRow>,
    pub elog: Vec<ElogMsg>,
    /// Messages dropped because [`MAX_ELOG`] was reached.
    pub elog_dropped: usize,
}

/// Rows and messages kept per job; more are counted, not stored.
pub const MAX_PACKAGES: usize = 5000;
pub const MAX_ELOG: usize = 500;
/// Longest elog message kept, in characters.
const MAX_ELOG_CHARS: usize = 4000;

impl JobDetail {
    fn row(&mut self, cpv: &str) -> Option<&mut PackageRow> {
        if let Some(i) = self.packages.iter().position(|r| r.cpv == cpv) {
            return self.packages.get_mut(i);
        }
        if self.packages.len() >= MAX_PACKAGES || cpv.is_empty() {
            return None;
        }
        self.packages.push(PackageRow {
            cpv: cpv.to_owned(),
            outcome: String::new(),
            state: PkgState::Pending,
            duration_ms: None,
        });
        self.packages.last_mut()
    }

    /// Fold one parsed event line into the picture (same events as
    /// [`JobProgress`], plus `elog`).
    pub fn apply_value(&mut self, value: &serde_json::Value) {
        let text = |key: &str| value.get(key).and_then(|v| v.as_str()).unwrap_or("");
        match value.get("ev").and_then(|v| v.as_str()) {
            Some("plan") => {
                let entries = value.get("entries").and_then(|e| e.as_array());
                for entry in entries.into_iter().flatten() {
                    let field = |k: &str| entry.get(k).and_then(|v| v.as_str()).unwrap_or("");
                    let outcome = field("outcome");
                    if !matches!(outcome, "new" | "upgrade" | "downgrade" | "reinstall") {
                        continue;
                    }
                    let cpv = format!(
                        "{}/{}-{}",
                        field("category"),
                        field("package"),
                        field("version")
                    );
                    if self.packages.len() < MAX_PACKAGES
                        && !self.packages.iter().any(|r| r.cpv == cpv)
                    {
                        self.packages.push(PackageRow {
                            cpv,
                            outcome: outcome.to_owned(),
                            state: PkgState::Pending,
                            duration_ms: None,
                        });
                    }
                }
            }
            Some("pkg_start") => {
                if let Some(row) = self.row(text("cpv")) {
                    row.state = PkgState::Running(String::new());
                }
            }
            Some("phase") => {
                let phase = text("phase").to_owned();
                if let Some(row) = self.row(text("cpv")) {
                    row.state = PkgState::Running(phase);
                }
            }
            Some("pkg_done") => {
                let ok = value.get("ok").and_then(serde_json::Value::as_bool) == Some(true);
                let duration = value.get("duration_ms").and_then(serde_json::Value::as_u64);
                if let Some(row) = self.row(text("cpv")) {
                    row.state = if ok { PkgState::Done } else { PkgState::Failed };
                    row.duration_ms = duration;
                }
            }
            Some("elog") => {
                if self.elog.len() >= MAX_ELOG {
                    self.elog_dropped += 1;
                } else {
                    self.elog.push(ElogMsg {
                        cpv: text("cpv").to_owned(),
                        level: text("level").to_ascii_lowercase(),
                        // Portage's elog text ends with newlines; the page shows
                        // the message as pre-wrapped text, where they would add
                        // an empty line after every message.
                        msg: text("msg")
                            .trim_end()
                            .chars()
                            .take(MAX_ELOG_CHARS)
                            .collect(),
                    });
                }
            }
            _ => {}
        }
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
    /// Progress reported by a job running on the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<JobProgress>,
    /// The job's id on the agent, once it has one: what a terminal attaches to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_job: Option<String>,
    /// Remote client this job runs against, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_host: Option<String>,
    /// Batch this job belongs to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    /// Named agent this job runs on, if any. `None` means the `default`
    /// agent when one is configured, else here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// What the `remote_*` events of a remote job said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<crate::remote_diag::RemoteReport>,
}

/// Internal record: the served snapshot plus the cancel signal for a
/// running worker. The `tokio::process::Child` itself stays owned by the
/// worker task (waiting and killing both need `&mut`), so cancel goes
/// through `cancel_tx` and the `cancel_requested` flag instead of a
/// shared child handle.
struct Record {
    job: Job,
    detail: JobDetail,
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
    /// Running jobs without an agent (local lane, bounded by `max_jobs`).
    running: usize,
    /// Running jobs per named agent (one slot each, S42).
    agent_running: HashMap<String, usize>,
    max_jobs: usize,
    next_seq: u64,
}

/// Single-flight (`max_jobs = 1`) FIFO queue of write operations.
#[derive(Clone)]
pub struct JobManager {
    inner: std::sync::Arc<std::sync::Mutex<Inner>>,
    job_dir: PathBuf,
    on_finish: std::sync::Arc<std::sync::Mutex<Option<FinishHook>>>,
    /// Where write jobs run: the named agent of each job when it is
    /// configured, else here. `set_agent` registers the `default` entry.
    agents:
        std::sync::Arc<std::sync::Mutex<HashMap<String, std::sync::Arc<crate::agent::AgentLink>>>>,
}

/// Why [`JobManager::answer`] did not answer.
#[derive(Debug, PartialEq, Eq)]
pub enum AnswerError {
    NoSuchJob,
    /// The job is not running on the agent or asks nothing right now.
    NoPrompt,
    /// `text` is not one of the offered choices.
    NotAChoice,
    /// The agent could not be reached or refused; the text says why.
    Agent(String),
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
                agent_running: HashMap::new(),
                max_jobs: max_jobs.max(1),
                next_seq: 0,
            })),
            job_dir: job_dir.into(),
            on_finish: std::sync::Arc::new(std::sync::Mutex::new(None)),
            agents: std::sync::Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    /// Run write jobs on the agent behind `link` when it is configured
    /// (read-only `tool` jobs and local file edits stay here).
    /// Registers the `default` entry of the registry.
    pub fn set_agent(&self, link: std::sync::Arc<crate::agent::AgentLink>) {
        self.agents
            .lock()
            .expect("agent lock")
            .insert("default".to_owned(), link);
    }

    /// Use every entry of `registry` for the jobs that name it
    /// (S42: one running job per agent, local jobs under `max_jobs`).
    pub fn set_agents(&self, registry: crate::agent::link::AgentRegistry) {
        *self.agents.lock().expect("agent lock") = registry.by_name;
    }

    /// Sorted names of the configured agents (S43: the UI shows the agent
    /// next to a job only when more than one is configured). The legacy
    /// `default` entry counts only when it has an endpoint: with no agent
    /// configured the list is empty, so one agent still hides every name.
    pub fn agent_names(&self) -> Vec<String> {
        let agents = self.agents.lock().unwrap_or_else(|e| e.into_inner());
        let mut names: Vec<String> = agents
            .iter()
            .filter(|(name, link)| name.as_str() != "default" || !matches!(link.route(), Ok(None)))
            .map(|(name, _)| name.clone())
            .collect();
        names.sort();
        names
    }

    /// Snapshot of the configured agents as `(name, link)` pairs, sorted
    /// by name (S43: the sidebar renders one row per agent from a single
    /// lookup). Like [`Self::agent_names`], the unconfigured `default`
    /// entry is skipped.
    pub fn agent_snapshot(&self) -> Vec<(String, std::sync::Arc<crate::agent::AgentLink>)> {
        let agents = self.agents.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<(String, std::sync::Arc<crate::agent::AgentLink>)> = agents
            .iter()
            .filter(|(name, link)| name.as_str() != "default" || !matches!(link.route(), Ok(None)))
            .map(|(name, link)| (name.clone(), link.clone()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// The link of the named agent, or of `default` when `name` is `None`.
    fn link_for(&self, name: Option<&str>) -> Option<std::sync::Arc<crate::agent::AgentLink>> {
        let agents = self.agents.lock().expect("agent lock");
        match name {
            Some(wanted) => agents.get(wanted).cloned(),
            None => agents.get("default").cloned(),
        }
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
        inner.running > 0 || inner.agent_running.values().any(|&n| n > 0) || !inner.queue.is_empty()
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
        let id = Ulid::generate().to_string();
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
                        progress: None,
                        agent_job: None,
                        target_host: None,
                        batch_id: None,
                        agent: None,
                        remote: None,
                    },
                    detail: JobDetail::default(),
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

    /// Like `create`, recording the remote client and batch the job belongs to.
    /// The agent stays `None` (local or `default`): use
    /// [`Self::create_remote_with_agent`] for a named agent.
    pub fn create_remote(
        &self,
        kind: impl Into<String>,
        argv: Vec<String>,
        target_host: Option<String>,
        batch_id: Option<String>,
    ) -> String {
        self.create_remote_with_agent(kind, argv, target_host, batch_id, None)
    }

    /// Like [`Self::create_remote`], running on the named agent.
    /// An unknown agent fails immediately with a reason and never queues.
    pub fn create_remote_with_agent(
        &self,
        kind: impl Into<String>,
        argv: Vec<String>,
        target_host: Option<String>,
        batch_id: Option<String>,
        agent: Option<String>,
    ) -> String {
        if let Some(name) = agent.as_deref()
            && self.link_for(Some(name)).is_none()
        {
            let id = Ulid::generate().to_string();
            let cause = crate::i18n::tf("agent `{0}` non configurato", &[&name]);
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
                        status: Status::Failed,
                        exit_code: None,
                        error: Some(cause),
                        created_at: Self::now_secs(),
                        cancel_requested_at: None,
                        cancelling: false,
                        progress: None,
                        agent_job: None,
                        target_host,
                        batch_id,
                        agent,
                        remote: None,
                    },
                    detail: JobDetail::default(),
                    cancel_tx: None,
                    cancel_requested: false,
                    seq,
                },
            );
            return id;
        }
        let id = Ulid::generate().to_string();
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
                        user_extra: None,
                        status: Status::Queued,
                        exit_code: None,
                        error: None,
                        created_at: Self::now_secs(),
                        cancel_requested_at: None,
                        cancelling: false,
                        progress: None,
                        agent_job: None,
                        target_host,
                        batch_id,
                        agent,
                        remote: None,
                    },
                    detail: JobDetail::default(),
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
        let id = Ulid::generate().to_string();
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
                    progress: None,
                    agent_job: None,
                    target_host: None,
                    batch_id: None,
                    agent: None,
                    remote: None,
                },
                detail: JobDetail::default(),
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

    /// What the job did package by package and its elog messages (empty for
    /// a job that reported no events).
    pub fn detail(&self, id: &str) -> Option<JobDetail> {
        self.inner
            .lock()
            .expect("jobs lock")
            .jobs
            .get(id)
            .map(|record| record.detail.clone())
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

    /// Start queued jobs whose lane is free: local jobs (`agent` unset)
    /// while `running < max_jobs`, named-agent jobs while no job of the
    /// same agent runs. Lanes never block each other; FIFO holds within
    /// each lane because the queue is scanned in insertion order.
    fn pump(&self) {
        let to_start: Vec<(String, oneshot::Receiver<()>)> = {
            let mut inner = self.inner.lock().expect("jobs lock");
            let mut started = Vec::new();
            let queue = std::mem::take(&mut inner.queue);
            let mut rest = VecDeque::with_capacity(queue.len());
            for id in queue {
                // Snapshot the lane and the cancel flag first, so the
                // mutable borrow below never overlaps an immutable one.
                let Some((agent, cancel_requested, queued)) = inner.jobs.get(&id).map(|r| {
                    (
                        r.job.agent.clone(),
                        r.cancel_requested,
                        r.job.status == Status::Queued,
                    )
                }) else {
                    continue;
                };
                // A cancel that landed between `create` and this pop leaves
                // the record `Cancelled`: never start it, never count it.
                if cancel_requested || !queued {
                    continue;
                }
                let lane_free = match agent.as_deref() {
                    // Local lane, bounded by `max_jobs` as before.
                    None => inner.running < inner.max_jobs,
                    // One running job per named agent (S42).
                    Some(name) => inner.agent_running.get(name).copied().unwrap_or(0) == 0,
                };
                if !lane_free {
                    rest.push_back(id);
                    continue;
                }
                let Some(record) = inner.jobs.get_mut(&id) else {
                    continue;
                };
                record.job.status = Status::Running;
                let (tx, rx) = oneshot::channel();
                record.cancel_tx = Some(tx);
                match agent {
                    None => inner.running += 1,
                    Some(name) => {
                        *inner.agent_running.entry(name).or_insert(0) += 1;
                    }
                }
                started.push((id, rx));
            }
            inner.queue = rest;
            started
        };
        for (id, cancel_rx) in to_start {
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
                let agent = inner.jobs.get(&id).and_then(|r| r.job.agent.clone());
                if let Some(record) = inner.jobs.get_mut(&id) {
                    record.job.status = Status::Cancelled;
                    record.job.cancelling = false;
                    record.cancel_tx = None;
                }
                match agent.as_deref() {
                    None => inner.running = inner.running.saturating_sub(1),
                    Some(name) => {
                        if let Some(n) = inner.agent_running.get_mut(name) {
                            *n = n.saturating_sub(1);
                            if *n == 0 {
                                inner.agent_running.remove(name);
                            }
                        }
                    }
                }
                drop(inner);
                self.pump();
                return;
            }
        }
        let (argv, log_path, kind, user_extra, agent_name) = {
            let inner = self.inner.lock().expect("jobs lock");
            let job = &inner.jobs.get(&id).expect("pumped job exists").job;
            (
                job.argv.clone(),
                self.log_path_for(&id),
                job.kind.clone(),
                job.user_extra.clone(),
                job.agent.clone(),
            )
        };
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if kind != "tool" {
            match self.link_for(agent_name.as_deref()) {
                Some(link) if !matches!(link.route(), Ok(None)) => {
                    self.run_job_on_agent(&id, &link, argv, user_extra, log_path, cancel_rx)
                        .await;
                    return;
                }
                Some(_) => {}
                None if agent_name.is_some() => {
                    let name = agent_name.as_deref().unwrap_or_default();
                    let cause = crate::i18n::tf("agent `{0}` non configurato", &[&name]);
                    if let Some(r) = self.inner.lock().expect("jobs lock").jobs.get_mut(&id) {
                        r.job.error = Some(cause);
                    }
                    self.settle(&id, Status::Failed, None);
                    return;
                }
                None => {}
            }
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
                let (started, events) = (self.clone(), self.clone());
                let (started_id, events_id) = (id.to_owned(), id.to_owned());
                let hooks = crate::agent::job::Hooks {
                    started: Box::new(move |agent_job| {
                        started.set_agent_job(&started_id, agent_job);
                    }),
                    event: std::sync::Arc::new(move |line| events.note_event(&events_id, line)),
                };
                run(
                    transport,
                    argv.clone(),
                    user_extra,
                    &log_path,
                    cancel_rx,
                    hooks,
                )
                .await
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

    fn set_agent_job(&self, id: &str, agent_job: &str) {
        if let Some(r) = self.inner.lock().expect("jobs lock").jobs.get_mut(id) {
            r.job.agent_job = Some(agent_job.to_owned());
        }
    }

    pub(crate) fn note_event(&self, id: &str, line: &str) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            return;
        };
        if let Some(r) = self.inner.lock().expect("jobs lock").jobs.get_mut(id) {
            let remote = value
                .get("ev")
                .and_then(|v| v.as_str())
                .is_some_and(|ev| ev.starts_with("remote_"));
            if remote {
                r.job
                    .remote
                    .get_or_insert_with(Default::default)
                    .apply_value(&value);
                return;
            }
            r.job
                .progress
                .get_or_insert_with(JobProgress::default)
                .apply_value(&value);
            r.detail.apply_value(&value);
        }
    }

    /// Answer the question a job on the agent waits on. `text` must be one of
    /// the choices the job offered; the answer is typed into its terminal.
    pub async fn answer(&self, id: &str, text: &str) -> Result<(), AnswerError> {
        let (agent_job, choices, agent_name) = {
            let inner = self.inner.lock().expect("jobs lock");
            let record = inner.jobs.get(id).ok_or(AnswerError::NoSuchJob)?;
            let prompt = record
                .job
                .progress
                .as_ref()
                .and_then(|p| p.prompt.as_ref())
                .filter(|_| record.job.status == Status::Running)
                .ok_or(AnswerError::NoPrompt)?;
            (
                record.job.agent_job.clone().ok_or(AnswerError::NoPrompt)?,
                prompt.choices.clone(),
                record.job.agent.clone(),
            )
        };
        if !choices.iter().any(|c| c == text) {
            return Err(AnswerError::NotAChoice);
        }
        let link = self.link_for(agent_name.as_deref());
        let transport = match link.as_ref().map(|l| l.route()) {
            Some(Ok(Some(t))) => t.clone(),
            _ => return Err(AnswerError::NoPrompt),
        };
        let mut client = transport
            .connect()
            .await
            .map_err(|e| AnswerError::Agent(e.user_message()))?;
        client
            .answer(portuale_agent_proto::JobId::new(agent_job), text)
            .await
            .map_err(|e| AnswerError::Agent(e.user_message()))?;
        if let Some(r) = self.inner.lock().expect("jobs lock").jobs.get_mut(id)
            && let Some(p) = r.job.progress.as_mut()
        {
            p.prompt = None;
        }
        Ok(())
    }

    /// Record the terminal state, free the slot, and pump the next job.
    fn settle(&self, id: &str, status: Status, exit_code: Option<i32>) {
        {
            let mut inner = self.inner.lock().expect("jobs lock");
            let agent = inner.jobs.get(id).and_then(|r| r.job.agent.clone());
            if let Some(record) = inner.jobs.get_mut(id) {
                record.job.status = status;
                record.job.exit_code = exit_code;
                record.job.cancelling = false;
                record.cancel_tx = None;
            }
            match agent.as_deref() {
                None => inner.running = inner.running.saturating_sub(1),
                Some(name) => {
                    if let Some(n) = inner.agent_running.get_mut(name) {
                        *n = n.saturating_sub(1);
                        if *n == 0 {
                            inner.agent_running.remove(name);
                        }
                    }
                }
            }
        }
        let hook = self.on_finish.lock().expect("hook lock").clone();
        if let Some(hook) = hook {
            hook();
        }
        self.pump();
    }
}

/// `sestante qcheck` exits 1 when it *found* modified files, and
/// `dispatch-conf` / `etc-update` exit 1 when no update is pending: that is
/// their result, not a failure of the job (exit >= 2 stays a failure).
fn verdict_exit_is_ok(argv: &[String], exit: Option<i32>) -> bool {
    // `qcheck` (files changed), `revdep-rebuild` (broken libraries found),
    // `dispatch-conf` and `etc-update` (nothing pending) answer 1 as a
    // verdict; their errors are 2.
    exit == Some(1)
        && argv.get(1).is_some_and(|a| {
            matches!(
                a.as_str(),
                "qcheck" | "revdep-rebuild" | "dispatch-conf" | "etc-update"
            )
        })
        && argv.first().is_some_and(|p| p.ends_with("sestante"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> (JobManager, PathBuf) {
        let dir: PathBuf = std::env::temp_dir().join(format!(
            "ponte-jobs-unit-{}-{}",
            std::process::id(),
            Ulid::generate()
        ));
        std::fs::create_dir_all(&dir).expect("test dir");
        (JobManager::new(dir.clone(), 1), dir)
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    fn detail_of(lines: &[&str]) -> JobDetail {
        let mut detail = JobDetail::default();
        for line in lines {
            detail.apply_value(&serde_json::from_str(line).unwrap());
        }
        detail
    }

    const PLAN: &str = r#"{"ev":"plan","entries":[
        {"category":"a","package":"b","version":"1.0","outcome":"new","merge_order":0},
        {"category":"c","package":"d","version":"2.0-r1","outcome":"upgrade","from_version":"1.0"},
        {"category":"e","package":"f","version":"3","outcome":"already_installed"}]}"#;

    #[test]
    fn packages_follow_the_plan_and_the_merge_events() {
        let mut d = detail_of(&[&PLAN.replace('\n', "")]);
        let cpvs: Vec<_> = d.packages.iter().map(|p| p.cpv.as_str()).collect();
        assert_eq!(cpvs, ["a/b-1.0", "c/d-2.0-r1"], "only what is merged");
        assert!(d.packages.iter().all(|p| p.state == PkgState::Pending));
        for line in [
            r#"{"ev":"pkg_start","n":1,"of":2,"cpv":"a/b-1.0","kind":"source"}"#,
            r#"{"ev":"phase","cpv":"a/b-1.0","phase":"compile"}"#,
        ] {
            d.apply_value(&serde_json::from_str(line).unwrap());
        }
        assert_eq!(d.packages[0].state, PkgState::Running("compile".to_owned()));
        d.apply_value(
            &serde_json::from_str(
                r#"{"ev":"pkg_done","cpv":"a/b-1.0","ok":true,"duration_ms":81234}"#,
            )
            .unwrap(),
        );
        assert_eq!(d.packages[0].state, PkgState::Done);
        assert_eq!(d.packages[0].duration_ms, Some(81234));
        d.apply_value(
            &serde_json::from_str(
                r#"{"ev":"pkg_done","cpv":"c/d-2.0-r1","ok":false,"duration_ms":5}"#,
            )
            .unwrap(),
        );
        assert_eq!(d.packages[1].state, PkgState::Failed);
        // A package the plan did not list (the plan line was missed) is added.
        d.apply_value(
            &serde_json::from_str(r#"{"ev":"pkg_start","n":3,"of":3,"cpv":"x/y-1"}"#).unwrap(),
        );
        assert_eq!(d.packages.len(), 3);
        assert_eq!(d.packages[2].outcome, "");
    }

    #[test]
    fn elog_message_loses_its_trailing_newlines() {
        let d = detail_of(&[
            r#"{"ev":"elog","cpv":"a/b-1","level":"log","msg":"Install more:\n\n"}"#,
            r#"{"ev":"elog","cpv":"a/b-1","level":"log","msg":"  dev-python/x for y\n"}"#,
        ]);
        assert_eq!(d.elog[0].msg, "Install more:");
        // The indentation of the first line is the message's own.
        assert_eq!(d.elog[1].msg, "  dev-python/x for y");
    }

    #[test]
    fn elog_is_kept_with_a_cap() {
        let mut d =
            detail_of(&[r#"{"ev":"elog","cpv":"a/b-1","level":"WARN","msg":"read the news"}"#]);
        assert_eq!(
            d.elog,
            [ElogMsg {
                cpv: "a/b-1".to_owned(),
                level: "warn".to_owned(),
                msg: "read the news".to_owned()
            }]
        );
        let long = format!(
            r#"{{"ev":"elog","cpv":"a/b-1","level":"info","msg":"{}"}}"#,
            "x".repeat(MAX_ELOG_CHARS + 50)
        );
        d.apply_value(&serde_json::from_str(&long).unwrap());
        assert_eq!(d.elog[1].msg.chars().count(), MAX_ELOG_CHARS);
        for _ in 0..MAX_ELOG + 3 {
            d.apply_value(
                &serde_json::from_str(r#"{"ev":"elog","cpv":"a/b-1","level":"log","msg":"m"}"#)
                    .unwrap(),
            );
        }
        assert_eq!(d.elog.len(), MAX_ELOG);
        // Two messages were in already, `MAX_ELOG + 3` more came: five did not fit.
        assert_eq!(d.elog_dropped, 5, "everything past the cap is counted");
    }

    #[test]
    fn progress_follows_the_events_and_ignores_the_rest() {
        let mut p = JobProgress::default();
        for line in [
            r#"{"ev":"plan","entries":[{},{},{}]}"#,
            "not json at all",
            r#"{"ev":"progress","phase":"resolve"}"#,
            r#"{"ev":"pkg_start","n":1,"of":3,"cpv":"a/b-1","kind":"source"}"#,
            r#"{"ev":"phase","cpv":"a/b-1","phase":"compile"}"#,
            r#"{"ev":"fetch","cpv":"a/b-1","file":"f.tgz","bytes":10,"total":null}"#,
            r#"{"ev":"prompt","id":"1","question":"Go?","choices":["Yes","No"]}"#,
        ] {
            p.apply(line);
        }
        assert_eq!((p.total, p.n, p.of, p.done), (Some(3), 1, 3, 0));
        assert_eq!(p.phase, "compile");
        assert_eq!(p.fetch.as_ref().unwrap().total, None);
        assert_eq!(p.prompt.as_ref().unwrap().question, "Go?");
        // The job moved on: question and download are gone, the count grows.
        p.apply(r#"{"ev":"pkg_done","cpv":"a/b-1","ok":true,"duration_ms":5}"#);
        assert_eq!(p.done, 1);
        assert!(p.prompt.is_none() && p.fetch.is_none());
        p.apply(r#"{"ev":"pkg_done","cpv":"c/d-1","ok":false,"duration_ms":5}"#);
        assert_eq!(p.done, 1, "a failed package is not counted as done");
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

    #[test]
    fn exit_one_of_the_config_update_tools_is_a_verdict() {
        let sestante = |applet: &str| s(&["/usr/bin/sestante", applet]);
        for applet in ["qcheck", "revdep-rebuild", "dispatch-conf", "etc-update"] {
            assert!(verdict_exit_is_ok(&sestante(applet), Some(1)), "{applet}");
            assert!(!verdict_exit_is_ok(&sestante(applet), Some(2)), "{applet}");
        }
        assert!(!verdict_exit_is_ok(&sestante("euse"), Some(1)));
        assert!(!verdict_exit_is_ok(
            &s(&["/usr/bin/other", "dispatch-conf"]),
            Some(1)
        ));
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
        let dir = std::env::temp_dir().join(format!("ponte-jobs-ro-{}", Ulid::generate()));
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

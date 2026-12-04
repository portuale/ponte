//! Cache of slow read-only CLI calls (backlog P2, architecture §6.2).
//!
//! Key = normalized argv (program + args, joined by NUL). The cached value
//! is served `stale-while-revalidate`: once the system changed after the
//! value was computed, the old value is still returned immediately, flagged
//! as not fresh, while a single background task recomputes it.
//!
//! Invalidation is a global *generation* counter bumped by [`ReadCache::
//! invalidate`]. A watcher ([`ReadCache::spawn_watcher`]) bumps it when a
//! fingerprint of the files that decide the result (VDB, world,
//! `/etc/portage`, eix cache, repo `timestamp.chk`) changes. The watcher
//! polls mtimes instead of using inotify: it needs no extra crate, works
//! when a path does not exist yet and is immune to missed events on
//! directories that are replaced; a 2 s poll of a few hundred stat calls is
//! negligible next to a ~17 s `emerge -pu`.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use tokio::sync::{Notify, watch};

use crate::cli::{self, CliError, Output};
use crate::config::Config;
use crate::progress::{Live, Progress};

/// Result of one subprocess run, exactly as [`cli::run_read`] returned it.
pub type ReadResult = Result<Output, CliError>;

/// A failed run (spawn error, timeout) is retried only after this long, so
/// a broken backend is not respawned by every poll of the page.
const RETRY_FAILED_AFTER: Duration = Duration::from_secs(30);

/// One computed value with the argv and instant it came from.
#[derive(Debug)]
pub struct Computed {
    pub argv: Vec<String>,
    pub result: ReadResult,
    pub at: SystemTime,
    generation: u64,
}

impl Computed {
    /// Seconds since the value was computed.
    pub fn age_secs(&self) -> u64 {
        SystemTime::now()
            .duration_since(self.at)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
}

/// What a lookup returns.
#[derive(Debug, Clone)]
pub struct View {
    /// The value for the key, or (when `other_argv`) the latest value of the
    /// same namespace computed with a different argv. `None` only on a cold
    /// cache whose first computation did not finish within the wait.
    pub value: Option<Arc<Computed>>,
    /// The value belongs to the asked key and nothing invalidated it, and no
    /// recomputation is running.
    pub fresh: bool,
    /// `value` was computed with a different argv than the one asked.
    pub other_argv: bool,
    /// A recomputation for the asked key is running.
    pub computing: bool,
    /// While computing: the latest `progress` event of the child, if it
    /// sent any (backlog P3).
    pub progress: Option<Progress>,
    /// While computing: the latest non-empty stderr line of the child
    /// (backlog P22).
    pub stderr_line: Option<String>,
    /// While computing: seconds since the computation started.
    pub running_secs: Option<u64>,
}

#[derive(Debug, Default)]
struct Slot {
    value: Option<Arc<Computed>>,
    computing: bool,
    /// Latest progress/stderr of the running computation, and when it
    /// started.
    live: Option<watch::Receiver<Live>>,
    started: Option<Instant>,
}

impl Slot {
    fn live(&self) -> (Live, Option<u64>) {
        if !self.computing {
            return (Live::default(), None);
        }
        (
            self.live
                .as_ref()
                .map(|r| r.borrow().clone())
                .unwrap_or_default(),
            self.started.map(|t| t.elapsed().as_secs()),
        )
    }
}

#[derive(Debug, Default)]
struct State {
    slots: HashMap<String, Slot>,
    /// Latest value computed per namespace, shown (as not fresh) while the
    /// value for a never-seen argv of that namespace is being computed.
    last: HashMap<String, Arc<Computed>>,
}

#[derive(Debug, Default)]
struct Inner {
    generation: AtomicU64,
    state: Mutex<State>,
    done: Notify,
}

/// Shared handle; cloning is cheap.
#[derive(Debug, Clone, Default)]
pub struct ReadCache {
    inner: Arc<Inner>,
}

fn key_of(argv: &[String]) -> String {
    argv.join("\u{0}")
}

impl ReadCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark every cached value as computed before a change of the system.
    pub fn invalidate(&self) {
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// Current generation (for tests and diagnostics).
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::SeqCst)
    }

    fn view(&self, ns: &str, key: &str) -> View {
        let generation = self.generation();
        let st = self.inner.state.lock().expect("cache lock");
        if let Some(slot) = st.slots.get(key)
            && let Some(v) = &slot.value
        {
            let (live, running_secs) = slot.live();
            return View {
                value: Some(v.clone()),
                fresh: v.generation == generation && !slot.computing,
                other_argv: false,
                computing: slot.computing,
                progress: live.progress,
                stderr_line: live.stderr_line,
                running_secs,
            };
        }
        let (computing, live, running_secs) = match st.slots.get(key) {
            Some(slot) => {
                let (l, r) = slot.live();
                (slot.computing, l, r)
            }
            None => (false, Live::default(), None),
        };
        View {
            value: st.last.get(ns).cloned(),
            fresh: false,
            other_argv: true,
            computing,
            progress: live.progress,
            stderr_line: live.stderr_line,
            running_secs,
        }
    }

    /// Look `argv` up in namespace `ns`, starting a background computation
    /// when there is no value, the value predates an invalidation, or
    /// `force` is set. Never blocks on an existing value; with no value for
    /// this argv it waits up to `wait` for the first computation so a fast
    /// backend still answers fresh.
    pub async fn lookup(
        &self,
        ns: &str,
        argv: &[String],
        timeout_ms: u64,
        wait: Duration,
        force: bool,
    ) -> View {
        let key = key_of(argv);
        let generation = self.generation();
        let mut events = None;
        let start = {
            let mut st = self.inner.state.lock().expect("cache lock");
            if !st.slots.contains_key(&key) {
                evict_idle(&mut st.slots);
            }
            let slot = st.slots.entry(key.clone()).or_default();
            let need = !slot.computing
                && (force
                    || match &slot.value {
                        None => true,
                        Some(v) => {
                            v.generation != generation
                                || (v.result.is_err()
                                    && v.at.elapsed().is_ok_and(|e| e >= RETRY_FAILED_AFTER))
                        }
                    });
            if need {
                slot.computing = true;
                let (tx, rx) = watch::channel(Live::default());
                slot.live = Some(rx);
                slot.started = Some(Instant::now());
                events = Some(tx);
            }
            need
        };
        if start {
            tokio::spawn(compute(
                events.take(),
                self.inner.clone(),
                ns.to_owned(),
                key.clone(),
                argv.to_vec(),
                timeout_ms,
                generation,
            ));
        }
        let deadline = Instant::now() + wait;
        loop {
            // Register for the wake-up before looking, so a completion
            // between the check and the await is not missed.
            let notified = self.inner.done.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let view = self.view(ns, &key);
            let has_own = !view.other_argv;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if has_own || remaining.is_zero() {
                return view;
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return self.view(ns, &key);
            }
        }
    }

    /// Like [`ReadCache::lookup`] for callers that need a *fresh* result
    /// (the JSON API): a value is returned only when it is fresh. A stale
    /// or missing one is recomputed and awaited, up to `timeout_ms` plus a
    /// small margin for the spawn; past that the answer is
    /// [`CliError::Timeout`]. A failed run is never reused from an earlier
    /// call: only one computed after this call started counts.
    pub async fn lookup_fresh(&self, ns: &str, argv: &[String], timeout_ms: u64) -> ReadResult {
        let started = SystemTime::now();
        let deadline = Instant::now() + Duration::from_millis(timeout_ms) + FRESH_MARGIN;
        let mut force = false;
        loop {
            let notified = self.inner.done.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let view = self
                .lookup(ns, argv, timeout_ms, Duration::ZERO, force)
                .await;
            force = false;
            if view.fresh
                && let Some(v) = &view.value
            {
                if v.result.is_ok() || v.at >= started {
                    return v.result.clone();
                }
                // An old failure: retry it now instead of after 30 s.
                force = true;
                continue;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || tokio::time::timeout(remaining, notified).await.is_err() {
                return Err(CliError::Timeout);
            }
        }
    }

    /// Start the background fingerprint watcher. It ends by itself when the
    /// cache is dropped. The first poll only records the baseline.
    pub fn spawn_watcher(&self, roots: Vec<(PathBuf, usize)>, interval: Duration) {
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            let mut last: Option<u64> = None;
            loop {
                let Some(inner) = weak.upgrade() else { return };
                let r = roots.clone();
                let fp = tokio::task::spawn_blocking(move || fingerprint(&r))
                    .await
                    .unwrap_or(0);
                if last.is_some_and(|prev| prev != fp) {
                    inner.generation.fetch_add(1, Ordering::SeqCst);
                }
                last = Some(fp);
                drop(inner);
                tokio::time::sleep(interval).await;
            }
        });
    }
}

/// At most this many distinct argv are kept: the pages and the API key
/// the cache by user input (search text, atoms), so it must not grow
/// without bound.
const MAX_SLOTS: usize = 64;

/// How long past the child's own timeout [`ReadCache::lookup_fresh`] waits.
const FRESH_MARGIN: Duration = Duration::from_secs(2);

/// Drop the oldest idle values when the table is full (before adding one).
fn evict_idle(slots: &mut HashMap<String, Slot>) {
    while slots.len() >= MAX_SLOTS {
        let oldest = slots
            .iter()
            .filter(|(_, s)| !s.computing)
            .min_by_key(|(_, s)| s.value.as_ref().map(|v| v.at))
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => slots.remove(&k),
            None => return,
        };
    }
}

async fn compute(
    events: Option<watch::Sender<Live>>,
    inner: Arc<Inner>,
    ns: String,
    key: String,
    argv: Vec<String>,
    timeout_ms: u64,
    generation: u64,
) {
    let result = cli::run_read_events(&argv, timeout_ms, events).await;
    let value = Arc::new(Computed {
        argv,
        result,
        at: SystemTime::now(),
        generation,
    });
    {
        let mut st = inner.state.lock().expect("cache lock");
        let slot = st.slots.entry(key).or_default();
        slot.value = Some(value.clone());
        slot.computing = false;
        slot.live = None;
        slot.started = None;
        st.last.insert(ns, value);
    }
    inner.done.notify_waiters();
}

/// Human age: "12 s", "3 min", "2 h".
pub fn format_age(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs} s"),
        60..=3599 => format!("{} min", secs / 60),
        _ => format!("{} h", secs / 3600),
    }
}

fn env_path(var: &str, default: &str) -> PathBuf {
    std::env::var(var)
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(default))
}

/// Paths whose change makes a cached plan obsolete, with the depth to scan
/// (0 = the path itself, 1 = also its direct entries, ...).
pub fn watch_roots(config: &Config) -> Vec<(PathBuf, usize)> {
    vec![
        // Installed packages: a merge/unmerge touches its category dir.
        (env_path("PONTE_VDB_DIR", "/var/db/pkg"), 1),
        (env_path("PONTE_PORTAGE_DIR", "/etc/portage"), 4),
        (config.world_file.clone(), 0),
        (config.use_file.clone(), 4),
        (config.keywords_file.clone(), 4),
        (config.mask_file.clone(), 4),
        (config.eix_cache(), 0),
        (
            env_path(
                "PONTE_TIMESTAMP_CHK",
                "/var/db/repos/gentoo/metadata/timestamp.chk",
            ),
            0,
        ),
    ]
}

fn stat_hash(path: &Path, depth: usize, acc: &mut u64) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    meta.len().hash(&mut h);
    meta.modified()
        .ok()
        .and_then(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .hash(&mut h);
    // Order-independent combination: directory listing order is arbitrary.
    *acc = acc.wrapping_add(h.finish());
    if depth > 0
        && meta.is_dir()
        && let Ok(entries) = std::fs::read_dir(path)
    {
        for entry in entries.flatten() {
            stat_hash(&entry.path(), depth - 1, acc);
        }
    }
}

/// Hash of the mtimes/sizes of everything under `roots`.
pub fn fingerprint(roots: &[(PathBuf, usize)]) -> u64 {
    let mut acc = 0u64;
    for (path, depth) in roots {
        stat_hash(path, *depth, &mut acc);
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(script: &str) -> Vec<String> {
        vec!["sh".into(), "-c".into(), script.into()]
    }

    fn stdout(v: &View) -> String {
        v.value
            .as_ref()
            .unwrap()
            .result
            .as_ref()
            .unwrap()
            .stdout
            .clone()
    }

    #[tokio::test]
    async fn caches_then_serves_stale_while_revalidating() {
        let cache = ReadCache::new();
        let a = argv("date +%s%N; sleep 0.05");
        let first = cache
            .lookup("t", &a, 5_000, Duration::from_secs(5), false)
            .await;
        assert!(first.fresh && !first.other_argv);
        let first_out = stdout(&first);

        // Same argv, nothing changed: the very same value, no recompute.
        let again = cache.lookup("t", &a, 5_000, Duration::ZERO, false).await;
        assert!(again.fresh);
        assert_eq!(stdout(&again), first_out);

        // After an invalidation the old value is still served, not fresh,
        // with a recomputation running.
        cache.invalidate();
        let stale = cache.lookup("t", &a, 5_000, Duration::ZERO, false).await;
        assert!(!stale.fresh && !stale.other_argv && stale.computing);
        assert_eq!(stdout(&stale), first_out);

        // The background recompute lands and the view becomes fresh again.
        tokio::time::sleep(Duration::from_millis(400)).await;
        let fresh = cache.lookup("t", &a, 5_000, Duration::ZERO, false).await;
        assert!(fresh.fresh);
        assert_ne!(stdout(&fresh), first_out);
    }

    #[tokio::test]
    async fn new_argv_shows_other_value_as_not_fresh() {
        let cache = ReadCache::new();
        let a = argv("echo a");
        let b = argv("sleep 0.2; echo b");
        cache
            .lookup("t", &a, 5_000, Duration::from_secs(5), false)
            .await;
        let v = cache.lookup("t", &b, 5_000, Duration::ZERO, false).await;
        assert!(v.other_argv && !v.fresh && v.computing);
        assert_eq!(stdout(&v), "a\n");
        // A different namespace does not borrow it.
        let w = cache.lookup("u", &b, 5_000, Duration::ZERO, false).await;
        assert!(w.value.is_none());
    }

    #[tokio::test]
    async fn concurrent_lookups_share_one_computation() {
        let cache = ReadCache::new();
        let dir = std::env::temp_dir().join(format!("ponte-cache-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("runs");
        let a = argv(&format!("echo x >> {}; sleep 0.1; echo ok", log.display()));
        let (x, y) = tokio::join!(
            cache.lookup("t", &a, 5_000, Duration::from_secs(5), false),
            cache.lookup("t", &a, 5_000, Duration::from_secs(5), false),
        );
        assert!(x.fresh && y.fresh);
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn running_computation_exposes_latest_progress() {
        let cache = ReadCache::new();
        let a = argv(
            r#"printf '%s\n' '{"ev":"progress","phase":"resolve","nodes":7,"deps":3,"restarts":0,"max_restarts":20,"elapsed_ms":250}' >&"$PORTUALE_EVENT_FD"; sleep 1; echo ok"#,
        );
        let v = cache.lookup("t", &a, 5_000, Duration::ZERO, false).await;
        assert!(v.computing && v.progress.is_none());
        tokio::time::sleep(Duration::from_millis(400)).await;
        let v = cache.lookup("t", &a, 5_000, Duration::ZERO, false).await;
        assert_eq!(v.progress.map(|p| p.nodes), Some(7));
        assert!(v.running_secs.is_some());
        let done = cache
            .lookup("t", &a, 5_000, Duration::from_secs(5), false)
            .await;
        assert!(done.fresh && done.progress.is_none() && done.running_secs.is_none());
    }

    #[tokio::test]
    async fn running_computation_exposes_latest_stderr_line() {
        let cache = ReadCache::new();
        let a = argv("echo '[gentoo] Local copy of remote index' >&2; sleep 1; echo ok");
        cache.lookup("t", &a, 5_000, Duration::ZERO, false).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        let v = cache.lookup("t", &a, 5_000, Duration::ZERO, false).await;
        assert_eq!(
            v.stderr_line.as_deref(),
            Some("[gentoo] Local copy of remote index")
        );
        let done = cache
            .lookup("t", &a, 5_000, Duration::from_secs(5), false)
            .await;
        assert!(done.fresh && done.stderr_line.is_none());
    }

    #[tokio::test]
    async fn lookup_fresh_reuses_a_fresh_value_and_recomputes_after_invalidate() {
        let cache = ReadCache::new();
        let dir = std::env::temp_dir().join(format!("ponte-fresh-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("runs");
        let a = argv(&format!("echo x >> {}; sleep 0.1; echo ok", log.display()));
        let runs = || std::fs::read_to_string(&log).unwrap().lines().count();
        assert!(cache.lookup_fresh("t", &a, 5_000).await.is_ok());
        assert!(cache.lookup_fresh("t", &a, 5_000).await.is_ok());
        assert_eq!(runs(), 1, "second call served from the cache");
        cache.invalidate();
        assert!(cache.lookup_fresh("t", &a, 5_000).await.is_ok());
        assert_eq!(runs(), 2, "recomputed after invalidate");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn lookup_fresh_waits_for_a_stale_value_and_retries_old_failures() {
        let cache = ReadCache::new();
        let a = argv("date +%s%N; sleep 0.1");
        let first = cache.lookup_fresh("t", &a, 5_000).await.unwrap().stdout;
        cache.invalidate();
        let second = cache.lookup_fresh("t", &a, 5_000).await.unwrap().stdout;
        assert_ne!(first, second, "never the stale value");
        // A failure cached by an earlier call is not served again.
        let bad = vec!["/nonexistent-ponte-test-bin".to_owned()];
        assert!(matches!(
            cache.lookup_fresh("t", &bad, 1_000).await,
            Err(CliError::Spawn(_))
        ));
        let again = cache.lookup("t", &bad, 1_000, Duration::ZERO, false).await;
        assert!(again.fresh && again.value.is_some_and(|v| v.result.is_err()));
        assert!(cache.lookup_fresh("t", &bad, 1_000).await.is_err());
        // Timeout surfaces as an error, not a hang.
        let slow = argv("sleep 5");
        assert_eq!(
            cache.lookup_fresh("t", &slow, 200).await.unwrap_err(),
            CliError::Timeout
        );
    }

    #[tokio::test]
    async fn the_table_stays_bounded() {
        let cache = ReadCache::new();
        for i in 0..(MAX_SLOTS + 10) {
            cache
                .lookup(
                    "t",
                    &argv(&format!("echo {i}")),
                    5_000,
                    Duration::from_secs(5),
                    false,
                )
                .await;
        }
        assert!(cache.inner.state.lock().unwrap().slots.len() <= MAX_SLOTS);
    }

    #[test]
    fn format_age_units() {
        assert_eq!(format_age(5), "5 s");
        assert_eq!(format_age(125), "2 min");
        assert_eq!(format_age(7300), "2 h");
    }

    #[tokio::test]
    async fn watcher_bumps_generation_when_a_file_changes() {
        let dir = std::env::temp_dir().join(format!("ponte-watch-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let world = dir.join("world");
        std::fs::write(&world, "a/b\n").unwrap();
        let cache = ReadCache::new();
        cache.spawn_watcher(vec![(world.clone(), 0)], Duration::from_millis(30));
        tokio::time::sleep(Duration::from_millis(150)).await;
        let before = cache.generation();
        std::fs::write(&world, "a/b\nc/d\n").unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(cache.generation() > before);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn fingerprint_tracks_new_entries_in_directories() {
        let dir = std::env::temp_dir().join(format!("ponte-fp-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(dir.join("cat")).unwrap();
        let roots = vec![(dir.clone(), 1)];
        let a = fingerprint(&roots);
        assert_eq!(a, fingerprint(&roots));
        std::fs::create_dir_all(dir.join("cat2")).unwrap();
        assert_ne!(a, fingerprint(&roots));
        std::fs::remove_dir_all(&dir).ok();
    }
}

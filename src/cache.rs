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
//!
//! Eager refresh (backlog P23, [`ReadCache::spawn_eager`]): after an
//! invalidation the slots read recently, plus the pinned ones, are
//! recomputed in the background once the burst of invalidations settled
//! and no write job is running, so `emerge -p` never competes with a
//! compilation. Without it values are recomputed on the next visit.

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
    /// Index of the plan in `result`, built the first time it is asked for
    /// and kept as long as this value lives (backlog P28).
    plan_index: std::sync::OnceLock<Option<Arc<crate::pretend::PlanIndex>>>,
}

impl Computed {
    /// [`crate::pretend::PlanIndex`] of a successful plan output, parsed
    /// once per cached value (`None` if the run failed or is not a plan).
    pub fn plan_index(&self) -> Option<Arc<crate::pretend::PlanIndex>> {
        self.plan_index
            .get_or_init(|| {
                let out = self.result.as_ref().ok()?;
                crate::pretend::PlanIndex::from_stdout(&out.stdout).map(Arc::new)
            })
            .clone()
    }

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
    /// What the eager refresh needs to recompute the slot by itself.
    ns: String,
    timeout_ms: u64,
    /// Last time a page or the API asked for it (not the eager refresh).
    used: Option<Instant>,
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
    /// Reads kept warm whether or not anybody asked recently.
    pinned: Vec<Pin>,
}

#[derive(Debug, Clone)]
struct Pin {
    ns: String,
    argv: Vec<String>,
    timeout_ms: u64,
}

#[derive(Debug, Default)]
struct Inner {
    generation: AtomicU64,
    state: Mutex<State>,
    done: Notify,
    /// Wakes the eager scheduler (a permit is stored when nobody waits).
    invalidated: Arc<Notify>,
}

impl Inner {
    fn bump(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.invalidated.notify_one();
    }
}

/// Tuning of the eager refresh.
#[derive(Debug, Clone)]
pub struct EagerConfig {
    /// Quiet time after the last invalidation before recomputing, so a
    /// burst (a job's last steps, a multi-file edit) costs one round.
    pub debounce: Duration,
    /// How often to look again while a write job is running.
    pub poll: Duration,
    /// A slot is "hot" when it was asked for within this long.
    pub hot_window: Duration,
    /// Recomputations running at once.
    pub max_parallel: usize,
    /// Hot slots refreshed per round (pinned ones come first).
    pub max_slots: usize,
    /// Of those, at most this many from the cheap namespaces
    /// ([`CHEAP_NAMESPACES`]: one slot per visited package), so they do not
    /// take the places of the plan, Installati or the search.
    pub cheap_slots: usize,
}

impl Default for EagerConfig {
    fn default() -> Self {
        Self {
            debounce: Duration::from_secs(2),
            poll: Duration::from_secs(5),
            hot_window: Duration::from_secs(10 * 60),
            max_parallel: 2,
            max_slots: 6,
            cheap_slots: 2,
        }
    }
}

impl EagerConfig {
    /// Defaults overridden by `PONTE_EAGER_QUIET_MS`, `PONTE_EAGER_POLL_MS`,
    /// `PONTE_EAGER_WINDOW_SECS`, `PONTE_EAGER_MAX_SLOTS`,
    /// `PONTE_EAGER_CHEAP_SLOTS` and `PONTE_EAGER_PARALLEL`. A value that is not a positive integer is
    /// ignored (the default stays).
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// [`EagerConfig::from_env`] over any variable source (tests).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let num = |name: &str| {
            get(name)
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|n| *n > 0)
        };
        let mut cfg = Self::default();
        if let Some(n) = num("PONTE_EAGER_QUIET_MS") {
            cfg.debounce = Duration::from_millis(n);
        }
        if let Some(n) = num("PONTE_EAGER_POLL_MS") {
            cfg.poll = Duration::from_millis(n);
        }
        if let Some(n) = num("PONTE_EAGER_WINDOW_SECS") {
            cfg.hot_window = Duration::from_secs(n);
        }
        if let Some(n) = num("PONTE_EAGER_MAX_SLOTS") {
            cfg.max_slots = usize::try_from(n).unwrap_or(cfg.max_slots);
        }
        if let Some(n) = num("PONTE_EAGER_CHEAP_SLOTS") {
            cfg.cheap_slots = usize::try_from(n).unwrap_or(cfg.cheap_slots);
        }
        if let Some(n) = num("PONTE_EAGER_PARALLEL") {
            cfg.max_parallel = usize::try_from(n).unwrap_or(cfg.max_parallel);
        }
        cfg
    }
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
        self.inner.bump();
    }

    /// Keep this read warm: the eager refresh recomputes it after every
    /// invalidation even when nobody asked for it lately.
    pub fn pin(&self, ns: &str, argv: &[String], timeout_ms: u64) {
        let mut st = self.inner.state.lock().expect("cache lock");
        let key = key_of(argv);
        if !st.pinned.iter().any(|p| key_of(&p.argv) == key) {
            st.pinned.push(Pin {
                ns: ns.to_owned(),
                argv: argv.to_vec(),
                timeout_ms,
            });
        }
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

    /// The value for `argv` only when it is fresh (computed after the last
    /// invalidation, nothing recomputing it). Never starts a computation and
    /// never waits: for decorations that must cost nothing (backlog P25).
    pub fn peek_fresh(&self, ns: &str, argv: &[String]) -> Option<Arc<Computed>> {
        let view = self.view(ns, &key_of(argv));
        if view.fresh && !view.other_argv {
            view.value
        } else {
            None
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
        self.lookup_inner(ns, argv, timeout_ms, wait, force, true)
            .await
    }

    async fn lookup_inner(
        &self,
        ns: &str,
        argv: &[String],
        timeout_ms: u64,
        wait: Duration,
        force: bool,
        touch: bool,
    ) -> View {
        let key = key_of(argv);
        let generation = self.generation();
        let mut events = None;
        let start = {
            let mut st = self.inner.state.lock().expect("cache lock");
            if !st.slots.contains_key(&key) {
                evict_idle(&mut st);
            }
            let slot = st.slots.entry(key.clone()).or_default();
            if slot.ns.is_empty() {
                slot.ns = ns.to_owned();
            }
            slot.timeout_ms = timeout_ms;
            if touch {
                slot.used = Some(Instant::now());
            }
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
        let limit = Duration::from_millis(timeout_ms) + FRESH_MARGIN;
        match self.fresh_within(ns, argv, timeout_ms, limit, true).await {
            Ok(result) => result,
            Err(_) => Err(CliError::Timeout),
        }
    }

    /// [`ReadCache::lookup_fresh`] for pages: waits at most `wait`; when
    /// the fresh value is not there by then the computation keeps running
    /// in the background and the [`View`] says how far it got (progress,
    /// stderr, seconds), so the page can show it and poll (backlog P23).
    pub async fn lookup_ready(
        &self,
        ns: &str,
        argv: &[String],
        timeout_ms: u64,
        wait: Duration,
    ) -> Result<ReadResult, View> {
        self.fresh_within(ns, argv, timeout_ms, wait, true).await
    }

    async fn fresh_within(
        &self,
        ns: &str,
        argv: &[String],
        timeout_ms: u64,
        limit: Duration,
        touch: bool,
    ) -> Result<ReadResult, View> {
        let started = SystemTime::now();
        let deadline = Instant::now() + limit;
        let key = key_of(argv);
        let mut force = false;
        loop {
            let notified = self.inner.done.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let view = self
                .lookup_inner(ns, argv, timeout_ms, Duration::ZERO, force, touch)
                .await;
            force = false;
            if view.fresh
                && let Some(v) = &view.value
            {
                if v.result.is_ok() || v.at >= started {
                    return Ok(v.result.clone());
                }
                // An old failure: retry it now instead of after 30 s.
                force = true;
                continue;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || tokio::time::timeout(remaining, notified).await.is_err() {
                return Err(self.view(ns, &key));
            }
        }
    }

    /// Start the eager refresh (see the module docs). `busy` says whether a
    /// write job is active: nothing is recomputed meanwhile. Ends by itself
    /// when the cache is dropped.
    pub fn spawn_eager(&self, cfg: EagerConfig, busy: impl Fn() -> bool + Send + Sync + 'static) {
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        let notify = self.inner.invalidated.clone();
        let (gen_weak, run_weak) = (weak.clone(), weak);
        let (debounce, poll) = (cfg.debounce, cfg.poll);
        tokio::spawn(eager_scheduler(
            notify,
            debounce,
            poll,
            move || {
                gen_weak
                    .upgrade()
                    .map(|i| i.generation.load(Ordering::SeqCst))
            },
            busy,
            move || {
                let weak = run_weak.clone();
                let cfg = cfg.clone();
                async move {
                    if let Some(inner) = weak.upgrade() {
                        ReadCache { inner }.refresh_hot(&cfg).await;
                    }
                }
            },
        ));
    }

    /// Recompute, at most `cfg.max_parallel` at a time, the pinned reads
    /// and the recently used slots whose value predates the last
    /// invalidation. Returns how many were recomputed.
    pub async fn refresh_hot(&self, cfg: &EagerConfig) -> usize {
        let generation = self.generation();
        let targets: Vec<Pin> = {
            let st = self.inner.state.lock().expect("cache lock");
            let stale = |slot: Option<&Slot>| match slot {
                None => true,
                Some(s) => {
                    !s.computing && s.value.as_ref().is_none_or(|v| v.generation != generation)
                }
            };
            let mut out: Vec<Pin> = st
                .pinned
                .iter()
                .filter(|p| stale(st.slots.get(&key_of(&p.argv))))
                .cloned()
                .collect();
            let mut cheap = out.iter().filter(|p| is_cheap(&p.ns)).count();
            let mut hot: Vec<(&String, &Slot)> = st
                .slots
                .iter()
                .filter(|(_, s)| {
                    s.value.is_some()
                        && stale(Some(s))
                        && s.used.is_some_and(|u| u.elapsed() <= cfg.hot_window)
                })
                .collect();
            hot.sort_by_key(|(_, s)| std::cmp::Reverse(s.used));
            for (_, s) in hot {
                let Some(v) = &s.value else { continue };
                if is_cheap(&s.ns) {
                    if cheap >= cfg.cheap_slots {
                        continue;
                    }
                    cheap += 1;
                }
                if !out.iter().any(|p| p.argv == v.argv) {
                    out.push(Pin {
                        ns: s.ns.clone(),
                        argv: v.argv.clone(),
                        timeout_ms: s.timeout_ms,
                    });
                }
            }
            out.truncate(cfg.max_slots);
            out
        };
        let count = targets.len();
        let gate = Arc::new(tokio::sync::Semaphore::new(cfg.max_parallel.max(1)));
        let mut tasks = tokio::task::JoinSet::new();
        for t in targets {
            let (cache, gate) = (self.clone(), gate.clone());
            tasks.spawn(async move {
                let _permit = gate.acquire_owned().await;
                cache.refresh_one(&t).await;
            });
        }
        while tasks.join_next().await.is_some() {}
        count
    }

    /// Start the computation of one slot (without counting as a use) and
    /// wait until it is no longer running.
    async fn refresh_one(&self, t: &Pin) {
        let key = key_of(&t.argv);
        self.lookup_inner(&t.ns, &t.argv, t.timeout_ms, Duration::ZERO, false, false)
            .await;
        loop {
            let notified = self.inner.done.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let running = {
                let st = self.inner.state.lock().expect("cache lock");
                st.slots.get(&key).is_some_and(|s| s.computing)
            };
            if !running {
                return;
            }
            notified.await;
        }
    }

    /// Start the background fingerprint watcher. It ends by itself when the
    /// cache is dropped. The first poll only records the baseline.
    pub fn spawn_watcher(&self, roots: Vec<(PathBuf, usize)>, interval: Duration) {
        self.spawn_watcher_dyn(roots, Vec::new, interval);
    }

    /// [`ReadCache::spawn_watcher`] plus `dynamic`, called at every poll
    /// for roots that depend on file contents (files `source`-d by
    /// make.conf, the profile chain: [`dynamic_config_roots`]).
    pub fn spawn_watcher_dyn(
        &self,
        roots: Vec<(PathBuf, usize)>,
        dynamic: impl Fn() -> Vec<(PathBuf, usize)> + Send + Sync + 'static,
        interval: Duration,
    ) {
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        let dynamic = Arc::new(dynamic);
        tokio::spawn(async move {
            let mut last: Option<u64> = None;
            loop {
                let Some(inner) = weak.upgrade() else { return };
                let r = roots.clone();
                let d = dynamic.clone();
                let fp = tokio::task::spawn_blocking(move || {
                    fingerprint(&r).wrapping_add(fingerprint(&d()))
                })
                .await
                .unwrap_or(0);
                if last.is_some_and(|prev| prev != fp) {
                    inner.bump();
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

/// Namespaces with one slot per user input (`eix --exact`, the `emerge -p`
/// preview and `equery uses` of one package, one `eix` search per text):
/// cheap to recompute on a visit, so they get a quota in the eager round
/// and, when the table is full, are evicted first once they hold more than
/// [`MAX_CHEAP_SLOTS`] of it.
const CHEAP_NAMESPACES: [&str; 4] = ["exact", "preview", "search", "uses"];

/// Cheap slots kept before they become the first eviction victims.
const MAX_CHEAP_SLOTS: usize = MAX_SLOTS * 3 / 4;

fn is_cheap(ns: &str) -> bool {
    CHEAP_NAMESPACES.contains(&ns)
}

/// How long past the child's own timeout [`ReadCache::lookup_fresh`] waits.
const FRESH_MARGIN: Duration = Duration::from_secs(2);

/// Debounce loop of the eager refresh: wait for an invalidation, then for
/// quiet (no new one for `debounce`) and for no active write job (looked at
/// again every `poll`), then run one round. `generation` is `None` once the
/// cache is gone. Never spins: every wait is a sleep or a notification.
async fn eager_scheduler<R, Fut>(
    notify: Arc<Notify>,
    debounce: Duration,
    poll: Duration,
    generation: impl Fn() -> Option<u64>,
    busy: impl Fn() -> bool,
    run: R,
) where
    R: Fn() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    loop {
        notify.notified().await;
        loop {
            let Some(seen) = generation() else { return };
            tokio::time::sleep(debounce).await;
            // Burst members stored a wake-up permit: drop it, or the round
            // would be repeated for nothing. A newer invalidation either
            // changed the generation (checked after) or leaves a new permit.
            let _ = tokio::time::timeout(Duration::ZERO, notify.notified()).await;
            if generation() != Some(seen) {
                continue;
            }
            if busy() {
                tokio::time::sleep(poll).await;
                continue;
            }
            break;
        }
        run().await;
    }
}

/// Make room (before adding a slot) by dropping the slot idle for the
/// longest, idle meaning "since it was last asked for or computed" (among
/// the cheap namespaces only, once they hold over three quarters). Slots
/// being computed and pinned reads (the default plan, ~20 s to rebuild) are
/// never dropped: a burst of one-off keys, such as one detail page per
/// package, can only displace other cheap entries.
fn evict_idle(st: &mut State) {
    while st.slots.len() >= MAX_SLOTS {
        let pinned: Vec<String> = st.pinned.iter().map(|p| key_of(&p.argv)).collect();
        let idle = |s: &Slot| {
            let used = s.used.map(|u| u.elapsed());
            let made = s.value.as_ref().map(|v| v.at.elapsed().unwrap_or_default());
            match (used, made) {
                (Some(a), Some(b)) => a.min(b),
                (Some(a), None) | (None, Some(a)) => a,
                (None, None) => Duration::MAX,
            }
        };
        // A burst of detail visits drops older detail slots, not the plan,
        // Installati or search slots.
        let cheap = st.slots.values().filter(|s| is_cheap(&s.ns)).count();
        let only_cheap = cheap > MAX_CHEAP_SLOTS;
        let victim = st
            .slots
            .iter()
            .filter(|(k, s)| {
                !s.computing && !pinned.contains(k) && (!only_cheap || is_cheap(&s.ns))
            })
            .max_by_key(|(_, s)| idle(s))
            .map(|(k, _)| k.clone());
        match victim {
            Some(k) => st.slots.remove(&k),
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
        plan_index: std::sync::OnceLock::new(),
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
    let mut roots = vec![
        // Installed packages: a merge/unmerge touches its category dir.
        (env_path("PONTE_VDB_DIR", "/var/db/pkg"), 1),
        (env_path("PONTE_PORTAGE_DIR", "/etc/portage"), 4),
        (config.eix_cache(), 0),
        (config.sync_timestamp(), 0),
        // `eselect news` state (read/unread/skip per repo), for the cached
        // unread list.
        (env_path("PONTE_NEWS_DIR", "/var/lib/gentoo/news"), 1),
    ];
    roots.extend(config_roots(config));
    roots
}

/// The configured Portage files: a change invalidates the plans and the
/// effective values (`make-conf-env`). `make.profile` is a symlink and is
/// stat-ed as such (`symlink_metadata`), so a new target is noticed even
/// though the link itself is not followed.
pub fn config_roots(config: &Config) -> Vec<(PathBuf, usize)> {
    vec![
        (config.world_file.clone(), 0),
        (config.use_file.clone(), 4),
        (config.keywords_file.clone(), 4),
        (config.mask_file.clone(), 4),
        (config.unmask_file.clone(), 4),
        (config.package_env_file.clone(), 4),
        (config.env_dir.clone(), 4),
        // make.conf: a file or a directory of files.
        (config.make_conf.clone(), 4),
        (config.make_profile.clone(), 0),
    ]
}

/// Roots that depend on file contents, recomputed at every poll: the files
/// make.conf `source`s (read with the same parser as the page) and the
/// active profile with its `parent` chain, plus the `metadata/news` of
/// each repository (`repos.conf` and `PONTE_PROFILE_REPOS`).
pub fn dynamic_config_roots(config: &Config) -> Vec<(PathBuf, usize)> {
    let mut roots: Vec<(PathBuf, usize)> = crate::api::read_make_conf(&config.make_conf)
        .map(|r| r.sourced.into_iter().map(|p| (p, 0)).collect())
        .unwrap_or_default();
    roots.extend(crate::profile::profile_chain_roots(&config.make_profile));
    // News items of every repository (overlays too): `eselect news` state
    // alone only changes after the news was read.
    roots.extend(
        crate::profile_chain::Repos::load()
            .news_dirs()
            .into_iter()
            .map(|d| (d, 1)),
    );
    roots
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
        let dir = std::env::temp_dir().join(format!("ponte-cache-{}", ulid::Ulid::generate()));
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
    async fn plan_index_is_built_once_per_cached_value() {
        let cache = ReadCache::new();
        // A big synthetic plan: 20000 entries, half of them upgrades.
        let script = r#"awk 'BEGIN{printf "{\"entries\":["; for(i=0;i<20000;i++){ if(i) printf ","; printf "{\"category\":\"c\",\"package\":\"p%d\",\"outcome\":\"%s\",\"version\":\"2\",\"from_version\":\"1\"}", i, (i%2?"upgrade":"already_installed") } printf "]}\n"}'"#;
        let a = argv(script);
        let v = cache
            .lookup("plan", &a, 20_000, Duration::from_secs(15), false)
            .await;
        let value = v.value.expect("computed");
        let t0 = Instant::now();
        let first = value.plan_index().expect("plan document");
        let build = t0.elapsed();
        let t1 = Instant::now();
        let second = value.plan_index().unwrap();
        let again = t1.elapsed();
        assert!(Arc::ptr_eq(&first, &second), "same index, not rebuilt");
        assert_eq!(first.verdict("c/p1"), Some(true));
        assert_eq!(first.verdict("c/p0"), Some(false));
        eprintln!("plan_index: build {build:?}, memoized {again:?}");
        assert!(again < build || again < Duration::from_micros(50));
        // A failed run has no index.
        let bad = cache
            .lookup(
                "plan",
                &argv("echo nope >&2; exit 3"),
                5_000,
                Duration::from_secs(5),
                false,
            )
            .await;
        assert!(bad.value.unwrap().plan_index().is_none());
    }

    #[tokio::test]
    async fn lookup_fresh_reuses_a_fresh_value_and_recomputes_after_invalidate() {
        let cache = ReadCache::new();
        let dir = std::env::temp_dir().join(format!("ponte-fresh-{}", ulid::Ulid::generate()));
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
    async fn pinned_and_recent_slots_survive_slot_pressure() {
        let cache = ReadCache::new();
        let plan = argv("echo plan");
        cache.pin("plan", &plan, 5_000);
        cache
            .lookup("plan", &plan, 5_000, Duration::from_secs(5), false)
            .await;
        let cold = argv("echo cold");
        cache
            .lookup("t", &cold, 5_000, Duration::from_secs(5), false)
            .await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        // One detail page per package: far more keys than slots.
        for i in 0..(MAX_SLOTS + 20) {
            cache
                .lookup(
                    "exact",
                    &argv(&format!("echo pkg{i}")),
                    5_000,
                    Duration::from_secs(5),
                    false,
                )
                .await;
        }
        assert!(cache.peek_fresh("plan", &plan).is_some(), "pinned evicted");
        assert!(cache.inner.state.lock().unwrap().slots.len() <= MAX_SLOTS);
        // The detail slots displaced each other, not the older other-namespace
        // slot (see `eviction_takes_cheap_slots_first...`).
        assert!(cache.peek_fresh("t", &cold).is_some());
        // The most recently used one is still there.
        let last = argv(&format!("echo pkg{}", MAX_SLOTS + 19));
        assert!(cache.peek_fresh("exact", &last).is_some());
    }

    #[test]
    fn eager_config_reads_the_environment() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            EagerConfig::from_lookup(move |n| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == n)
                    .map(|(_, v)| (*v).to_owned())
            })
        };
        let d = EagerConfig::default();
        let c = env(&[]);
        assert_eq!((c.debounce, c.poll, c.max_slots), (d.debounce, d.poll, 6));
        let c = env(&[
            ("PONTE_EAGER_QUIET_MS", "250"),
            ("PONTE_EAGER_POLL_MS", " 1000 "),
            ("PONTE_EAGER_WINDOW_SECS", "30"),
            ("PONTE_EAGER_MAX_SLOTS", "3"),
            ("PONTE_EAGER_PARALLEL", "1"),
        ]);
        assert_eq!(c.debounce, Duration::from_millis(250));
        assert_eq!(c.poll, Duration::from_secs(1));
        assert_eq!(c.hot_window, Duration::from_secs(30));
        assert_eq!((c.max_slots, c.max_parallel), (3, 1));
        assert_eq!(env(&[]).cheap_slots, 2);
        assert_eq!(env(&[("PONTE_EAGER_CHEAP_SLOTS", "4")]).cheap_slots, 4);
        // Not numeric, zero or negative: the defaults stay.
        let c = env(&[
            ("PONTE_EAGER_QUIET_MS", "abc"),
            ("PONTE_EAGER_POLL_MS", "0"),
            ("PONTE_EAGER_WINDOW_SECS", "-5"),
            ("PONTE_EAGER_MAX_SLOTS", ""),
            ("PONTE_EAGER_PARALLEL", "2.5"),
        ]);
        assert_eq!(c.debounce, d.debounce);
        assert_eq!(c.poll, d.poll);
        assert_eq!(c.hot_window, d.hot_window);
        assert_eq!((c.max_slots, c.max_parallel), (d.max_slots, d.max_parallel));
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
        let dir = std::env::temp_dir().join(format!("ponte-watch-{}", ulid::Ulid::generate()));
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

    fn config_in(dir: &Path) -> Config {
        Config {
            world_file: dir.join("world"),
            use_file: dir.join("package.use"),
            keywords_file: dir.join("package.keywords"),
            mask_file: dir.join("package.mask"),
            unmask_file: dir.join("package.unmask"),
            package_env_file: dir.join("package.env"),
            env_dir: dir.join("env"),
            make_conf: dir.join("make.conf"),
            make_profile: dir.join("make.profile"),
            ..Config::from_env()
        }
    }

    #[tokio::test]
    async fn watcher_sees_make_conf_and_the_profile_symlink() {
        let dir = std::env::temp_dir().join(format!("ponte-cfgwatch-{}", ulid::Ulid::generate()));
        std::fs::create_dir_all(dir.join("make.conf.d")).unwrap();
        let cfg = config_in(&dir);
        std::fs::write(&cfg.make_conf, "USE=\"a\"\n").unwrap();
        std::os::unix::fs::symlink("profiles/one", &cfg.make_profile).unwrap();
        let cache = ReadCache::new();
        cache.spawn_watcher(config_roots(&cfg), Duration::from_millis(30));
        tokio::time::sleep(Duration::from_millis(150)).await;

        // New target of the symlink.
        let g0 = cache.generation();
        std::fs::remove_file(&cfg.make_profile).unwrap();
        std::os::unix::fs::symlink("profiles/two-longer", &cfg.make_profile).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let g1 = cache.generation();
        assert!(g1 > g0, "symlink retarget not seen");

        // New content of make.conf.
        std::fs::write(&cfg.make_conf, "USE=\"a b c\"\n").unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(cache.generation() > g1, "make.conf edit not seen");

        // make.conf as a directory: a new file in it counts too.
        std::fs::remove_file(&cfg.make_conf).unwrap();
        std::fs::create_dir_all(&cfg.make_conf).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let g2 = cache.generation();
        std::fs::write(cfg.make_conf.join("x.conf"), "A=1\n").unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(cache.generation() > g2, "make.conf/ entry not seen");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Wait (polling, up to 10 s) until the generation is above `above`;
    /// returns the generation seen. Fixed sleeps made the watcher tests
    /// depend on how loaded the machine was.
    async fn wait_gen_above(cache: &ReadCache, above: u64) -> u64 {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let g = cache.generation();
            if g > above || std::time::Instant::now() >= deadline {
                return g;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Serializes the tests that set `PONTE_REPOS_CONF` /
    /// `PONTE_PROFILE_REPOS` (process-wide).
    static REPOS_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn watcher_sees_sourced_files_and_the_profile_chain() {
        let dir = std::env::temp_dir().join(format!("ponte-dynwatch-{}", ulid::Ulid::generate()));
        let top = dir.join("profiles/top");
        let base = dir.join("profiles/base");
        std::fs::create_dir_all(&top).unwrap();
        std::fs::create_dir_all(&base).unwrap();
        std::fs::create_dir_all(dir.join("extra")).unwrap();
        let cfg = config_in(&dir);
        let ext = dir.join("extra/ext.conf");
        std::fs::write(&ext, "A=1\n").unwrap();
        std::fs::write(
            &cfg.make_conf,
            format!("D={}/extra\nsource $D/ext.conf\n", dir.display()),
        )
        .unwrap();
        std::fs::write(top.join("parent"), "../base\n").unwrap();
        std::fs::write(base.join("make.defaults"), "USE=\"a\"\n").unwrap();
        std::os::unix::fs::symlink(&top, &cfg.make_profile).unwrap();
        let cache = ReadCache::new();
        let c = cfg.clone();
        // Only the dynamic roots: the static ones would hide a miss.
        cache.spawn_watcher_dyn(
            Vec::new(),
            move || dynamic_config_roots(&c),
            Duration::from_millis(30),
        );
        // The watcher takes its first fingerprint at start: let it settle
        // (a change made before it would be absorbed, not seen).
        tokio::time::sleep(Duration::from_millis(200)).await;
        let g0 = cache.generation();

        std::fs::write(&ext, "A=1\nB=2\n").unwrap();
        let g1 = wait_gen_above(&cache, g0).await;
        assert!(g1 > g0, "sourced file edit not seen");

        std::fs::write(base.join("make.defaults"), "USE=\"a b\"\n").unwrap();
        let g2 = wait_gen_above(&cache, g1).await;
        assert!(g2 > g1, "parent profile edit not seen");

        // A new file in the active profile directory.
        std::fs::write(top.join("package.use"), "x/y z\n").unwrap();
        let g3 = wait_gen_above(&cache, g2).await;
        assert!(g3 > g2, "new profile file not seen");

        // A sourced file that did not exist yet: first make.conf learns
        // about it (the edit itself is a change), then the file appears.
        let late = dir.join("extra/late.conf");
        let mut conf = std::fs::read_to_string(&cfg.make_conf).unwrap();
        conf.push_str(&format!("source {}\n", late.display()));
        std::fs::write(&cfg.make_conf, conf).unwrap();
        let g4 = wait_gen_above(&cache, g3).await;
        assert!(g4 > g3, "make.conf edit not seen");
        // Let the poll that saw the edit finish re-reading the roots.
        tokio::time::sleep(Duration::from_millis(150)).await;
        let g4 = cache.generation().max(g4);
        std::fs::write(&late, "C=3\n").unwrap();
        assert!(
            wait_gen_above(&cache, g4).await > g4,
            "late sourced file not seen"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn watcher_sees_news_of_every_repo() {
        let _env = REPOS_ENV.lock().await;
        let dir = std::env::temp_dir().join(format!("ponte-newswatch-{}", ulid::Ulid::generate()));
        let ovl = dir.join("ovl");
        let extra = dir.join("extra");
        std::fs::create_dir_all(ovl.join("metadata")).unwrap();
        std::fs::create_dir_all(extra.join("metadata/news")).unwrap();
        std::fs::write(
            dir.join("repos.conf"),
            format!(
                "[ovl]\nlocation = {}\n[extra]\nlocation = {}\n",
                ovl.display(),
                extra.display()
            ),
        )
        .unwrap();
        let cfg = config_in(&dir);
        // SAFETY: serialized by REPOS_ENV among the cache tests; restored
        // below. (`PONTE_PROFILE_REPOS` is covered by the unit test of
        // `Repos::news_dirs`: other modules' tests set it concurrently.)
        unsafe { std::env::set_var("PONTE_REPOS_CONF", dir.join("repos.conf")) };
        let roots = dynamic_config_roots(&cfg);
        assert!(roots.contains(&(ovl.join("metadata/news"), 1)));
        assert!(roots.contains(&(extra.join("metadata/news"), 1)));
        let cache = ReadCache::new();
        let c = cfg.clone();
        cache.spawn_watcher_dyn(
            Vec::new(),
            move || dynamic_config_roots(&c),
            Duration::from_millis(30),
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        let g0 = cache.generation();
        // The overlay's news directory appears (it did not exist).
        std::fs::create_dir_all(ovl.join("metadata/news")).unwrap();
        let g1 = wait_gen_above(&cache, g0).await;
        assert!(g1 > g0, "new metadata/news not seen");
        // A news item in the overlay, then one in the extra repository.
        std::fs::create_dir_all(ovl.join("metadata/news/2026-12-01-x")).unwrap();
        let g2 = wait_gen_above(&cache, g1).await;
        assert!(g2 > g1, "overlay news item not seen");
        std::fs::create_dir_all(extra.join("metadata/news/2026-12-02-y")).unwrap();
        assert!(
            wait_gen_above(&cache, g2).await > g2,
            "extra repo news item not seen"
        );
        // SAFETY: see above.
        unsafe { std::env::remove_var("PONTE_REPOS_CONF") };
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn watcher_follows_repo_colon_parents_through_repos_conf() {
        let _env = REPOS_ENV.lock().await;
        let dir = std::env::temp_dir().join(format!("ponte-repowatch-{}", ulid::Ulid::generate()));
        let top = dir.join("ovl/profiles/top");
        let far = dir.join("gentoo/profiles/far");
        std::fs::create_dir_all(&top).unwrap();
        std::fs::create_dir_all(&far).unwrap();
        let cfg = config_in(&dir);
        std::fs::write(top.join("parent"), "gentoo:far\n").unwrap();
        std::fs::write(far.join("make.defaults"), "USE=\"a\"\n").unwrap();
        std::fs::create_dir_all(dir.join("repos.conf")).unwrap();
        std::fs::write(
            dir.join("repos.conf/g.conf"),
            format!("[gentoo]\nlocation = {}\n", dir.join("gentoo").display()),
        )
        .unwrap();
        std::os::unix::fs::symlink(&top, &cfg.make_profile).unwrap();
        // SAFETY: only this test reads PONTE_REPOS_CONF to resolve parents
        // of a profile it owns; others use plain relative parents.
        unsafe { std::env::set_var("PONTE_REPOS_CONF", dir.join("repos.conf")) };
        let cache = ReadCache::new();
        let c = cfg.clone();
        cache.spawn_watcher_dyn(
            Vec::new(),
            move || dynamic_config_roots(&c),
            Duration::from_millis(30),
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        let g0 = cache.generation();
        std::fs::write(far.join("make.defaults"), "USE=\"a b\"\n").unwrap();
        let g1 = wait_gen_above(&cache, g0).await;
        assert!(g1 > g0, "repo:path parent edit not seen");
        // The repos.conf itself is watched: moving the repo changes the chain.
        std::fs::write(
            dir.join("repos.conf/g.conf"),
            "[gentoo]\nlocation = /nonexistent\n",
        )
        .unwrap();
        assert!(
            wait_gen_above(&cache, g1).await > g1,
            "repos.conf edit not seen"
        );
        // SAFETY: see above.
        unsafe { std::env::remove_var("PONTE_REPOS_CONF") };
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn fingerprint_tracks_new_entries_in_directories() {
        let dir = std::env::temp_dir().join(format!("ponte-fp-{}", ulid::Ulid::generate()));
        std::fs::create_dir_all(dir.join("cat")).unwrap();
        let roots = vec![(dir.clone(), 1)];
        let a = fingerprint(&roots);
        assert_eq!(a, fingerprint(&roots));
        std::fs::create_dir_all(dir.join("cat2")).unwrap();
        assert_ne!(a, fingerprint(&roots));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Counters for the scheduler tests: runs and a fake "job running".
    #[derive(Default)]
    struct Probe {
        runs: std::sync::atomic::AtomicUsize,
        busy: std::sync::atomic::AtomicBool,
        generation: AtomicU64,
    }

    fn spawn_probe(notify: Arc<Notify>, probe: Arc<Probe>) {
        let (p1, p2, p3) = (probe.clone(), probe.clone(), probe);
        tokio::spawn(eager_scheduler(
            notify,
            Duration::from_secs(2),
            Duration::from_secs(5),
            move || Some(p1.generation.load(Ordering::SeqCst)),
            move || p2.busy.load(Ordering::SeqCst),
            move || {
                let p = p3.clone();
                async move {
                    p.runs.fetch_add(1, Ordering::SeqCst);
                }
            },
        ));
    }

    fn runs(p: &Probe) -> usize {
        p.runs.load(Ordering::SeqCst)
    }

    #[tokio::test(start_paused = true)]
    async fn eager_waits_for_quiet_and_merges_a_burst() {
        let (notify, probe) = (Arc::new(Notify::new()), Arc::new(Probe::default()));
        spawn_probe(notify.clone(), probe.clone());
        // Three invalidations 1 s apart: one round, 2 s after the last.
        for _ in 0..3 {
            probe.generation.fetch_add(1, Ordering::SeqCst);
            notify.notify_one();
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        assert_eq!(runs(&probe), 0, "still inside the quiet period");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(runs(&probe), 1);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(runs(&probe), 1, "nothing more without a new invalidation");
    }

    #[tokio::test(start_paused = true)]
    async fn eager_does_not_start_while_a_job_runs_and_starts_after() {
        let (notify, probe) = (Arc::new(Notify::new()), Arc::new(Probe::default()));
        spawn_probe(notify.clone(), probe.clone());
        probe.busy.store(true, Ordering::SeqCst);
        probe.generation.fetch_add(1, Ordering::SeqCst);
        notify.notify_one();
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert_eq!(runs(&probe), 0, "a job is running: held back");
        probe.busy.store(false, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(runs(&probe), 1, "the job ended: the round runs");
    }

    #[tokio::test]
    async fn refresh_hot_recomputes_only_stale_recent_and_pinned_reads() {
        let cache = ReadCache::new();
        let dir = std::env::temp_dir().join(format!("ponte-eager-{}", ulid::Ulid::generate()));
        std::fs::create_dir_all(&dir).unwrap();
        let counted = |name: &str| {
            let log = dir.join(name);
            (
                argv(&format!("echo x >> {}; echo ok", log.display())),
                move || {
                    std::fs::read_to_string(&log)
                        .map(|t| t.lines().count())
                        .unwrap_or(0)
                },
            )
        };
        let (hot, hot_runs) = counted("hot");
        let (old, old_runs) = counted("old");
        let (pinned, pinned_runs) = counted("pinned");
        let wait = Duration::from_secs(5);
        cache.lookup("t", &hot, 5_000, wait, false).await;
        cache.lookup("t", &old, 5_000, wait, false).await;
        cache.pin("t", &pinned, 5_000);
        let cfg = EagerConfig {
            hot_window: Duration::from_millis(300),
            ..EagerConfig::default()
        };
        // Nothing changed: nothing to do for the used slots, the pinned
        // one is computed for the first time.
        assert_eq!(cache.refresh_hot(&cfg).await, 1);
        assert_eq!((hot_runs(), old_runs(), pinned_runs()), (1, 1, 1));
        // `old` falls out of the hot window; `hot` is asked for again.
        tokio::time::sleep(Duration::from_millis(400)).await;
        cache.lookup("t", &hot, 5_000, Duration::ZERO, false).await;
        cache.invalidate();
        assert_eq!(cache.refresh_hot(&cfg).await, 2, "hot + pinned");
        assert_eq!((hot_runs(), old_runs(), pinned_runs()), (2, 1, 2));
        // The refreshed value is served as fresh without another run.
        let v = cache.lookup("t", &hot, 5_000, Duration::ZERO, false).await;
        assert!(v.fresh);
        assert_eq!(hot_runs(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn cheap_namespaces_have_an_eager_quota() {
        let cache = ReadCache::new();
        let wait = Duration::from_secs(5);
        // Five detail slots used last, two heavier ones used before.
        for (ns, name) in [("plan", "s1"), ("installed", "i1")] {
            cache
                .lookup(ns, &argv(&format!("echo {name}")), 5_000, wait, false)
                .await;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        for i in 0..5 {
            let ns = if i % 2 == 0 { "exact" } else { "preview" };
            cache
                .lookup(ns, &argv(&format!("echo pkg{i}")), 5_000, wait, false)
                .await;
        }
        cache.invalidate();
        let cfg = EagerConfig::default();
        // 6 places: 2 cheap + the 2 others, not 6 of the 7 recent ones.
        assert_eq!(cache.refresh_hot(&cfg).await, 4);
        cache.invalidate();
        let cfg = EagerConfig {
            cheap_slots: 5,
            ..EagerConfig::default()
        };
        assert_eq!(cache.refresh_hot(&cfg).await, 6, "capped by max_slots");
    }

    #[tokio::test]
    async fn search_and_uses_are_cheap_namespaces() {
        assert!(is_cheap("search") && is_cheap("uses"));
        assert!(!is_cheap("installed") && !is_cheap("plan") && !is_cheap("hostenv"));
        let cache = ReadCache::new();
        let wait = Duration::from_secs(5);
        cache
            .lookup("installed", &argv("echo i1"), 5_000, wait, false)
            .await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        for i in 0..5 {
            cache
                .lookup("search", &argv(&format!("echo q{i}")), 5_000, wait, false)
                .await;
        }
        cache.invalidate();
        // 2 cheap (searches) + Installati, not 5 searches.
        assert_eq!(cache.refresh_hot(&EagerConfig::default()).await, 3);
    }

    #[tokio::test]
    async fn search_burst_evicts_older_searches_not_other_namespaces() {
        let cache = ReadCache::new();
        let wait = Duration::from_secs(5);
        let old = argv("echo old-installed");
        cache.lookup("installed", &old, 5_000, wait, false).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        for i in 0..(MAX_SLOTS + 10) {
            cache
                .lookup("search", &argv(&format!("echo q{i}")), 5_000, wait, false)
                .await;
        }
        assert!(cache.peek_fresh("installed", &old).is_some());
        let st = cache.inner.state.lock().unwrap();
        assert!(st.slots.len() <= MAX_SLOTS);
    }

    #[tokio::test]
    async fn eviction_takes_cheap_slots_first_once_they_exceed_their_share() {
        let cache = ReadCache::new();
        let wait = Duration::from_secs(5);
        let old = argv("echo old-installed");
        cache.lookup("installed", &old, 5_000, wait, false).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        for i in 0..(MAX_SLOTS + 10) {
            cache
                .lookup("exact", &argv(&format!("echo pkg{i}")), 5_000, wait, false)
                .await;
        }
        // The oldest slot overall is the installed one, but the details were
        // the ones to go.
        assert!(
            cache.peek_fresh("installed", &old).is_some(),
            "installed evicted"
        );
        let st = cache.inner.state.lock().unwrap();
        assert!(st.slots.len() <= MAX_SLOTS);
    }

    #[tokio::test]
    async fn lookup_ready_gives_progress_instead_of_waiting() {
        let cache = ReadCache::new();
        let a = argv("echo 'working on it' >&2; sleep 1; echo ok");
        let wait = Duration::from_millis(400);
        let pending = cache.lookup_ready("t", &a, 5_000, wait).await.unwrap_err();
        assert!(pending.computing && pending.running_secs.is_some());
        assert_eq!(pending.stderr_line.as_deref(), Some("working on it"));
        // The computation went on: a later call gets the result.
        let done = cache
            .lookup_ready("t", &a, 5_000, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(done.unwrap().stdout, "ok\n");
    }
}

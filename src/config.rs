//! Environment configuration for ponte-daemon.
//!
//! Every setting comes from a `PONTE_*` environment variable so the
//! systemd unit can configure the daemon without flags or files.

use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;

const DEFAULT_LISTEN: &str = "127.0.0.1:8080";
/// Dev default per the spec; production overrides this with
/// `/usr/bin/portuale` via `PONTE_PORTUALE_BIN` (the agent admits only
/// programs in `$EPREFIX/usr/bin`).
const DEFAULT_PORTUALE_BIN: &str = "target/release/portuale";
const DEFAULT_MAX_JOBS: usize = 1;
const DEFAULT_JOB_DIR: &str = "/run/ponte/jobs";
/// Sestante `eix-update` cache location (`eix_update::default_file`, `/` root).
const DEFAULT_SYNC_TIMESTAMP: &str = "/var/db/repos/gentoo/metadata/timestamp.chk";
const DEFAULT_EIX_CACHE: &str = "/var/cache/eix/portage.eix";
/// Directory di stato (`clients.json` e `batches/`).
const DEFAULT_STATE_DIR: &str = "/var/lib/ponte";

/// Daemon configuration sourced from the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// TCP address to bind, e.g. `127.0.0.1:8080`.
    pub listen: String,
    /// Path to the read-only `portuale` CLI (invoked as a subprocess only).
    pub portuale_bin: String,
    /// `sestante` binary: `$PONTE_SESTANTE_BIN` wins, else the `sestante`
    /// sibling next to the configured `portuale` binary (both ship
    /// together), else a `PATH` lookup.
    pub sestante_bin: String,
    /// Maximum concurrently running write jobs (MVP: 1, FIFO queue).
    pub max_jobs: usize,
    /// Directory holding per-job log files (`<id>.log`).
    pub job_dir: String,
    /// World file (`/var/lib/portage/world` on the host).
    pub world_file: PathBuf,
    /// `package.use` file or directory (`/etc/portage/package.use`).
    pub use_file: PathBuf,
    /// `package.accept_keywords` file or directory.
    pub keywords_file: PathBuf,
    /// `package.mask` file or directory.
    pub mask_file: PathBuf,
    /// `package.unmask` file or directory.
    pub unmask_file: PathBuf,
    /// `package.env` file or directory (`/etc/portage/package.env`): only
    /// its `ACCEPT_KEYWORDS` assignments are used (backlog P28).
    pub package_env_file: PathBuf,
    /// Directory of the env files named by `package.env`
    /// (`/etc/portage/env`).
    pub env_dir: PathBuf,
    /// `make.conf` file or directory (`/etc/portage/make.conf`).
    pub make_conf: PathBuf,
    /// `make.profile` symlink (`/etc/portage/make.profile`).
    pub make_profile: PathBuf,
    /// Portage log directory (`/var/log/portage`): build logs `*.log` and
    /// the `elog/<category>/` tree.
    pub log_dir: PathBuf,
    /// JSON registry of remote clients (`{"version":1,"clients":[…]}`).
    pub clients_file: PathBuf,
    /// Package directory of the server (`PONTE_PKGDIR`): the remote
    /// ledgers live in `<pkgdir>/remote-ledger/<host>`. Empty or absent
    /// means the ledgers are not configured.
    pub pkgdir: Option<PathBuf>,
}

/// Optional agent connection settings (`PONTE_AGENT_*`). Every field is
/// optional: with none set the agent is "not configured" and ponte behaves
/// as before. Kept apart from [`Config`] so reading it can never fail.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentConfig {
    /// Unix socket of the agent (`PONTE_AGENT_SOCKET`).
    pub socket: Option<PathBuf>,
    /// `host:port` of the agent's TLS listener (`PONTE_AGENT_ADDR`).
    pub addr: Option<String>,
    /// CA that signs the agent's server certificate (`PONTE_AGENT_CA`).
    pub ca: Option<PathBuf>,
    /// Client certificate (`PONTE_AGENT_CERT`).
    pub cert: Option<PathBuf>,
    /// Client private key (`PONTE_AGENT_KEY`).
    pub key: Option<PathBuf>,
    /// Name to verify in the server certificate (`PONTE_AGENT_SERVER_NAME`);
    /// defaults to the host of `addr`.
    pub server_name: Option<String>,
}

/// A non-empty environment variable, if set.
fn non_empty(var: &str) -> Option<String> {
    env::var(var).ok().filter(|v| !v.is_empty())
}

impl AgentConfig {
    /// Read the `PONTE_AGENT_*` variables; empty values count as unset.
    pub fn from_env() -> Self {
        Self {
            socket: non_empty("PONTE_AGENT_SOCKET").map(PathBuf::from),
            addr: non_empty("PONTE_AGENT_ADDR"),
            ca: non_empty("PONTE_AGENT_CA").map(PathBuf::from),
            cert: non_empty("PONTE_AGENT_CERT").map(PathBuf::from),
            key: non_empty("PONTE_AGENT_KEY").map(PathBuf::from),
            server_name: non_empty("PONTE_AGENT_SERVER_NAME"),
        }
    }

    /// Whether an endpoint is set (socket or address).
    fn has_endpoint(&self) -> bool {
        self.socket.is_some() || self.addr.is_some()
    }
}

/// Whether `name` may appear in `PONTE_AGENTS` (`[a-z0-9_-]+`).
fn is_valid_agent_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Env infix of an agent name: uppercase, `-` becomes `_`.
fn agent_env_infix(name: &str) -> String {
    name.to_ascii_uppercase().replace('-', "_")
}

/// Read one `PONTE_AGENT_<INFIX>_*` series; empty values count as unset.
fn named_agent_from_env(prefix: &str) -> AgentConfig {
    let var = |suffix: &str| format!("{prefix}{suffix}");
    AgentConfig {
        socket: non_empty(&var("SOCKET")).map(PathBuf::from),
        addr: non_empty(&var("ADDR")),
        ca: non_empty(&var("CA")).map(PathBuf::from),
        cert: non_empty(&var("CERT")).map(PathBuf::from),
        key: non_empty(&var("KEY")).map(PathBuf::from),
        server_name: non_empty(&var("SERVER_NAME")),
    }
}

/// Every configured agent by name: `default` from the legacy `PONTE_AGENT_*`
/// series plus the extras listed in `PONTE_AGENTS`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentsConfig {
    agents: BTreeMap<String, AgentConfig>,
}

impl AgentsConfig {
    /// Read `PONTE_AGENT_*` (the `default` agent) and `PONTE_AGENTS` from the
    /// environment. A listed name without socket nor address, the reserved
    /// name `default`, or a name outside `[a-z0-9_-]+` is a readable error,
    /// never a panic. Empty values count as unset.
    pub fn from_env() -> Result<Self, String> {
        let mut agents = BTreeMap::new();
        if let Some(list) = non_empty("PONTE_AGENTS") {
            for raw in list.split(',') {
                let name = raw.trim();
                if name.is_empty() {
                    continue;
                }
                if name == "default" {
                    return Err(
                        "PONTE_AGENTS: the name \"default\" is reserved for PONTE_AGENT_*"
                            .to_owned(),
                    );
                }
                if !is_valid_agent_name(name) {
                    return Err(format!(
                        "PONTE_AGENTS: invalid agent name {name:?}: use [a-z0-9_-]+"
                    ));
                }
                if agents.contains_key(name) {
                    return Err(format!("PONTE_AGENTS: duplicate agent name {name:?}"));
                }
                let prefix = format!("PONTE_AGENT_{}_", agent_env_infix(name));
                let cfg = named_agent_from_env(&prefix);
                if !cfg.has_endpoint() {
                    return Err(format!(
                        "PONTE_AGENTS: agent {name:?} has no endpoint: set {prefix}SOCKET or {prefix}ADDR"
                    ));
                }
                agents.insert(name.to_owned(), cfg);
            }
        }
        let legacy = AgentConfig::from_env();
        if legacy.has_endpoint() {
            agents.insert("default".to_owned(), legacy);
        }
        Ok(Self { agents })
    }

    /// Whether no agent is configured.
    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    /// How many agents are configured.
    pub fn len(&self) -> usize {
        self.agents.len()
    }

    /// Settings of the named agent, if configured.
    pub fn get(&self, name: &str) -> Option<&AgentConfig> {
        self.agents.get(name)
    }

    /// Configured agent names in sorted order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.agents.keys().map(String::as_str)
    }

    /// Every `(name, settings)` pair in sorted name order.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &AgentConfig)> {
        self.agents.iter()
    }
}

/// Resolve `path_var` from the environment, falling back to `default`.
fn path_or(var: &str, default: &str) -> PathBuf {
    env::var(var)
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(default))
}

impl Config {
    /// Directory di stato (`PONTE_STATE_DIR`, default `/var/lib/ponte`).
    pub fn state_dir_from_env() -> PathBuf {
        env::var("PONTE_STATE_DIR")
            .ok()
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_STATE_DIR))
    }

    /// Directory dei lotti: `PONTE_STATE_DIR/batches`, oppure la
    /// `batches/` accanto a `clients.json` quando `PONTE_STATE_DIR`
    /// non e` impostato (cosi` i test con un registro temporaneo
    /// restano ermetici).
    pub fn batches_dir(&self) -> PathBuf {
        if let Some(state) = env::var("PONTE_STATE_DIR").ok().filter(|v| !v.is_empty()) {
            return PathBuf::from(state).join("batches");
        }
        if let Some(parent) = self.clients_file.parent() {
            return parent.join("batches");
        }
        PathBuf::from(DEFAULT_STATE_DIR).join("batches")
    }

    /// Directory della cache degli installati dei client:
    /// `<stato>/client-installed`, con la stessa regola di `batches_dir`.
    pub fn client_installed_dir(&self) -> PathBuf {
        if let Some(state) = env::var("PONTE_STATE_DIR").ok().filter(|v| !v.is_empty()) {
            return PathBuf::from(state).join("client-installed");
        }
        if let Some(parent) = self.clients_file.parent() {
            return parent.join("client-installed");
        }
        PathBuf::from(DEFAULT_STATE_DIR).join("client-installed")
    }

    /// Directory della cache dei ledger letti dai client:
    /// `<stato>/client-ledger`, con la stessa regola di `batches_dir`.
    pub fn client_ledger_dir(&self) -> PathBuf {
        if let Some(state) = env::var("PONTE_STATE_DIR").ok().filter(|v| !v.is_empty()) {
            return PathBuf::from(state).join("client-ledger");
        }
        if let Some(parent) = self.clients_file.parent() {
            return parent.join("client-ledger");
        }
        PathBuf::from(DEFAULT_STATE_DIR).join("client-ledger")
    }

    /// Read configuration from the environment, applying spec defaults.
    /// Unparseable `PONTE_MAX_JOBS` falls back to the default (never panics).
    pub fn from_env() -> Self {
        let portuale_bin =
            env::var("PONTE_PORTUALE_BIN").unwrap_or_else(|_| DEFAULT_PORTUALE_BIN.to_owned());
        let sestante_bin = match env::var("PONTE_SESTANTE_BIN") {
            Ok(v) if !v.is_empty() => v,
            _ => PathBuf::from(&portuale_bin)
                .parent()
                .map(|dir| dir.join("sestante").to_string_lossy().into_owned())
                .unwrap_or_else(|| "sestante".to_owned()),
        };
        Self {
            listen: env::var("PONTE_LISTEN").unwrap_or_else(|_| DEFAULT_LISTEN.to_owned()),
            portuale_bin,
            sestante_bin,
            max_jobs: env::var("PONTE_MAX_JOBS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_MAX_JOBS),
            job_dir: env::var("PONTE_JOB_DIR").unwrap_or_else(|_| DEFAULT_JOB_DIR.to_owned()),
            world_file: path_or("PONTE_WORLD_FILE", "/var/lib/portage/world"),
            use_file: path_or("PONTE_USE_FILE", "/etc/portage/package.use"),
            keywords_file: path_or(
                "PONTE_KEYWORDS_FILE",
                "/etc/portage/package.accept_keywords",
            ),
            mask_file: path_or("PONTE_MASK_FILE", "/etc/portage/package.mask"),
            unmask_file: path_or("PONTE_UNMASK_FILE", "/etc/portage/package.unmask"),
            package_env_file: path_or("PONTE_PACKAGE_ENV_FILE", "/etc/portage/package.env"),
            env_dir: path_or("PONTE_ENV_DIR", "/etc/portage/env"),
            make_conf: path_or("PONTE_MAKE_CONF", "/etc/portage/make.conf"),
            make_profile: path_or("PONTE_MAKE_PROFILE", "/etc/portage/make.profile"),
            log_dir: path_or("PONTE_LOG_DIR", "/var/log/portage"),
            clients_file: match env::var("PONTE_CLIENTS_FILE")
                .ok()
                .filter(|v| !v.is_empty())
            {
                Some(p) => PathBuf::from(p),
                None => Self::state_dir_from_env().join("clients.json"),
            },
            pkgdir: env::var("PONTE_PKGDIR")
                .ok()
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
        }
    }

    /// Path of the eix cache inspected by `GET /health`.
    /// Overridable via `PONTE_EIX_CACHE` (used by tests to simulate a
    /// missing cache).
    pub fn eix_cache(&self) -> PathBuf {
        env::var("PONTE_EIX_CACHE")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(DEFAULT_EIX_CACHE))
    }

    /// The shell a root-shell job runs (`<shell> -l`): `PONTE_SHELL_BIN`,
    /// default `/bin/bash`. With the agent under an `EPREFIX` it must be
    /// that prefix's `bin/bash`: the agent admits exactly that.
    pub fn shell_bin(&self) -> String {
        env::var("PONTE_SHELL_BIN")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "/bin/bash".to_owned())
    }

    /// `metadata/timestamp.chk` of the main repo (last sync, sidebar and
    /// plan cache invalidation). Overridable via `PONTE_TIMESTAMP_CHK`.
    pub fn sync_timestamp(&self) -> PathBuf {
        env::var("PONTE_TIMESTAMP_CHK")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(DEFAULT_SYNC_TIMESTAMP))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    // Tests mutate process-global env; serialize them so parallel test
    // threads cannot observe each other's values.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    const KEYS: &[&str] = &[
        "PONTE_LISTEN",
        "PONTE_PORTUALE_BIN",
        "PONTE_SESTANTE_BIN",
        "PONTE_MAX_JOBS",
        "PONTE_JOB_DIR",
        "PONTE_EIX_CACHE",
        "PONTE_TIMESTAMP_CHK",
        "PONTE_WORLD_FILE",
        "PONTE_USE_FILE",
        "PONTE_KEYWORDS_FILE",
        "PONTE_MASK_FILE",
        "PONTE_UNMASK_FILE",
        "PONTE_PACKAGE_ENV_FILE",
        "PONTE_ENV_DIR",
        "PONTE_MAKE_CONF",
        "PONTE_MAKE_PROFILE",
        "PONTE_LOG_DIR",
        "PONTE_CLIENTS_FILE",
        "PONTE_PKGDIR",
        "PONTE_STATE_DIR",
        "PONTE_AGENT_SOCKET",
        "PONTE_AGENT_ADDR",
        "PONTE_AGENT_CA",
        "PONTE_AGENT_CERT",
        "PONTE_AGENT_KEY",
        "PONTE_AGENT_SERVER_NAME",
    ];

    /// Holds the env lock, clears our keys, and restores them on drop.
    struct EnvGuard<'a> {
        _lock: MutexGuard<'a, ()>,
        saved: Vec<(&'static str, Option<String>)>,
    }

    impl EnvGuard<'_> {
        fn cleared() -> Self {
            let lock = ENV_LOCK.lock().unwrap();
            let saved = KEYS.iter().map(|k| (*k, env::var(k).ok())).collect();
            // SAFETY: `ENV_LOCK` serializes all env mutation in this test
            // binary, so no other thread can observe the transient state.
            unsafe {
                for k in KEYS {
                    env::remove_var(k);
                }
            }
            Self { _lock: lock, saved }
        }
    }

    impl Drop for EnvGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: same as above; the lock is still held during drop.
            unsafe {
                for (k, v) in self.saved.drain(..) {
                    match v {
                        Some(val) => env::set_var(k, val),
                        None => env::remove_var(k),
                    }
                }
            }
        }
    }

    #[test]
    fn from_env_defaults_listen_localhost() {
        let _guard = EnvGuard::cleared();
        assert_eq!(Config::from_env().listen, "127.0.0.1:8080");
    }

    #[test]
    fn from_env_defaults_all_fields() {
        let _guard = EnvGuard::cleared();
        let cfg = Config::from_env();
        assert_eq!(cfg.portuale_bin, "target/release/portuale");
        assert_eq!(cfg.sestante_bin, "target/release/sestante");
        assert_eq!(cfg.max_jobs, 1);
        assert_eq!(cfg.job_dir, "/run/ponte/jobs");
        assert_eq!(cfg.world_file, PathBuf::from("/var/lib/portage/world"));
        assert_eq!(cfg.use_file, PathBuf::from("/etc/portage/package.use"));
        assert_eq!(
            cfg.keywords_file,
            PathBuf::from("/etc/portage/package.accept_keywords")
        );
        assert_eq!(cfg.mask_file, PathBuf::from("/etc/portage/package.mask"));
        assert_eq!(
            cfg.unmask_file,
            PathBuf::from("/etc/portage/package.unmask")
        );
        assert_eq!(
            cfg.package_env_file,
            PathBuf::from("/etc/portage/package.env")
        );
        assert_eq!(cfg.env_dir, PathBuf::from("/etc/portage/env"));
        assert_eq!(cfg.make_conf, PathBuf::from("/etc/portage/make.conf"));
        assert_eq!(cfg.make_profile, PathBuf::from("/etc/portage/make.profile"));
        assert_eq!(cfg.log_dir, PathBuf::from("/var/log/portage"));
        assert_eq!(
            cfg.clients_file,
            PathBuf::from("/var/lib/ponte/clients.json")
        );
        assert_eq!(cfg.pkgdir, None);
    }

    #[test]
    fn from_env_overrides_win() {
        let _guard = EnvGuard::cleared();
        // SAFETY: env is locked by the guard for the whole test.
        unsafe {
            env::set_var("PONTE_LISTEN", "0.0.0.0:9090");
            env::set_var("PONTE_PORTUALE_BIN", "/usr/lib/portuale/portuale");
            env::set_var("PONTE_MAX_JOBS", "4");
            env::set_var("PONTE_JOB_DIR", "/tmp/jobs");
        }
        let cfg = Config::from_env();
        assert_eq!(cfg.listen, "0.0.0.0:9090");
        assert_eq!(cfg.portuale_bin, "/usr/lib/portuale/portuale");
        assert_eq!(cfg.sestante_bin, "/usr/lib/portuale/sestante");
        assert_eq!(cfg.max_jobs, 4);
        assert_eq!(cfg.job_dir, "/tmp/jobs");
    }

    #[test]
    fn from_env_config_file_overrides_win() {
        let _guard = EnvGuard::cleared();
        // SAFETY: env is locked by the guard for the whole test.
        unsafe {
            env::set_var("PONTE_SESTANTE_BIN", "/opt/sestante");
            env::set_var("PONTE_WORLD_FILE", "/tmp/world");
            env::set_var("PONTE_USE_FILE", "/tmp/package.use");
            env::set_var("PONTE_KEYWORDS_FILE", "/tmp/package.accept_keywords");
            env::set_var("PONTE_MASK_FILE", "/tmp/package.mask");
            env::set_var("PONTE_UNMASK_FILE", "/tmp/package.unmask");
            env::set_var("PONTE_PACKAGE_ENV_FILE", "/tmp/package.env");
            env::set_var("PONTE_ENV_DIR", "/tmp/env");
            env::set_var("PONTE_MAKE_CONF", "/tmp/make.conf");
            env::set_var("PONTE_MAKE_PROFILE", "/tmp/make.profile");
            env::set_var("PONTE_LOG_DIR", "/tmp/logs");
            env::set_var("PONTE_CLIENTS_FILE", "/tmp/clients.json");
        }
        let cfg = Config::from_env();
        assert_eq!(cfg.sestante_bin, "/opt/sestante");
        assert_eq!(cfg.world_file, PathBuf::from("/tmp/world"));
        assert_eq!(cfg.use_file, PathBuf::from("/tmp/package.use"));
        assert_eq!(
            cfg.keywords_file,
            PathBuf::from("/tmp/package.accept_keywords")
        );
        assert_eq!(cfg.mask_file, PathBuf::from("/tmp/package.mask"));
        assert_eq!(cfg.unmask_file, PathBuf::from("/tmp/package.unmask"));
        assert_eq!(cfg.package_env_file, PathBuf::from("/tmp/package.env"));
        assert_eq!(cfg.env_dir, PathBuf::from("/tmp/env"));
        assert_eq!(cfg.make_conf, PathBuf::from("/tmp/make.conf"));
        assert_eq!(cfg.make_profile, PathBuf::from("/tmp/make.profile"));
        assert_eq!(cfg.clients_file, PathBuf::from("/tmp/clients.json"));
    }

    #[test]
    fn from_env_bad_max_jobs_falls_back() {
        let _guard = EnvGuard::cleared();
        // SAFETY: env is locked by the guard for the whole test.
        unsafe {
            env::set_var("PONTE_MAX_JOBS", "lots");
        }
        assert_eq!(Config::from_env().max_jobs, 1);
    }

    #[test]
    fn pkgdir_comes_from_the_environment() {
        let _guard = EnvGuard::cleared();
        assert_eq!(Config::from_env().pkgdir, None);
        // SAFETY: env is locked by the guard for the whole test.
        unsafe {
            env::set_var("PONTE_PKGDIR", "/var/cache/binpkgs");
        }
        assert_eq!(
            Config::from_env().pkgdir,
            Some(PathBuf::from("/var/cache/binpkgs"))
        );
        // SAFETY: env is locked by the guard for the whole test.
        unsafe {
            env::set_var("PONTE_PKGDIR", "");
        }
        assert_eq!(Config::from_env().pkgdir, None);
    }

    #[test]
    fn agent_config_absent_is_unconfigured() {
        let _guard = EnvGuard::cleared();
        assert_eq!(AgentConfig::from_env(), AgentConfig::default());
    }

    #[test]
    fn agent_config_reads_variables_and_ignores_empty() {
        let _guard = EnvGuard::cleared();
        // SAFETY: env is locked by the guard for the whole test.
        unsafe {
            env::set_var("PONTE_AGENT_ADDR", "agent.lan:7443");
            env::set_var("PONTE_AGENT_CA", "/etc/ponte/ca.pem");
            env::set_var("PONTE_AGENT_SOCKET", "");
        }
        let cfg = AgentConfig::from_env();
        assert_eq!(cfg.addr.as_deref(), Some("agent.lan:7443"));
        assert_eq!(cfg.ca, Some(PathBuf::from("/etc/ponte/ca.pem")));
        assert_eq!(cfg.socket, None);
        assert_eq!(cfg.key, None);
    }
}

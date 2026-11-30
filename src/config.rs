//! Environment configuration for banchina-daemon.
//!
//! Every setting comes from a `BANCHINA_*` environment variable so the
//! systemd unit can configure the daemon without flags or files.

use std::env;
use std::path::PathBuf;

const DEFAULT_LISTEN: &str = "127.0.0.1:8080";
/// Dev default per the spec; production overrides this with
/// `/usr/lib/portuale/portuale` via `BANCHINA_PORTUALE_BIN`.
const DEFAULT_PORTUALE_BIN: &str = "target/release/portuale";
const DEFAULT_MAX_JOBS: usize = 1;
const DEFAULT_JOB_DIR: &str = "/run/banchina/jobs";
/// Sestante `eix-update` cache location (`eix_update::default_file`, `/` root).
const DEFAULT_EIX_CACHE: &str = "/var/cache/eix/portage.eix";

/// Daemon configuration sourced from the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// TCP address to bind, e.g. `127.0.0.1:8080`.
    pub listen: String,
    /// Path to the read-only `portuale` CLI (invoked as a subprocess only).
    pub portuale_bin: String,
    /// Maximum concurrently running write jobs (MVP: 1, FIFO queue).
    pub max_jobs: usize,
    /// Directory holding per-job log files (`<id>.log`).
    pub job_dir: String,
}

impl Config {
    /// Read configuration from the environment, applying spec defaults.
    /// Unparseable `BANCHINA_MAX_JOBS` falls back to the default (never panics).
    pub fn from_env() -> Self {
        Self {
            listen: env::var("BANCHINA_LISTEN").unwrap_or_else(|_| DEFAULT_LISTEN.to_owned()),
            portuale_bin: env::var("BANCHINA_PORTUALE_BIN")
                .unwrap_or_else(|_| DEFAULT_PORTUALE_BIN.to_owned()),
            max_jobs: env::var("BANCHINA_MAX_JOBS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_MAX_JOBS),
            job_dir: env::var("BANCHINA_JOB_DIR").unwrap_or_else(|_| DEFAULT_JOB_DIR.to_owned()),
        }
    }

    /// Path of the eix cache inspected by `GET /health`.
    /// Overridable via `BANCHINA_EIX_CACHE` (used by tests to simulate a
    /// missing cache).
    pub fn eix_cache(&self) -> PathBuf {
        env::var("BANCHINA_EIX_CACHE")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(DEFAULT_EIX_CACHE))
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
        "BANCHINA_LISTEN",
        "BANCHINA_PORTUALE_BIN",
        "BANCHINA_MAX_JOBS",
        "BANCHINA_JOB_DIR",
        "BANCHINA_EIX_CACHE",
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
        assert_eq!(cfg.max_jobs, 1);
        assert_eq!(cfg.job_dir, "/run/banchina/jobs");
    }

    #[test]
    fn from_env_overrides_win() {
        let _guard = EnvGuard::cleared();
        // SAFETY: env is locked by the guard for the whole test.
        unsafe {
            env::set_var("BANCHINA_LISTEN", "0.0.0.0:9090");
            env::set_var("BANCHINA_PORTUALE_BIN", "/usr/lib/portuale/portuale");
            env::set_var("BANCHINA_MAX_JOBS", "4");
            env::set_var("BANCHINA_JOB_DIR", "/tmp/jobs");
        }
        let cfg = Config::from_env();
        assert_eq!(cfg.listen, "0.0.0.0:9090");
        assert_eq!(cfg.portuale_bin, "/usr/lib/portuale/portuale");
        assert_eq!(cfg.max_jobs, 4);
        assert_eq!(cfg.job_dir, "/tmp/jobs");
    }

    #[test]
    fn from_env_bad_max_jobs_falls_back() {
        let _guard = EnvGuard::cleared();
        // SAFETY: env is locked by the guard for the whole test.
        unsafe {
            env::set_var("BANCHINA_MAX_JOBS", "lots");
        }
        assert_eq!(Config::from_env().max_jobs, 1);
    }
}

//! Multi-agent configuration (S40): `PONTE_AGENT_*` is `default`,
//! `PONTE_AGENTS` lists the extras.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use ponte_daemon::agent::link::AgentRegistry;
use ponte_daemon::config::{AgentConfig, AgentsConfig};

static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Holds the env lock and clears every `PONTE_AGENT*` variable,
/// restoring them on drop.
struct EnvGuard<'a> {
    _lock: MutexGuard<'a, ()>,
    saved: Vec<(String, String)>,
}

impl EnvGuard<'_> {
    fn cleared() -> Self {
        let lock = ENV_LOCK.lock().unwrap();
        let saved: Vec<(String, String)> = std::env::vars()
            .filter(|(k, _)| k.starts_with("PONTE_AGENT"))
            .collect();
        // SAFETY: `ENV_LOCK` serializes all env mutation in this test binary.
        unsafe {
            for (k, _) in &saved {
                std::env::remove_var(k);
            }
        }
        Self { _lock: lock, saved }
    }

    fn set(&self, key: &str, value: &str) {
        // SAFETY: same as above; the lock is held for the whole test.
        unsafe {
            std::env::set_var(key, value);
        }
    }
}

impl Drop for EnvGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: same as above; the lock is still held during drop.
        unsafe {
            let current: Vec<String> = std::env::vars()
                .filter_map(|(k, _)| k.starts_with("PONTE_AGENT").then_some(k))
                .collect();
            for k in current {
                std::env::remove_var(&k);
            }
            for (k, v) in self.saved.drain(..) {
                std::env::set_var(&k, &v);
            }
        }
    }
}

#[test]
fn legacy_env_is_agent_default() {
    let guard = EnvGuard::cleared();
    guard.set("PONTE_AGENT_SOCKET", "/tmp/ponte-default.sock");
    let cfg = AgentsConfig::from_env().expect("legacy socket configures default");
    assert_eq!(cfg.len(), 1);
    assert_eq!(
        cfg.get("default").expect("default present").socket,
        Some(PathBuf::from("/tmp/ponte-default.sock"))
    );
    assert_eq!(cfg.get("default").expect("default present").addr, None);
    assert_eq!(
        AgentConfig::from_env().socket,
        Some(PathBuf::from("/tmp/ponte-default.sock"))
    );
    let registry = AgentRegistry::from_env().expect("registry builds");
    assert_eq!(registry.len(), 1);
    let link = registry.get("default").expect("default link");
    assert!(link.transport().is_some());
    assert!(link.route().is_ok_and(|t| t.is_some()));
}

#[test]
fn extra_agents_from_list() {
    let guard = EnvGuard::cleared();
    guard.set("PONTE_AGENT_SOCKET", "/tmp/ponte-default.sock");
    guard.set("PONTE_AGENTS", "b,a");
    guard.set("PONTE_AGENT_A_SOCKET", "/tmp/ponte-a.sock");
    guard.set("PONTE_AGENT_B_SOCKET", "/tmp/ponte-b.sock");
    let cfg = AgentsConfig::from_env().expect("two extras plus default");
    assert_eq!(cfg.len(), 3);
    assert_eq!(
        cfg.get("a").expect("agent a").socket,
        Some(PathBuf::from("/tmp/ponte-a.sock"))
    );
    assert_eq!(
        cfg.get("b").expect("agent b").socket,
        Some(PathBuf::from("/tmp/ponte-b.sock"))
    );
    assert_eq!(
        cfg.get("default").expect("default kept").socket,
        Some(PathBuf::from("/tmp/ponte-default.sock"))
    );
    let names: Vec<&str> = cfg.names().collect();
    assert_eq!(names, vec!["a", "b", "default"]);
    let registry = AgentRegistry::from_env().expect("registry builds");
    assert_eq!(registry.len(), 3);
    for name in ["a", "b", "default"] {
        assert!(
            registry
                .get(name)
                .expect("link present")
                .transport()
                .is_some(),
            "{name} has a usable transport"
        );
    }
    // `AgentRegistry::names` covers the same set as `AgentsConfig::names`.
    let mut registry_names: Vec<&str> = registry.names().collect();
    registry_names.sort_unstable();
    assert_eq!(registry_names, vec!["a", "b", "default"]);
}

#[test]
fn default_name_is_reserved() {
    let guard = EnvGuard::cleared();
    guard.set("PONTE_AGENTS", "a,default");
    guard.set("PONTE_AGENT_A_SOCKET", "/tmp/ponte-a.sock");
    let err = AgentsConfig::from_env().expect_err("default must be rejected");
    assert!(err.contains("default"), "unexpected error: {err}");
    assert!(AgentRegistry::from_env().is_err());
}

#[test]
fn agent_without_endpoint_is_config_error() {
    let guard = EnvGuard::cleared();
    guard.set("PONTE_AGENTS", "lonely");
    guard.set("PONTE_AGENT_LONELY_CA", "/tmp/ca.pem");
    let err = AgentsConfig::from_env().expect_err("missing endpoint must fail");
    assert!(err.contains("lonely"), "unexpected error: {err}");
    assert!(
        err.contains("SOCKET") && err.contains("ADDR"),
        "unexpected error: {err}"
    );
    assert!(AgentRegistry::from_env().is_err());
}

#[test]
fn env_name_mapping_dash_to_underscore() {
    let guard = EnvGuard::cleared();
    guard.set("PONTE_AGENTS", "my-agent");
    guard.set("PONTE_AGENT_MY_AGENT_SOCKET", "/tmp/ponte-my.sock");
    let cfg = AgentsConfig::from_env().expect("dash maps to underscore");
    let agent = cfg.get("my-agent").expect("key keeps the dash");
    assert_eq!(agent.socket, Some(PathBuf::from("/tmp/ponte-my.sock")));
    assert!(cfg.get("my_agent").is_none());
}

#[test]
fn no_agent_configured_is_empty_registry() {
    let _guard = EnvGuard::cleared();
    let cfg = AgentsConfig::from_env().expect("empty env is not an error");
    assert!(cfg.is_empty());
    assert_eq!(cfg.len(), 0);
    assert_eq!(cfg.names().count(), 0);
    let registry = AgentRegistry::from_env().expect("empty registry builds");
    assert!(registry.is_empty());
    assert_eq!(registry.len(), 0);
    assert_eq!(registry.names().count(), 0);
}

#[test]
fn invalid_agent_name_is_rejected() {
    let guard = EnvGuard::cleared();
    guard.set("PONTE_AGENTS", "Bad_Name!");
    guard.set("PONTE_AGENT_BAD_NAME!_SOCKET", "/tmp/ponte-bad.sock");
    let err = AgentsConfig::from_env().expect_err("invalid name must fail");
    assert!(
        err.contains("invalid agent name"),
        "unexpected error: {err}"
    );
    assert!(AgentRegistry::from_env().is_err());
}

#[test]
fn duplicate_agent_name_is_rejected() {
    let guard = EnvGuard::cleared();
    guard.set("PONTE_AGENTS", "a,a");
    guard.set("PONTE_AGENT_A_SOCKET", "/tmp/ponte-a.sock");
    let err = AgentsConfig::from_env().expect_err("duplicate name must fail");
    assert!(err.contains("duplicate"), "unexpected error: {err}");
    assert!(AgentRegistry::from_env().is_err());
}

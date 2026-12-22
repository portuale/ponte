//! La unit distribuita deve restare non-root e parlare con l'agent (P67).

const UNIT: &str = include_str!("../systemd/ponte.service");
const SYSUSERS: &str = include_str!("../systemd/ponte.sysusers");

fn values(key: &str) -> Vec<&'static str> {
    UNIT.lines()
        .filter_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .collect()
}

fn env(name: &str) -> Option<&'static str> {
    values("Environment")
        .into_iter()
        .find_map(|v| v.strip_prefix(name)?.strip_prefix('='))
}

#[test]
fn runs_as_the_ponte_user_and_group() {
    assert_eq!(values("User"), ["ponte"]);
    assert_eq!(values("Group"), ["ponte"]);
    assert!(SYSUSERS.lines().any(|l| l.starts_with("u ponte ")));
}

#[test]
fn write_jobs_go_to_the_agent() {
    assert_eq!(env("PONTE_AGENT_SOCKET"), Some("/run/portuale/agent.sock"));
    // L'agent ammette solo programmi in $EPREFIX/usr/bin.
    assert_eq!(env("PONTE_PORTUALE_BIN"), Some("/usr/bin/portuale"));
}

#[test]
fn writes_only_its_own_directories() {
    assert_eq!(values("ProtectSystem"), ["strict"]);
    assert!(values("ReadWritePaths").is_empty());
}

//! Is the agent there? One cheap probe (`connect` + `list`) with a short
//! timeout, remembered for a few seconds so several tabs polling the sidebar
//! cost one connection, not one each.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portuale_agent_proto::JobState;

use super::{AgentError, Transport};
use crate::config::{AgentConfig, AgentsConfig};

/// How long one probe may take, connection and answer together.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a probe result is reused.
const PROBE_TTL: Duration = Duration::from_secs(5);

/// What the last probe found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentStatus {
    /// No `PONTE_AGENT_*` variable is set: ponte runs everything itself.
    NotConfigured,
    /// The agent answered `list`.
    Up {
        /// Jobs the agent knows about.
        jobs: usize,
        /// Of those, queued or running.
        active: usize,
    },
    /// The agent is configured but did not answer (or the configuration is
    /// unusable); the text says why, for the person reading the sidebar.
    Down(String),
}

/// The agent connection settings plus the last probe.
#[derive(Debug)]
pub struct AgentLink {
    transport: Result<Option<Transport>, String>,
    last: Mutex<Option<(Instant, AgentStatus)>>,
}

impl AgentLink {
    /// From the `PONTE_AGENT_*` environment.
    pub fn from_env() -> Self {
        Self::from_config(&AgentConfig::from_env())
    }

    /// From explicit settings (tests).
    pub fn from_config(config: &AgentConfig) -> Self {
        Self {
            transport: Transport::from_config(config).map_err(|e| e.to_string()),
            last: Mutex::new(None),
        }
    }

    /// The transport, when the agent is configured and the settings are
    /// usable.
    pub fn transport(&self) -> Option<&Transport> {
        self.transport.as_ref().ok().and_then(Option::as_ref)
    }

    /// How jobs are run: `Ok(None)` here, `Ok(Some(_))` on the agent, `Err`
    /// when the agent is configured badly (jobs then fail instead of
    /// silently running here as an unprivileged user).
    pub fn route(&self) -> Result<Option<&Transport>, &str> {
        self.transport
            .as_ref()
            .map(Option::as_ref)
            .map_err(String::as_str)
    }

    /// The last probe if it is recent, else a new one.
    pub async fn status(&self) -> AgentStatus {
        let transport = match &self.transport {
            Ok(Some(t)) => t,
            Ok(None) => return AgentStatus::NotConfigured,
            Err(why) => return AgentStatus::Down(why.clone()),
        };
        if let Some((at, status)) = self.last.lock().expect("agent probe lock").as_ref()
            && at.elapsed() < PROBE_TTL
        {
            return status.clone();
        }
        let status = match tokio::time::timeout(PROBE_TIMEOUT, probe(transport)).await {
            Ok(Ok(status)) => status,
            Ok(Err(e)) => AgentStatus::Down(e.to_string()),
            Err(_) => AgentStatus::Down("nessuna risposta entro 2 s".to_owned()),
        };
        *self.last.lock().expect("agent probe lock") = Some((Instant::now(), status.clone()));
        status
    }
}

async fn probe(transport: &Transport) -> Result<AgentStatus, AgentError> {
    let jobs = transport.connect().await?.list().await?;
    let active = jobs
        .iter()
        .filter(|j| matches!(j.state, JobState::Queued | JobState::Running))
        .count();
    Ok(AgentStatus::Up {
        jobs: jobs.len(),
        active,
    })
}

/// Every configured [`AgentLink`] by agent name (P60).
#[derive(Debug, Default)]
pub struct AgentRegistry {
    /// One entry per name in [`AgentsConfig`]; a bad transport stays a `Down`
    /// link instead of failing the whole registry.
    pub by_name: HashMap<String, Arc<AgentLink>>,
}

impl AgentRegistry {
    /// From `PONTE_AGENT_*` and `PONTE_AGENTS`; `Err` only for list errors
    /// (reserved/invalid name, missing endpoint), never a panic.
    pub fn from_env() -> Result<Self, String> {
        Ok(Self::from_configs(&AgentsConfig::from_env()?))
    }

    /// One link per entry of `configs`.
    pub fn from_configs(configs: &AgentsConfig) -> Self {
        let mut by_name = HashMap::new();
        for (name, cfg) in configs.iter() {
            by_name.insert(name.clone(), Arc::new(AgentLink::from_config(cfg)));
        }
        Self { by_name }
    }

    /// The link of the named agent, if configured.
    pub fn get(&self, name: &str) -> Option<&Arc<AgentLink>> {
        self.by_name.get(name)
    }

    /// Whether no agent is configured.
    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    /// How many agents are configured.
    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    /// Configured agent names.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.by_name.keys().map(String::as_str)
    }
}

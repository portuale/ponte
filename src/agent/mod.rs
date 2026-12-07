//! Client of the `portuale-agent` (P19).
//!
//! [`client`] speaks the agent's length-prefixed JSON protocol over any byte
//! stream; [`transport`] opens that stream (Unix socket, or TCP with mutual
//! TLS 1.3). Nothing here knows about jobs or pages: wiring the client into
//! `JobManager` and the UI is P15/P20.

pub mod attach;
pub mod client;
pub mod job;
pub mod link;
pub mod transport;
pub mod viewer;

pub use client::{AgentClient, AgentError, AttachOutput, Attached};
pub use link::{AgentLink, AgentStatus};
pub use transport::{AgentIo, Transport};

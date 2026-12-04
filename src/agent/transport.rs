//! Opening the byte stream to the agent: Unix socket, or TCP with mutual
//! TLS 1.3 (portuale #979, D10).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustls::ClientConfig;
use rustls::RootCertStore;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, UnixStream};
use tokio_rustls::TlsConnector;

use super::client::{AgentClient, AgentError};
use crate::config::AgentConfig;

/// ALPN protocol id the agent requires on its TCP listener.
pub const ALPN: &[u8] = b"portuale-agent/0";

/// Any stream the client can talk over.
pub trait AgentIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AgentIo for T {}

/// Client-side TLS material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsConfig {
    /// PEM file with the CA(s) that sign the agent's server certificate.
    pub ca: PathBuf,
    /// PEM file with the client certificate chain (mandatory for the agent).
    pub cert: PathBuf,
    /// PEM file with the client private key.
    pub key: PathBuf,
    /// Name to verify in the server certificate; defaults to the host part
    /// of the address.
    pub server_name: Option<String>,
}

impl TlsConfig {
    /// Build the rustls client config: TLS 1.3 only, ALPN
    /// `portuale-agent/0`, server verified against `ca`, client
    /// certificate always presented.
    pub fn client_config(&self) -> Result<Arc<ClientConfig>, AgentError> {
        let mut roots = RootCertStore::empty();
        for cert in read_certs(&self.ca)? {
            roots
                .add(cert)
                .map_err(|e| cfg_err(&self.ca, format!("bad CA certificate: {e}")))?;
        }
        if roots.is_empty() {
            return Err(cfg_err(&self.ca, "no certificate found".to_owned()));
        }
        let chain = read_certs(&self.cert)?;
        if chain.is_empty() {
            return Err(cfg_err(&self.cert, "no certificate found".to_owned()));
        }
        let key = PrivateKeyDer::from_pem_file(&self.key)
            .map_err(|e| cfg_err(&self.key, format!("cannot read private key: {e}")))?;
        // Deprecated only because it lacks post-quantum groups, which the
        // ring backend cannot offer anyway; the agent side uses the same.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| AgentError::Config(format!("TLS 1.3 unavailable: {e}")))?
            .with_root_certificates(roots)
            .with_client_auth_cert(chain, key)
            .map_err(|e| AgentError::Config(format!("client certificate and key: {e}")))?;
        config.alpn_protocols = vec![ALPN.to_vec()];
        Ok(Arc::new(config))
    }
}

fn cfg_err(path: &Path, msg: String) -> AgentError {
    AgentError::Config(format!("{}: {msg}", path.display()))
}

fn read_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>, AgentError> {
    CertificateDer::pem_file_iter(path)
        .map_err(|e| cfg_err(path, format!("cannot read: {e}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| cfg_err(path, format!("bad PEM: {e}")))
}

/// Where and how to reach the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transport {
    /// Unix domain socket path.
    Unix(PathBuf),
    /// `host:port` over TCP with mutual TLS.
    Tls { addr: String, tls: TlsConfig },
}

impl Transport {
    /// Choose the transport from the environment configuration. `Ok(None)`
    /// means the agent is not configured (ponte then behaves as before).
    pub fn from_config(cfg: &AgentConfig) -> Result<Option<Self>, AgentError> {
        match (&cfg.socket, &cfg.addr) {
            (None, None) => Ok(None),
            (Some(_), Some(_)) => Err(AgentError::Config(
                "PONTE_AGENT_SOCKET and PONTE_AGENT_ADDR are both set; choose one".to_owned(),
            )),
            (Some(path), None) => Ok(Some(Self::Unix(path.clone()))),
            (None, Some(addr)) => {
                let need = |v: &Option<PathBuf>, name: &str| {
                    v.clone().ok_or_else(|| {
                        AgentError::Config(format!("PONTE_AGENT_ADDR requires {name}"))
                    })
                };
                Ok(Some(Self::Tls {
                    addr: addr.clone(),
                    tls: TlsConfig {
                        ca: need(&cfg.ca, "PONTE_AGENT_CA")?,
                        cert: need(&cfg.cert, "PONTE_AGENT_CERT")?,
                        key: need(&cfg.key, "PONTE_AGENT_KEY")?,
                        server_name: cfg.server_name.clone(),
                    },
                }))
            }
        }
    }

    /// Open the stream and wrap it in a client.
    pub async fn connect(&self) -> Result<AgentClient<Box<dyn AgentIo>>, AgentError> {
        let stream: Box<dyn AgentIo> = match self {
            Self::Unix(path) => Box::new(connect_unix(path).await?),
            Self::Tls { addr, tls } => Box::new(connect_tls(addr, tls).await?),
        };
        Ok(AgentClient::new(stream))
    }
}

/// Connect to the agent's Unix socket.
pub async fn connect_unix(path: &Path) -> Result<UnixStream, AgentError> {
    Ok(UnixStream::connect(path).await?)
}

/// Connect over TCP and complete the mTLS handshake (TLS 1.3, ALPN
/// `portuale-agent/0`). With TLS 1.3 the server verifies the client
/// certificate after this returns, so a rejected client sees the failure on
/// its first read.
pub async fn connect_tls(
    addr: &str,
    tls: &TlsConfig,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, AgentError> {
    let config = tls.client_config()?;
    let host = match &tls.server_name {
        Some(name) => name.clone(),
        None => addr
            .rsplit_once(':')
            .map_or(addr, |(host, _)| host)
            .trim_matches(['[', ']'])
            .to_owned(),
    };
    let name = ServerName::try_from(host.clone())
        .map_err(|e| AgentError::Config(format!("invalid server name {host:?}: {e}")))?;
    let tcp = TcpStream::connect(addr).await?;
    let stream = TlsConnector::from(config).connect(name, tcp).await?;
    match stream.get_ref().1.alpn_protocol() {
        Some(p) if p == ALPN => Ok(stream),
        other => Err(AgentError::Version(format!(
            "peer negotiated ALPN {:?}, expected {:?}",
            other.map(String::from_utf8_lossy),
            String::from_utf8_lossy(ALPN)
        ))),
    }
}

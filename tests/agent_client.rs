//! Agent client against in-process fake agents: duplex pipe, Unix socket and
//! mTLS over TCP (certificates generated on the fly).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ponte_daemon::agent::transport::{ALPN, TlsConfig, connect_tls};
use ponte_daemon::agent::{AgentClient, AgentError, AttachOutput, Attached, Transport};
use ponte_daemon::config::AgentConfig;
use portuale_agent_proto::{
    Anchor, JobEvent, JobId, JobInfo, JobState, Line, LogResponse, ProtocolError, Request,
    Response, RunRequest, ViewFrame, ViewId, ViewMode, ViewRequest, base64, decode_json,
    encode_json, read_frame, write_frame,
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

fn info(id: &str, state: JobState) -> JobInfo {
    JobInfo {
        job: JobId::new(id),
        state,
        argv: vec!["/usr/bin/portuale".into(), "emerge".into(), "-p".into()],
        user_extra: Some(vec![2]),
        cols: 80,
        rows: 24,
        created_at_ms: 1,
        started_at_ms: None,
        ended_at_ms: None,
        exit: None,
        total_lines: 3,
        last_event: None,
    }
}

fn frame_for(view: u64, seq: u64) -> ViewFrame {
    ViewFrame {
        view: ViewId::new(view),
        seq,
        total_lines: 1,
        first_line: 0,
        lines: vec![(0, Line::plain("hello"))],
        cursor: None,
        mode: ViewMode::Tail,
    }
}

/// Answer requests until the peer closes the stream.
async fn fake_agent<S: AsyncRead + AsyncWrite + Unpin>(mut s: S) {
    while let Ok(payload) = read_frame(&mut s).await {
        let request: Request = decode_json(&payload).expect("valid request");
        let replies = match request {
            Request::Run(r) => {
                if r.argv.iter().any(|a| a == "--evil") {
                    vec![Response::Error(ProtocolError::NotAllowed)]
                } else {
                    vec![Response::Run {
                        job: JobId::new("j1"),
                    }]
                }
            }
            Request::List => vec![Response::List {
                jobs: vec![info("j2", JobState::Running), info("j1", JobState::Done)],
            }],
            Request::Get { job } if job.as_str() == "j1" => vec![Response::Get {
                job: info("j1", JobState::Done),
            }],
            Request::Get { .. } => vec![Response::Error(ProtocolError::Invalid)],
            Request::Cancel { job } => vec![Response::Cancel {
                job,
                state: JobState::Running,
            }],
            Request::Log(l) => vec![Response::Log(LogResponse {
                from_byte: l.from_byte,
                total_bytes: 10,
                data: b"abc".to_vec(),
            })],
            Request::View(_) => vec![
                Response::View {
                    view: ViewId::new(7),
                },
                Response::ViewFrame(frame_for(7, 0)),
            ],
            Request::ViewMove(_) => vec![Response::ViewFrame(frame_for(7, 1)), Response::ViewMove],
            Request::ViewRate(_) => vec![Response::ViewRate],
            Request::ViewClose { .. } => vec![Response::ViewClose],
            Request::Input { job, data } => {
                if base64::decode(&data).is_ok_and(|b| b == b"\x03q") {
                    vec![Response::Input { job }]
                } else {
                    vec![Response::Error(ProtocolError::Invalid)]
                }
            }
            Request::Answer { job, text } if text == "Yes" => vec![Response::Answer { job }],
            Request::Answer { .. } => vec![Response::Error(ProtocolError::Invalid)],
            Request::Resize { job, rows, cols } => vec![Response::Resize { job, rows, cols }],
            Request::SubscribeEvents { job } => {
                let mut replies = vec![Response::SubscribeEvents];
                replies.push(Response::Event(JobEvent::State {
                    job: job.unwrap_or_else(|| JobId::new("j1")),
                    state: JobState::Running,
                }));
                replies.push(Response::Event(JobEvent::Raw {
                    job: JobId::new("j1"),
                    line: "{\"ev\":\"phase\"}".into(),
                }));
                replies
            }
            Request::UnsubscribeEvents => vec![
                Response::Event(JobEvent::Lagged),
                Response::UnsubscribeEvents,
            ],
            Request::Attach { job } if job.as_str() == "busy" => {
                vec![Response::Error(ProtocolError::Busy)]
            }
            Request::Attach { job } if job.as_str() == "over" => vec![Response::AttachEnd {
                state: JobState::Done,
            }],
            Request::Attach { .. } => vec![Response::Attach {
                rows: 24,
                cols: 80,
                screen: "$ ".into(),
            }],
            Request::AttachInput { data } => vec![
                Response::AttachData { data },
                Response::Input {
                    job: JobId::new("j1"),
                },
            ],
            Request::Detach => vec![
                Response::AttachEnd {
                    state: JobState::Running,
                },
                Response::Detach,
            ],
            // Anything else the protocol grows (kill, input, attach,
            // events...): ponte's client does not send it yet (P37b), so
            // the fake agent refuses it instead of pretending to support it.
            _ => vec![Response::Error(ProtocolError::Invalid)],
        };
        for reply in replies {
            let bytes = encode_json(&reply).unwrap();
            if write_frame(&mut s, &bytes).await.is_err() {
                return;
            }
        }
    }
}

fn run_request() -> RunRequest {
    RunRequest {
        argv: vec!["/usr/bin/portuale".into(), "emerge".into(), "-1".into()],
        user_extra: Some(vec![2]),
        cols: 80,
        rows: 24,
        env_allow: None,
    }
}

/// Exercise every call against the fake agent.
async fn exercise<S: AsyncRead + AsyncWrite + Unpin + Send>(mut c: AgentClient<S>) {
    assert_eq!(c.run(run_request()).await.unwrap(), JobId::new("j1"));
    let jobs = c.list().await.unwrap();
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0].state, JobState::Running);
    assert_eq!(jobs[1].user_extra, Some(vec![2]));
    assert_eq!(c.get("j1".into()).await.unwrap().state, JobState::Done);
    assert_eq!(c.cancel("j2".into()).await.unwrap(), JobState::Running);
    let log = c.log("j1".into(), 4, 100).await.unwrap();
    assert_eq!(
        (log.from_byte, log.total_bytes, log.data),
        (4, 10, b"abc".to_vec())
    );

    let (view, first) = c
        .view_open(ViewRequest {
            job: "j1".into(),
            anchor: Anchor::Tail,
            rows: 24,
            max_fps: 2,
        })
        .await
        .unwrap();
    assert_eq!((view.get(), first.seq), (7, 0));
    let pushed = c
        .view_move(portuale_agent_proto::ViewMoveRequest {
            view,
            anchor: Anchor::Line(0),
            rows: 24,
        })
        .await
        .unwrap();
    assert_eq!(pushed.len(), 1);
    assert!(
        c.view_rate(portuale_agent_proto::ViewRateRequest { view, max_fps: 0 })
            .await
            .unwrap()
            .is_empty()
    );
    assert!(c.view_close(view).await.unwrap().is_empty());
}

#[tokio::test]
async fn duplex_covers_every_call() {
    let (a, b) = tokio::io::duplex(64 * 1024);
    tokio::spawn(fake_agent(b));
    exercise(AgentClient::new(a)).await;
}

#[tokio::test]
async fn agent_error_response_is_typed() {
    let (a, b) = tokio::io::duplex(64 * 1024);
    tokio::spawn(fake_agent(b));
    let mut c = AgentClient::new(a);
    let mut req = run_request();
    req.argv.push("--evil".into());
    assert!(matches!(
        c.run(req).await,
        Err(AgentError::Agent(ProtocolError::NotAllowed))
    ));
    assert!(matches!(
        c.get("nope".into()).await,
        Err(AgentError::Agent(ProtocolError::Invalid))
    ));
    // The connection stays usable after a refusal.
    assert_eq!(c.list().await.unwrap().len(), 2);
}

#[tokio::test]
async fn truncated_frame_is_a_frame_error() {
    let (a, mut b) = tokio::io::duplex(1024);
    tokio::spawn(async move {
        let _ = read_frame(&mut b).await;
        // Declare 100 bytes, send 3, hang up.
        b.write_all(&100u32.to_be_bytes()).await.unwrap();
        b.write_all(b"abc").await.unwrap();
    });
    let mut c = AgentClient::new(a);
    assert!(matches!(
        c.list().await,
        Err(AgentError::Frame(
            portuale_agent_proto::FrameError::Truncated { declared: 100 }
        ))
    ));
}

#[tokio::test]
async fn closed_stream_and_garbage_payload() {
    let (a, b) = tokio::io::duplex(1024);
    drop(b);
    let mut c = AgentClient::new(a);
    assert!(matches!(c.list().await, Err(AgentError::Io(_))));

    let (a, mut b) = tokio::io::duplex(1024);
    tokio::spawn(async move {
        let _ = read_frame(&mut b).await;
        write_frame(&mut b, b"not json").await.unwrap();
    });
    let mut c = AgentClient::new(a);
    assert!(matches!(c.list().await, Err(AgentError::Protocol(_))));
}

#[tokio::test]
async fn mismatched_response_is_a_protocol_error() {
    let (a, mut b) = tokio::io::duplex(1024);
    tokio::spawn(async move {
        let _ = read_frame(&mut b).await;
        let bytes = encode_json(&Response::ViewClose).unwrap();
        write_frame(&mut b, &bytes).await.unwrap();
    });
    let mut c = AgentClient::new(a);
    assert!(matches!(c.list().await, Err(AgentError::Protocol(_))));
}

#[tokio::test]
async fn unix_socket_transport() {
    let dir = tempfile_dir("unix");
    let path = dir.join("agent.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        let (s, _) = listener.accept().await.unwrap();
        fake_agent(s).await;
    });
    let cfg = AgentConfig {
        socket: Some(path),
        ..AgentConfig::default()
    };
    let transport = Transport::from_config(&cfg).unwrap().expect("configured");
    exercise(transport.connect().await.unwrap()).await;
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn unix_connect_failure_is_io() {
    let dir = tempfile_dir("nosock");
    let t = Transport::Unix(dir.join("missing.sock"));
    assert!(matches!(t.connect().await, Err(AgentError::Io(_))));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn transport_selection_from_config() {
    assert!(
        Transport::from_config(&AgentConfig::default())
            .unwrap()
            .is_none()
    );
    let both = AgentConfig {
        socket: Some("/s".into()),
        addr: Some("h:1".into()),
        ..AgentConfig::default()
    };
    assert!(matches!(
        Transport::from_config(&both),
        Err(AgentError::Config(_))
    ));
    let partial = AgentConfig {
        addr: Some("h:1".into()),
        ca: Some("/ca".into()),
        ..AgentConfig::default()
    };
    let err = Transport::from_config(&partial).unwrap_err().to_string();
    assert!(err.contains("PONTE_AGENT_CERT"), "{err}");
    let full = AgentConfig {
        key: Some("/k".into()),
        cert: Some("/c".into()),
        ..partial
    };
    assert!(matches!(
        Transport::from_config(&full).unwrap(),
        Some(Transport::Tls { .. })
    ));
}

// ---------------------------------------------------------------- TLS ---

fn tempfile_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ponte-agent-{tag}-{}-{}",
        std::process::id(),
        ulid::Ulid::generate()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct Pki {
    ca_pem: String,
    ca: rcgen::Issuer<'static, rcgen::KeyPair>,
}

impl Pki {
    fn new() -> Self {
        let key = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "test ca");
        let cert = params.self_signed(&key).unwrap();
        Self {
            ca_pem: cert.pem(),
            ca: rcgen::Issuer::new(params, key),
        }
    }

    /// `(cert pem, key pem)` for a leaf with the given usage.
    fn leaf(&self, name: &str, usage: rcgen::ExtendedKeyUsagePurpose) -> (String, String) {
        let key = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(vec![name.to_owned()]).unwrap();
        params.extended_key_usages = vec![usage];
        let cert = params.signed_by(&key, &self.ca).unwrap();
        (cert.pem(), key.serialize_pem())
    }
}

fn write(dir: &Path, name: &str, content: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, content).unwrap();
    p
}

fn server_config(
    pki: &Pki,
    versions: &[&'static rustls::SupportedProtocolVersion],
    alpn: &[&[u8]],
) -> Arc<rustls::ServerConfig> {
    let (cert, key) = pki.leaf("localhost", rcgen::ExtendedKeyUsagePurpose::ServerAuth);
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
    let chain: Vec<_> = CertificateDer::pem_slice_iter(cert.as_bytes())
        .collect::<Result<_, _>>()
        .unwrap();
    let key = PrivateKeyDer::from_pem_slice(key.as_bytes()).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    for c in CertificateDer::pem_slice_iter(pki.ca_pem.as_bytes()) {
        roots.add(c.unwrap()).unwrap();
    }
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
        Arc::new(roots),
        provider.clone(),
    )
    .build()
    .unwrap();
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .unwrap()
        .with_client_cert_verifier(verifier)
        .with_single_cert(chain, key)
        .unwrap();
    config.alpn_protocols = alpn.iter().map(|a| a.to_vec()).collect();
    Arc::new(config)
}

/// Start a TLS fake agent; returns its address.
async fn tls_agent(config: Arc<rustls::ServerConfig>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let acceptor = tokio_rustls::TlsAcceptor::from(config);
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Ok(tls) = acceptor.accept(tcp).await {
                    fake_agent(tls).await;
                }
            });
        }
    });
    addr
}

fn client_files(dir: &Path, pki: &Pki, client: Option<(String, String)>) -> TlsConfig {
    let (cert, key) =
        client.unwrap_or_else(|| pki.leaf("ponte", rcgen::ExtendedKeyUsagePurpose::ClientAuth));
    TlsConfig {
        ca: write(dir, "ca.pem", &pki.ca_pem),
        cert: write(dir, "cert.pem", &cert),
        key: write(dir, "key.pem", &key),
        server_name: Some("localhost".into()),
    }
}

const T13: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS13];

#[tokio::test]
async fn mtls_handshake_and_calls() {
    let dir = tempfile_dir("mtls");
    let pki = Pki::new();
    let addr = tls_agent(server_config(&pki, T13, &[ALPN])).await;
    let transport = Transport::Tls {
        addr,
        tls: client_files(&dir, &pki, None),
    };
    exercise(transport.connect().await.unwrap()).await;
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn server_name_defaults_to_host_of_addr() {
    // Certificate is for "localhost"; connecting to 127.0.0.1 without an
    // override must therefore fail verification, proving the default is the
    // host part and is actually checked.
    let dir = tempfile_dir("sni");
    let pki = Pki::new();
    let addr = tls_agent(server_config(&pki, T13, &[ALPN])).await;
    let mut tls = client_files(&dir, &pki, None);
    tls.server_name = None;
    assert!(matches!(
        connect_tls(&addr, &tls).await,
        Err(AgentError::Io(_))
    ));
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn client_without_certificate_is_refused() {
    // A client that skips client auth entirely (plain rustls, no cert).
    let pki = Pki::new();
    let addr = tls_agent(server_config(&pki, T13, &[ALPN])).await;
    let mut roots = rustls::RootCertStore::empty();
    for c in rustls::pki_types::CertificateDer::pem_slice_iter(pki.ca_pem.as_bytes()) {
        roots.add(c.unwrap()).unwrap();
    }
    use rustls::pki_types::pem::PemObject;
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(T13)
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![ALPN.to_vec()];
    let tcp = tokio::net::TcpStream::connect(&addr).await.unwrap();
    let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let outcome = async {
        let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(name, tcp)
            .await
            .map_err(|e| e.to_string())?;
        AgentClient::new(tls)
            .list()
            .await
            .map_err(|e| e.to_string())
    };
    assert!(
        tokio::time::timeout(Duration::from_secs(5), outcome)
            .await
            .unwrap()
            .is_err()
    );
}

#[tokio::test]
async fn client_cert_from_foreign_ca_is_refused() {
    let dir = tempfile_dir("foreign");
    let pki = Pki::new();
    let other = Pki::new();
    let addr = tls_agent(server_config(&pki, T13, &[ALPN])).await;
    let foreign = other.leaf("ponte", rcgen::ExtendedKeyUsagePurpose::ClientAuth);
    let tls = client_files(&dir, &pki, Some(foreign));
    // Under TLS 1.3 the rejection may surface at connect or on first use.
    let outcome = async {
        let tls = connect_tls(&addr, &tls).await?;
        AgentClient::new(tls).list().await
    };
    assert!(
        tokio::time::timeout(Duration::from_secs(5), outcome)
            .await
            .unwrap()
            .is_err()
    );
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn server_with_wrong_alpn_is_refused() {
    let dir = tempfile_dir("alpn");
    let pki = Pki::new();
    let addr = tls_agent(server_config(&pki, T13, &[b"other/1"])).await;
    let tls = client_files(&dir, &pki, None);
    let result = connect_tls(&addr, &tls).await;
    assert!(
        matches!(result, Err(AgentError::Io(_) | AgentError::Version(_))),
        "{:?}",
        result.err()
    );
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn server_without_alpn_is_a_version_error() {
    let dir = tempfile_dir("noalpn");
    let pki = Pki::new();
    let addr = tls_agent(server_config(&pki, T13, &[])).await;
    let tls = client_files(&dir, &pki, None);
    assert!(matches!(
        connect_tls(&addr, &tls).await,
        Err(AgentError::Version(_))
    ));
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn tls12_only_server_is_refused() {
    let dir = tempfile_dir("tls12");
    let pki = Pki::new();
    let addr = tls_agent(server_config(&pki, &[&rustls::version::TLS12], &[ALPN])).await;
    let tls = client_files(&dir, &pki, None);
    assert!(matches!(
        connect_tls(&addr, &tls).await,
        Err(AgentError::Io(_))
    ));
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn bad_tls_files_are_config_errors() {
    let dir = tempfile_dir("badfiles");
    let pki = Pki::new();
    let mut tls = client_files(&dir, &pki, None);
    tls.key = dir.join("missing.pem");
    assert!(matches!(tls.client_config(), Err(AgentError::Config(_))));
    let mut tls = client_files(&dir, &pki, None);
    tls.ca = write(&dir, "empty.pem", "");
    assert!(matches!(tls.client_config(), Err(AgentError::Config(_))));
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn input_answer_resize() {
    let (a, b) = tokio::io::duplex(64 * 1024);
    tokio::spawn(fake_agent(b));
    let mut c = AgentClient::new(a);
    c.input("j1".into(), b"\x03q").await.unwrap();
    assert!(matches!(
        c.input("j1".into(), b"other").await,
        Err(AgentError::Agent(ProtocolError::Invalid))
    ));
    // Over the limit: refused before it reaches the wire.
    let big = vec![b'x'; portuale_agent_proto::MAX_INPUT_BYTES + 1];
    assert!(matches!(
        c.input("j1".into(), &big).await,
        Err(AgentError::Protocol(_))
    ));
    c.answer("j1".into(), "Yes").await.unwrap();
    assert!(c.answer("j1".into(), "No").await.is_err());
    assert_eq!(c.resize("j1".into(), 40, 120).await.unwrap(), (40, 120));
}

#[tokio::test]
async fn event_subscription() {
    let (a, b) = tokio::io::duplex(64 * 1024);
    tokio::spawn(fake_agent(b));
    let mut c = AgentClient::new(a);
    c.subscribe_events(Some("j2".into())).await.unwrap();
    assert_eq!(
        c.next_event().await.unwrap(),
        JobEvent::State {
            job: "j2".into(),
            state: JobState::Running
        }
    );
    assert!(matches!(
        c.next_event().await.unwrap(),
        JobEvent::Raw { line, .. } if line.contains("phase")
    ));
    // Events pushed before the ack are returned, not lost.
    assert_eq!(
        c.unsubscribe_events().await.unwrap(),
        vec![JobEvent::Lagged]
    );
}

#[tokio::test]
async fn attach_roundtrip() {
    let (a, b) = tokio::io::duplex(64 * 1024);
    tokio::spawn(fake_agent(b));
    let mut c = AgentClient::new(a);
    assert!(matches!(
        c.attach("busy".into()).await,
        Err(AgentError::Agent(ProtocolError::Busy))
    ));
    assert_eq!(
        c.attach("over".into()).await.unwrap(),
        Attached::Ended(JobState::Done)
    );
    assert_eq!(
        c.attach("j1".into()).await.unwrap(),
        Attached::Screen {
            rows: 24,
            cols: 80,
            screen: "$ ".into()
        }
    );
    // Output pushed before the ack of attach_input comes back with it.
    assert_eq!(
        c.attach_input(b"ls\n").await.unwrap(),
        vec![AttachOutput::Data(b"ls\n".to_vec())]
    );
    assert_eq!(
        c.detach().await.unwrap(),
        vec![AttachOutput::End(JobState::Running)]
    );
}

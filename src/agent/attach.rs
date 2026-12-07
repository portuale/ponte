//! One raw terminal session on a job: `attach`, then bytes both ways until
//! the job ends or the caller detaches.
//!
//! [`AgentClient`] is strictly request/response; an attached connection also
//! receives output the moment the job writes it. So the stream is split: a
//! reader task decodes frames and hands [`AttachEvent`]s over a channel (a
//! read is never cut half way, as it would be inside a `select!`), and the
//! session writes requests on its own half.

use portuale_agent_proto::{
    JobId, JobState, MAX_INPUT_BYTES, ProtocolError, Request, Response, base64, decode_json,
    encode_json, read_frame, write_frame,
};
use tokio::io::{AsyncWriteExt, WriteHalf};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::{AgentError, AgentIo, Transport};

/// What the agent pushes to an attached connection.
#[derive(Debug, PartialEq, Eq)]
pub enum AttachEvent {
    /// Raw terminal bytes.
    Data(Vec<u8>),
    /// The job ended; the attachment is over.
    End(JobState),
    /// The agent refused a request made on this session (a resize, say).
    Refused(ProtocolError),
    /// The connection to the agent ended.
    Closed,
}

/// The terminal as it was when the session started.
#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    /// Attached: size and the current screen as formatted text.
    Screen {
        rows: u16,
        cols: u16,
        screen: String,
    },
    /// The job was not running.
    Ended(JobState),
}

/// An open attachment.
pub struct AttachSession {
    job: JobId,
    writer: WriteHalf<Box<dyn AgentIo>>,
    events: mpsc::Receiver<AttachEvent>,
    reader: JoinHandle<()>,
}

impl Drop for AttachSession {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl AttachSession {
    /// Connect and attach to `job`. [`ProtocolError::Busy`] (as
    /// [`AgentError::Agent`]) means another client holds the terminal.
    pub async fn open(transport: &Transport, job: JobId) -> Result<(Self, Start), AgentError> {
        let mut stream = transport.connect().await?.into_inner();
        let request = encode_json(&Request::Attach { job: job.clone() })
            .map_err(|e| AgentError::Protocol(e.to_string()))?;
        write_frame(&mut stream, &request).await?;
        let first: Response = decode_json(&read_frame(&mut stream).await?)
            .map_err(|e| AgentError::Protocol(e.to_string()))?;
        let start = match first {
            Response::Attach { rows, cols, screen } => Start::Screen { rows, cols, screen },
            Response::AttachEnd { state } => Start::Ended(state),
            Response::Error(e) => return Err(AgentError::Agent(e)),
            other => {
                return Err(AgentError::Protocol(format!(
                    "unexpected response to `attach`: {other:?}"
                )));
            }
        };
        let (mut read, writer) = tokio::io::split(stream);
        let (tx, events) = mpsc::channel(256);
        let reader = tokio::spawn(async move {
            loop {
                let event = match read_frame(&mut read).await {
                    Err(_) => AttachEvent::Closed,
                    Ok(payload) => match decode_json::<Response>(&payload) {
                        Ok(Response::AttachData { data }) => match base64::decode(&data) {
                            Ok(bytes) => AttachEvent::Data(bytes),
                            Err(_) => continue,
                        },
                        Ok(Response::AttachEnd { state }) => AttachEvent::End(state),
                        Ok(Response::Error(e)) => AttachEvent::Refused(e),
                        // Acks of input, resize and detach.
                        Ok(_) => continue,
                        Err(_) => AttachEvent::Closed,
                    },
                };
                let last = matches!(event, AttachEvent::End(_) | AttachEvent::Closed);
                if tx.send(event).await.is_err() || last {
                    return;
                }
            }
        });
        Ok((
            Self {
                job,
                writer,
                events,
                reader,
            },
            start,
        ))
    }

    /// The next push from the agent. Cancel-safe.
    pub async fn next(&mut self) -> AttachEvent {
        self.events.recv().await.unwrap_or(AttachEvent::Closed)
    }

    async fn send(&mut self, request: &Request) -> Result<(), AgentError> {
        let payload = encode_json(request).map_err(|e| AgentError::Protocol(e.to_string()))?;
        write_frame(&mut self.writer, &payload).await?;
        Ok(())
    }

    /// Type bytes into the terminal, in pieces the agent accepts.
    pub async fn input(&mut self, data: &[u8]) -> Result<(), AgentError> {
        for piece in data.chunks(MAX_INPUT_BYTES) {
            self.send(&Request::AttachInput {
                data: base64::encode(piece),
            })
            .await?;
        }
        Ok(())
    }

    /// Change the terminal's size.
    pub async fn resize(&mut self, rows: u16, cols: u16) -> Result<(), AgentError> {
        let job = self.job.clone();
        self.send(&Request::Resize { job, rows, cols }).await
    }

    /// Release the terminal; the job keeps running.
    pub async fn detach(mut self) {
        let _ = self.send(&Request::Detach).await;
        let _ = self.writer.shutdown().await;
    }
}

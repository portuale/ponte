//! A terminal view of a job: the agent's decoded lines (text plus style runs)
//! for a window the caller moves, instead of raw bytes. The frames arrive
//! when the agent has something new, so the stream is split as in
//! [`super::attach`]: a reader task decodes frames onto a channel, the session
//! writes `view_move`, `view_rate` and `view_close` on its own half.

use portuale_agent_proto::{
    Anchor, JobId, ProtocolError, Request, Response, ViewFrame, ViewId, ViewMoveRequest,
    ViewRateRequest, ViewRequest, decode_json, encode_json, read_frame, write_frame,
};
use tokio::io::{AsyncWriteExt, WriteHalf};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::{AgentError, AgentIo, Transport};

/// What the agent pushes to a view.
#[derive(Debug, PartialEq, Eq)]
pub enum ViewEvent {
    /// A frame: complete for a new window, changed lines otherwise.
    Frame(ViewFrame),
    /// The agent refused a request made on this session.
    Refused(ProtocolError),
    /// The connection to the agent ended.
    Closed,
}

/// An open view.
pub struct ViewSession {
    view: ViewId,
    writer: WriteHalf<Box<dyn AgentIo>>,
    events: mpsc::Receiver<ViewEvent>,
    reader: JoinHandle<()>,
}

impl Drop for ViewSession {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl ViewSession {
    /// Open a window on `job`. The first frame arrives through [`Self::next`].
    pub async fn open(
        transport: &Transport,
        job: JobId,
        anchor: Anchor,
        rows: u16,
        max_fps: u16,
    ) -> Result<Self, AgentError> {
        let mut stream = transport.connect().await?.into_inner();
        let request = encode_json(&Request::View(ViewRequest {
            job,
            anchor,
            rows,
            max_fps,
        }))
        .map_err(|e| AgentError::Protocol(e.to_string()))?;
        write_frame(&mut stream, &request).await?;
        let first: Response = decode_json(&read_frame(&mut stream).await?)
            .map_err(|e| AgentError::Protocol(e.to_string()))?;
        let view = match first {
            Response::View { view } => view,
            Response::Error(e) => return Err(AgentError::Agent(e)),
            other => {
                return Err(AgentError::Protocol(format!(
                    "unexpected response to `view`: {other:?}"
                )));
            }
        };
        let (mut read, writer) = tokio::io::split(stream);
        let (tx, events) = mpsc::channel(64);
        let reader = tokio::spawn(async move {
            loop {
                let event = match read_frame(&mut read).await {
                    Err(_) => ViewEvent::Closed,
                    Ok(payload) => match decode_json::<Response>(&payload) {
                        Ok(Response::ViewFrame(frame)) => ViewEvent::Frame(frame),
                        Ok(Response::Error(e)) => ViewEvent::Refused(e),
                        // Acks of move, rate and close.
                        Ok(_) => continue,
                        Err(_) => ViewEvent::Closed,
                    },
                };
                let closed = matches!(event, ViewEvent::Closed);
                if tx.send(event).await.is_err() || closed {
                    return;
                }
            }
        });
        Ok(Self {
            view,
            writer,
            events,
            reader,
        })
    }

    /// The next push from the agent. Cancel-safe.
    pub async fn next(&mut self) -> ViewEvent {
        self.events.recv().await.unwrap_or(ViewEvent::Closed)
    }

    async fn send(&mut self, request: &Request) -> Result<(), AgentError> {
        let payload = encode_json(request).map_err(|e| AgentError::Protocol(e.to_string()))?;
        write_frame(&mut self.writer, &payload).await?;
        Ok(())
    }

    /// Scroll the window; the agent answers with a complete frame.
    pub async fn move_to(&mut self, anchor: Anchor, rows: u16) -> Result<(), AgentError> {
        let view = self.view;
        self.send(&Request::ViewMove(ViewMoveRequest { view, anchor, rows }))
            .await
    }

    /// Change the frame rate (0: only on request).
    pub async fn rate(&mut self, max_fps: u16) -> Result<(), AgentError> {
        let view = self.view;
        self.send(&Request::ViewRate(ViewRateRequest { view, max_fps }))
            .await
    }

    /// Close the view.
    pub async fn close(mut self) {
        let view = self.view;
        let _ = self.send(&Request::ViewClose { view }).await;
        let _ = self.writer.shutdown().await;
    }
}

//! Request/response client for the agent protocol, generic over the stream.

use std::fmt;
use std::io;

use portuale_agent_proto::{
    FrameError, JobId, JobInfo, JobState, LogRequest, LogResponse, ProtocolError, Request,
    Response, RunRequest, ViewFrame, ViewId, ViewMoveRequest, ViewRateRequest, ViewRequest,
    decode_json, encode_json, read_frame, write_frame,
};
use tokio::io::{AsyncRead, AsyncWrite};

/// Everything that can go wrong talking to the agent.
#[derive(Debug)]
pub enum AgentError {
    /// The stream failed (connect, read, write, TLS handshake).
    Io(io::Error),
    /// Framing failure other than plain I/O: truncated or oversized frame.
    Frame(FrameError),
    /// The payload was not valid protocol JSON, or the response did not match
    /// the request.
    Protocol(String),
    /// The agent refused the request.
    Agent(ProtocolError),
    /// The peer does not speak a protocol version we know (ALPN mismatch).
    Version(String),
    /// The transport configuration is unusable (missing or bad files).
    Config(String),
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "agent I/O error: {e}"),
            Self::Frame(e) => write!(f, "agent framing error: {e}"),
            Self::Protocol(m) => write!(f, "agent protocol error: {m}"),
            Self::Agent(e) => write!(f, "agent refused the request: {e:?}"),
            Self::Version(m) => write!(f, "agent protocol version mismatch: {m}"),
            Self::Config(m) => write!(f, "agent configuration error: {m}"),
        }
    }
}

impl std::error::Error for AgentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Frame(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for AgentError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<FrameError> for AgentError {
    fn from(e: FrameError) -> Self {
        match e {
            FrameError::Io(e) => Self::Io(e),
            other => Self::Frame(other),
        }
    }
}

/// A client bound to one connection. Requests are strictly sequential: each
/// method sends one request and waits for its answer.
#[derive(Debug)]
pub struct AgentClient<S> {
    stream: S,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> AgentClient<S> {
    /// Wrap an already connected stream.
    pub fn new(stream: S) -> Self {
        Self { stream }
    }

    /// Give the stream back (e.g. to close it explicitly).
    pub fn into_inner(self) -> S {
        self.stream
    }

    async fn send(&mut self, request: &Request) -> Result<(), AgentError> {
        let payload = encode_json(request).map_err(|e| AgentError::Protocol(e.to_string()))?;
        write_frame(&mut self.stream, &payload).await?;
        Ok(())
    }

    /// Read one frame and decode it; an `error` response becomes
    /// [`AgentError::Agent`].
    async fn receive(&mut self) -> Result<Response, AgentError> {
        let payload = read_frame(&mut self.stream).await?;
        let response: Response =
            decode_json(&payload).map_err(|e| AgentError::Protocol(e.to_string()))?;
        match response {
            Response::Error(e) => Err(AgentError::Agent(e)),
            other => Ok(other),
        }
    }

    /// Send `request` and return the single response.
    pub async fn call(&mut self, request: &Request) -> Result<Response, AgentError> {
        self.send(request).await?;
        self.receive().await
    }

    fn unexpected(request: &str, got: &Response) -> AgentError {
        AgentError::Protocol(format!("unexpected response to `{request}`: {got:?}"))
    }

    /// `run`: queue a job and return its id.
    pub async fn run(&mut self, request: RunRequest) -> Result<JobId, AgentError> {
        match self.call(&Request::Run(request)).await? {
            Response::Run { job } => Ok(job),
            other => Err(Self::unexpected("run", &other)),
        }
    }

    /// `list`: every job the agent knows, newest first.
    pub async fn list(&mut self) -> Result<Vec<JobInfo>, AgentError> {
        match self.call(&Request::List).await? {
            Response::List { jobs } => Ok(jobs),
            other => Err(Self::unexpected("list", &other)),
        }
    }

    /// `get`: one job's record.
    pub async fn get(&mut self, job: JobId) -> Result<JobInfo, AgentError> {
        match self.call(&Request::Get { job }).await? {
            Response::Get { job } => Ok(job),
            other => Err(Self::unexpected("get", &other)),
        }
    }

    /// `cancel`: interrupt a job; returns its state right after.
    pub async fn cancel(&mut self, job: JobId) -> Result<JobState, AgentError> {
        match self.call(&Request::Cancel { job }).await? {
            Response::Cancel { state, .. } => Ok(state),
            other => Err(Self::unexpected("cancel", &other)),
        }
    }

    /// `log`: up to `len` raw PTY bytes of `job` starting at `from_byte`.
    pub async fn log(
        &mut self,
        job: JobId,
        from_byte: u64,
        len: u32,
    ) -> Result<LogResponse, AgentError> {
        let request = Request::Log(LogRequest {
            job,
            from_byte,
            len,
        });
        match self.call(&request).await? {
            Response::Log(log) => Ok(log),
            other => Err(Self::unexpected("log", &other)),
        }
    }

    /// `view`: open a terminal view; the agent answers with the id and then
    /// pushes the first full frame, which is returned too.
    pub async fn view_open(
        &mut self,
        request: ViewRequest,
    ) -> Result<(ViewId, ViewFrame), AgentError> {
        let view = match self.call(&Request::View(request)).await? {
            Response::View { view } => view,
            other => return Err(Self::unexpected("view", &other)),
        };
        let frame = self.next_view_frame().await?;
        Ok((view, frame))
    }

    /// Wait for the next pushed view frame.
    pub async fn next_view_frame(&mut self) -> Result<ViewFrame, AgentError> {
        match self.receive().await? {
            Response::ViewFrame(frame) => Ok(frame),
            other => Err(Self::unexpected("view frame", &other)),
        }
    }

    /// Send `request`, then read until `is_ack` accepts a response. View
    /// frames pushed in between are returned, not dropped.
    async fn acked(
        &mut self,
        name: &str,
        request: Request,
        is_ack: fn(&Response) -> bool,
    ) -> Result<Vec<ViewFrame>, AgentError> {
        self.send(&request).await?;
        let mut pushed = Vec::new();
        loop {
            match self.receive().await? {
                Response::ViewFrame(frame) => pushed.push(frame),
                other if is_ack(&other) => return Ok(pushed),
                other => return Err(Self::unexpected(name, &other)),
            }
        }
    }

    /// `view_move`; returns the frames that arrived before the ack.
    pub async fn view_move(
        &mut self,
        request: ViewMoveRequest,
    ) -> Result<Vec<ViewFrame>, AgentError> {
        self.acked("view_move", Request::ViewMove(request), |r| {
            matches!(r, Response::ViewMove)
        })
        .await
    }

    /// `view_rate`; returns the frames that arrived before the ack.
    pub async fn view_rate(
        &mut self,
        request: ViewRateRequest,
    ) -> Result<Vec<ViewFrame>, AgentError> {
        self.acked("view_rate", Request::ViewRate(request), |r| {
            matches!(r, Response::ViewRate)
        })
        .await
    }

    /// `view_close`; returns the frames that arrived before the ack.
    pub async fn view_close(&mut self, view: ViewId) -> Result<Vec<ViewFrame>, AgentError> {
        self.acked("view_close", Request::ViewClose { view }, |r| {
            matches!(r, Response::ViewClose)
        })
        .await
    }
}

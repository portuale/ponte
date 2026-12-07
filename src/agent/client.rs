//! Request/response client for the agent protocol, generic over the stream.

use std::fmt;
use std::io;

use portuale_agent_proto::{
    FrameError, JobEvent, JobId, JobInfo, JobState, LogRequest, LogResponse, MAX_INPUT_BYTES,
    ProtocolError, Request, Response, RunRequest, ViewFrame, ViewId, ViewMoveRequest,
    ViewRateRequest, ViewRequest, base64, decode_json, encode_json, read_frame, write_frame,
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

/// What `attach` found: a live terminal, or a job that is already over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attached {
    /// The terminal is attached; raw output follows ([`AttachOutput`]).
    Screen {
        /// Terminal height in rows.
        rows: u16,
        /// Terminal width in columns.
        cols: u16,
        /// The current screen as formatted text, so the client starts right.
        screen: String,
    },
    /// The job was not running: nothing is attached.
    Ended(JobState),
}

/// One push on an attached connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachOutput {
    /// Raw terminal bytes.
    Data(Vec<u8>),
    /// The job ended and the attachment is over.
    End(JobState),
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

    /// Send `request`, then read until `is_ack` accepts a response. Every
    /// response in between goes through `take`: what it keeps is returned,
    /// anything else is a protocol error.
    async fn acked_with<T>(
        &mut self,
        name: &str,
        request: Request,
        is_ack: fn(&Response) -> bool,
        take: fn(Response) -> Result<T, Box<Response>>,
    ) -> Result<Vec<T>, AgentError> {
        self.send(&request).await?;
        let mut pushed = Vec::new();
        loop {
            let response = self.receive().await?;
            if is_ack(&response) {
                return Ok(pushed);
            }
            match take(response) {
                Ok(item) => pushed.push(item),
                Err(other) => return Err(Self::unexpected(name, &other)),
            }
        }
    }

    /// [`Self::acked_with`] for requests that may see view frames pushed
    /// before the ack: they are returned, not dropped.
    async fn acked(
        &mut self,
        name: &str,
        request: Request,
        is_ack: fn(&Response) -> bool,
    ) -> Result<Vec<ViewFrame>, AgentError> {
        self.acked_with(name, request, is_ack, |r| match r {
            Response::ViewFrame(frame) => Ok(frame),
            other => Err(Box::new(other)),
        })
        .await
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

    /// `input`: type raw bytes into a running job's terminal (at most
    /// [`MAX_INPUT_BYTES`]; larger input is refused here, not sent).
    pub async fn input(&mut self, job: JobId, data: &[u8]) -> Result<(), AgentError> {
        if data.len() > MAX_INPUT_BYTES {
            return Err(AgentError::Protocol(format!(
                "input of {} bytes exceeds the {MAX_INPUT_BYTES} byte limit",
                data.len()
            )));
        }
        let request = Request::Input {
            job,
            data: base64::encode(data),
        };
        match self.call(&request).await? {
            Response::Input { .. } => Ok(()),
            other => Err(Self::unexpected("input", &other)),
        }
    }

    /// `answer`: write one line of text (plus the newline the agent adds)
    /// to a running job's terminal.
    pub async fn answer(&mut self, job: JobId, text: impl Into<String>) -> Result<(), AgentError> {
        match self
            .call(&Request::Answer {
                job,
                text: text.into(),
            })
            .await?
        {
            Response::Answer { .. } => Ok(()),
            other => Err(Self::unexpected("answer", &other)),
        }
    }

    /// `resize`: change a running job's terminal; returns `(rows, cols)` as
    /// applied.
    pub async fn resize(
        &mut self,
        job: JobId,
        rows: u16,
        cols: u16,
    ) -> Result<(u16, u16), AgentError> {
        match self.call(&Request::Resize { job, rows, cols }).await? {
            Response::Resize { rows, cols, .. } => Ok((rows, cols)),
            other => Err(Self::unexpected("resize", &other)),
        }
    }

    /// `subscribe_events`: from now on the connection also receives job
    /// events ([`Self::next_event`]), for one job or for all. Use a
    /// connection of its own for this: events pushed while another request
    /// waits for its answer would be a protocol error there.
    pub async fn subscribe_events(&mut self, job: Option<JobId>) -> Result<(), AgentError> {
        match self.call(&Request::SubscribeEvents { job }).await? {
            Response::SubscribeEvents => Ok(()),
            other => Err(Self::unexpected("subscribe_events", &other)),
        }
    }

    /// Wait for the next pushed job event. [`JobEvent::Lagged`] means the
    /// agent cut the subscription: resync with `list` and subscribe again.
    pub async fn next_event(&mut self) -> Result<JobEvent, AgentError> {
        match self.receive().await? {
            Response::Event(event) => Ok(event),
            other => Err(Self::unexpected("event", &other)),
        }
    }

    /// `unsubscribe_events`; returns the events that arrived before the ack.
    pub async fn unsubscribe_events(&mut self) -> Result<Vec<JobEvent>, AgentError> {
        self.acked_with(
            "unsubscribe_events",
            Request::UnsubscribeEvents,
            |r| matches!(r, Response::UnsubscribeEvents),
            |r| match r {
                Response::Event(event) => Ok(event),
                other => Err(Box::new(other)),
            },
        )
        .await
    }

    /// `attach`: take the job's terminal in raw mode. The second client to
    /// ask for the same job gets [`ProtocolError::Busy`].
    pub async fn attach(&mut self, job: JobId) -> Result<Attached, AgentError> {
        match self.call(&Request::Attach { job }).await? {
            Response::Attach { rows, cols, screen } => Ok(Attached::Screen { rows, cols, screen }),
            Response::AttachEnd { state } => Ok(Attached::Ended(state)),
            other => Err(Self::unexpected("attach", &other)),
        }
    }

    /// Wait for the next push of an attached terminal.
    pub async fn next_attach(&mut self) -> Result<AttachOutput, AgentError> {
        Self::attach_output(self.receive().await?)
    }

    fn attach_output(response: Response) -> Result<AttachOutput, AgentError> {
        match response {
            Response::AttachData { data } => base64::decode(&data)
                .map(AttachOutput::Data)
                .map_err(|e| AgentError::Protocol(format!("bad attach data: {e:?}"))),
            Response::AttachEnd { state } => Ok(AttachOutput::End(state)),
            other => Err(Self::unexpected("attach output", &other)),
        }
    }

    /// `attach_input`: type raw bytes into the attached terminal (at most
    /// [`MAX_INPUT_BYTES`]); returns the output that arrived before the ack.
    pub async fn attach_input(&mut self, data: &[u8]) -> Result<Vec<AttachOutput>, AgentError> {
        if data.len() > MAX_INPUT_BYTES {
            return Err(AgentError::Protocol(format!(
                "input of {} bytes exceeds the {MAX_INPUT_BYTES} byte limit",
                data.len()
            )));
        }
        self.acked_attach(
            "attach_input",
            Request::AttachInput {
                data: base64::encode(data),
            },
            |r| matches!(r, Response::Input { .. }),
        )
        .await
    }

    /// `detach`: release the terminal (the job keeps running); returns the
    /// output that arrived before the ack.
    pub async fn detach(&mut self) -> Result<Vec<AttachOutput>, AgentError> {
        self.acked_attach("detach", Request::Detach, |r| matches!(r, Response::Detach))
            .await
    }

    async fn acked_attach(
        &mut self,
        name: &str,
        request: Request,
        is_ack: fn(&Response) -> bool,
    ) -> Result<Vec<AttachOutput>, AgentError> {
        let pushed = self
            .acked_with(name, request, is_ack, |r| match r {
                Response::AttachData { .. } | Response::AttachEnd { .. } => Ok(r),
                other => Err(Box::new(other)),
            })
            .await?;
        pushed.into_iter().map(Self::attach_output).collect()
    }
}

impl AgentError {
    /// A sentence for the person who started the job (the log of a job the
    /// agent refused, the `error` of the job record).
    pub fn user_message(&self) -> String {
        match self {
            Self::Agent(ProtocolError::NotAllowed) => {
                "l'agent non ammette questo comando".to_owned()
            }
            Self::Agent(ProtocolError::Invalid) => "l'agent ha rifiutato la richiesta".to_owned(),
            Self::Agent(ProtocolError::InvalidArg(a)) => {
                format!(
                    "argomento {} «{}» rifiutato: {}",
                    a.index, a.token, a.reason
                )
            }
            Self::Agent(ProtocolError::Refused { reason }) => {
                format!("l'agent rifiuta: {reason}")
            }
            Self::Agent(ProtocolError::Busy) => "l'agent è occupato".to_owned(),
            other => other.to_string(),
        }
    }
}

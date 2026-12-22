//! Run one job on the agent and mirror its output into a local log file, so
//! that everything that already reads `$JOB_DIR/<id>.log` (the SSE tail, the
//! download, the job pages) keeps working whether the job ran here or there.
//!
//! Output comes from `log` (raw PTY bytes by offset) and is cleaned on the
//! way ([`PtyCleaner`]: no escape sequences, plain newlines): the job pages
//! show the file as text. The raw bytes stay in the agent. The state comes from
//! `get`, polled once a second and sooner when a `subscribe_events`
//! connection reports something (that connection lives in its own task: its
//! pushes must not interleave with the answers of the polling one). A
//! connection that breaks is reopened: the job lives in the agent, not in the
//! connection, so ponte never gives up on a job it started.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use portuale_agent_proto::{JobEvent, JobId, JobInfo, JobState, ProtocolError, RunRequest};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Notify, oneshot};

use super::{AgentClient, AgentError, AgentIo, Transport};

/// Terminal size every job gets (the agent's own default).
const ROWS: u16 = 48;
const COLS: u16 = 160;
/// Bytes asked from `log` at a time.
const LOG_CHUNK: u32 = 16 * 1024;
/// Longest wait between two looks at the job.
const POLL: Duration = Duration::from_secs(1);
/// Longest wait, after the job ended, for the events still on their way.
const DRAIN: Duration = Duration::from_secs(1);
/// Wait before reopening a broken connection.
const RECONNECT: Duration = Duration::from_secs(2);

type Client = AgentClient<Box<dyn AgentIo>>;

/// How the job ended on the agent.
#[derive(Debug, PartialEq, Eq)]
pub enum AgentOutcome {
    /// The job reached a final state.
    Finished {
        /// `Done`, `Failed` or `Cancelled`.
        state: JobState,
        /// The child's exit code, if the agent recorded one.
        exit: Option<i32>,
    },
    /// The job never started or the agent lost it; the text says why.
    Failed(String),
}

/// Turns raw PTY output into plain text, one chunk at a time: escape
/// sequences (colours, cursor movement, window titles) are dropped, `\r\n`
/// becomes `\n` and a lone `\r` (a progress line rewriting itself) starts a
/// new line. State carries over between chunks, so a sequence cut by a chunk
/// boundary is still dropped whole. Other bytes, UTF-8 included, pass
/// through untouched.
#[derive(Debug, Default)]
pub struct PtyCleaner {
    state: CleanState,
    pending_cr: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum CleanState {
    #[default]
    Text,
    /// After `ESC`.
    Esc,
    /// Inside `ESC [ ...` until a final byte `@`..`~`.
    Csi,
    /// Inside `ESC ] ...` until `BEL` or `ESC \`.
    Osc,
    /// Inside an OSC, just after an `ESC`.
    OscEsc,
    /// After `ESC (`, `ESC )` and the like: one more byte to swallow.
    Charset,
}

impl PtyCleaner {
    /// The text of `chunk`, in order.
    pub fn clean(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(chunk.len());
        for &byte in chunk {
            match self.state {
                CleanState::Text => match byte {
                    0x1b => self.state = CleanState::Esc,
                    b'\r' => {
                        if self.pending_cr {
                            out.push(b'\n');
                        }
                        self.pending_cr = true;
                    }
                    b'\n' => {
                        self.pending_cr = false;
                        out.push(b'\n');
                    }
                    _ => {
                        if self.pending_cr {
                            out.push(b'\n');
                            self.pending_cr = false;
                        }
                        out.push(byte);
                    }
                },
                CleanState::Esc => {
                    self.state = match byte {
                        b'[' => CleanState::Csi,
                        b']' => CleanState::Osc,
                        b'(' | b')' | b'*' | b'+' | b'#' => CleanState::Charset,
                        _ => CleanState::Text,
                    };
                }
                CleanState::Csi => {
                    if (0x40..=0x7e).contains(&byte) {
                        self.state = CleanState::Text;
                    }
                }
                CleanState::Osc => match byte {
                    0x07 => self.state = CleanState::Text,
                    0x1b => self.state = CleanState::OscEsc,
                    _ => {}
                },
                CleanState::OscEsc => {
                    self.state = if byte == b'\\' {
                        CleanState::Text
                    } else {
                        CleanState::Osc
                    };
                }
                CleanState::Charset => self.state = CleanState::Text,
            }
        }
        out
    }
}

/// Is `state` one the job never leaves?
fn is_final(state: JobState) -> bool {
    matches!(
        state,
        JobState::Done | JobState::Failed | JobState::Cancelled
    )
}

/// Errors worth reopening the connection for (the stream broke), as opposed
/// to the agent answering "no".
fn is_transport(error: &AgentError) -> bool {
    matches!(error, AgentError::Io(_) | AgentError::Frame(_))
}

/// What the caller wants to know while the job runs.
pub struct Hooks {
    /// Called once with the job's id on the agent.
    pub started: Box<dyn FnOnce(&str) + Send>,
    /// Called with every event line the job writes (`plan`, `pkg_start`,
    /// `phase`, `prompt`, ...), exactly as written.
    pub event: Arc<dyn Fn(&str) + Send + Sync>,
}

/// Submit `argv` and follow the job to its end. `cancel` sends one `^C` when
/// it fires; the wait for the job to end has no time limit.
pub async fn run(
    transport: &Transport,
    argv: Vec<String>,
    user_extra: Option<Vec<usize>>,
    log_path: &Path,
    mut cancel: oneshot::Receiver<()>,
    hooks: Hooks,
) -> AgentOutcome {
    let mut client = match transport.connect().await {
        Ok(client) => client,
        Err(e) => return AgentOutcome::Failed(format!("agent non raggiungibile: {e}")),
    };
    let request = RunRequest {
        argv,
        user_extra,
        cols: COLS,
        rows: ROWS,
        env_allow: None,
    };
    let job = match client.run(request).await {
        Ok(job) => job,
        Err(e) => return AgentOutcome::Failed(e.user_message()),
    };
    let Ok(mut log) = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .await
    else {
        return AgentOutcome::Failed(format!("cannot open log {}", log_path.display()));
    };

    (hooks.started)(job.as_str());
    let wake = Arc::new(Notify::new());
    let mut watcher = tokio::spawn(watch_events(
        transport.clone(),
        job.clone(),
        wake.clone(),
        hooks.event,
    ));
    let mut offset = 0u64;
    let mut cleaner = PtyCleaner::default();
    let mut cancel_pending = false;
    let mut cancel_open = true;
    let outcome = loop {
        if cancel_pending {
            match client.cancel(job.clone()).await {
                Ok(_) | Err(AgentError::Agent(_)) => cancel_pending = false,
                Err(_) => {}
            }
        }
        let step = follow_once(&mut client, &job, &mut offset, &mut cleaner, &mut log).await;
        match step {
            Ok(Some(info)) => {
                break AgentOutcome::Finished {
                    state: info.state,
                    exit: info.exit,
                };
            }
            Ok(None) => {}
            Err(e) if is_transport(&e) => {
                tokio::time::sleep(RECONNECT).await;
                if let Ok(fresh) = transport.connect().await {
                    client = fresh;
                }
                continue;
            }
            Err(AgentError::Agent(ProtocolError::Invalid)) => {
                break AgentOutcome::Failed(
                    "l'agent non conosce più il job (è stato rimosso o riavviato)".to_owned(),
                );
            }
            Err(e) => break AgentOutcome::Failed(e.user_message()),
        }
        tokio::select! {
            fired = &mut cancel, if cancel_open => {
                cancel_open = false;
                // A dropped sender is not a cancel request.
                cancel_pending = fired.is_ok();
            }
            () = wake.notified() => {}
            () = tokio::time::sleep(POLL) => {}
        }
    };
    // The last events (`remote_error`, `remote_summary`) arrive just before the
    // final state: let the watcher reach it. A subscription opened after the
    // job ended never sees one, hence the bound.
    if tokio::time::timeout(DRAIN, &mut watcher).await.is_err() {
        watcher.abort();
    }
    let _ = log.flush().await;
    outcome
}

/// Copy the new output, then look at the job. `Some` once it is final and
/// every byte of its output has been copied.
async fn follow_once(
    client: &mut Client,
    job: &JobId,
    offset: &mut u64,
    cleaner: &mut PtyCleaner,
    log: &mut tokio::fs::File,
) -> Result<Option<JobInfo>, AgentError> {
    // Ask the state first: output written after this look is still picked up
    // by the copy below, which only stops when it reaches the end.
    let info = client.get(job.clone()).await?;
    loop {
        let chunk = match client.log(job.clone(), *offset, LOG_CHUNK).await {
            Ok(chunk) => chunk,
            // An orphaned job has no output to read; anything else the agent
            // refuses is not worth failing the job for.
            Err(AgentError::Agent(_)) => break,
            Err(e) => return Err(e),
        };
        if chunk.data.is_empty() {
            break;
        }
        let len = chunk.data.len() as u64;
        if log.write_all(&cleaner.clean(&chunk.data)).await.is_err() {
            break;
        }
        *offset += len;
        if *offset >= chunk.total_bytes {
            break;
        }
    }
    let _ = log.flush().await;
    Ok(is_final(info.state).then_some(info))
}

/// Wake the follower when the agent reports something about `job`. Ends on
/// the final state, the first error or `Lagged`: the follower then just polls.
async fn watch_events(
    transport: Transport,
    job: JobId,
    wake: Arc<Notify>,
    on_line: Arc<dyn Fn(&str) + Send + Sync>,
) {
    let Ok(mut client) = transport.connect().await else {
        return;
    };
    if client.subscribe_events(Some(job)).await.is_err() {
        return;
    }
    loop {
        match client.next_event().await {
            Ok(JobEvent::Lagged) | Err(_) => return,
            Ok(JobEvent::Raw { line, .. }) => {
                on_line(&line);
                wake.notify_one();
            }
            Ok(JobEvent::State { state, .. }) if is_final(state) => {
                wake.notify_one();
                return;
            }
            Ok(_) => wake.notify_one(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean_in_chunks(input: &[u8], size: usize) -> String {
        let mut cleaner = PtyCleaner::default();
        let bytes: Vec<u8> = input
            .chunks(size)
            .flat_map(|chunk| cleaner.clean(chunk))
            .collect();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn drops_escape_sequences_and_normalises_newlines() {
        let raw = b"\x1b[32;1m * \x1b[39;49;00mok\r\n\x1b]0;title\x07next\x1b]2;t\x1b\\\r\nlast";
        let want = " * ok\nnext\nlast";
        assert_eq!(clean_in_chunks(raw, raw.len()), want);
        // Every possible cut gives the same text.
        for size in 1..raw.len() {
            assert_eq!(clean_in_chunks(raw, size), want, "chunk size {size}");
        }
    }

    #[test]
    fn lone_carriage_return_starts_a_new_line() {
        assert_eq!(clean_in_chunks(b"10%\r20%\r\nok", 3), "10%\n20%\nok");
        assert_eq!(clean_in_chunks(b"a\r\rb", 2), "a\n\nb");
    }

    #[test]
    fn utf8_and_charset_selection_pass_correctly() {
        assert_eq!(clean_in_chunks("àé\x1b(Bü\n".as_bytes(), 1), "àéü\n");
    }
}

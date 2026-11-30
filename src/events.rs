//! Live log tail for `GET /api/v1/events?job=`: an axum `Sse` stream.
//!
//! The stream polls the job log file every [`crate::jobs::SSE_POLL_MS`]
//! and yields each new chunk as one SSE `data:` event. It ends once the
//! job is terminal and the file is drained, so a finished job's stream
//! always closes (the polling fallback `GET .../log` covers clients that
//! cannot hold SSE). Reads are small blocking file reads inside `poll`;
//! log files stay tiny (CLI output), so no thread pool is involved.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::response::sse::Event;
use futures_core::Stream;

use crate::jobs::{JobManager, SSE_POLL_MS};

/// How much is read from the log per poll wakeup.
const CHUNK_BYTES: usize = 64 * 1024;

/// Polling tail of one job log: yields new bytes as SSE events.
pub struct LogTail {
    path: PathBuf,
    jobs: JobManager,
    id: String,
    offset: u64,
    sleep: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl LogTail {
    /// Tail `jobs`' log for `id` starting at `offset`. The caller checked
    /// the job exists; a missing log file reads as empty until written.
    pub fn new(jobs: JobManager, id: String, path: PathBuf, offset: u64) -> Self {
        Self {
            path,
            jobs,
            id,
            offset,
            sleep: None,
        }
    }
}

impl Stream for LogTail {
    type Item = Result<Event, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // Blocking but tiny: one seek plus at most `CHUNK_BYTES`.
        let chunk = (|| -> std::io::Result<Vec<u8>> {
            let mut file = match std::fs::File::open(&self.path) {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(Vec::new());
                }
                Err(e) => return Err(e),
            };
            file.seek(SeekFrom::Start(self.offset))?;
            let mut buf = vec![0u8; CHUNK_BYTES];
            let n = file.read(&mut buf)?;
            buf.truncate(n);
            Ok(buf)
        })();
        match chunk {
            Ok(bytes) if !bytes.is_empty() => {
                self.offset += bytes.len() as u64;
                let text = String::from_utf8_lossy(&bytes).into_owned();
                Poll::Ready(Some(Ok(Event::default().data(text))))
            }
            Ok(_) => {
                let terminal = self
                    .jobs
                    .get(&self.id)
                    .is_none_or(|job| job.status.is_terminal());
                if terminal {
                    return Poll::Ready(None);
                }
                if self.sleep.is_none() {
                    self.sleep = Some(Box::pin(tokio::time::sleep(Duration::from_millis(
                        SSE_POLL_MS,
                    ))));
                }
                let sleep = self.sleep.as_mut().expect("sleep just armed");
                match sleep.as_mut().poll(cx) {
                    Poll::Ready(()) => {
                        self.sleep = None;
                        // Re-poll now that the interval elapsed.
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    }
                    Poll::Pending => Poll::Pending,
                }
            }
            Err(e) => Poll::Ready(Some(Err(e))),
        }
    }
}

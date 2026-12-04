//! Read-only `portuale` subprocess runner.
//!
//! Every invocation uses `tokio::process::Command` with a vectorized argv and
//! no shell. Reads carry a caller-supplied timeout (the child is killed on
//! expiry) and stdout is capped so a pathological CLI cannot OOM the daemon.

use std::process::Stdio;
use std::time::Duration;

use std::os::fd::AsRawFd;

use tokio::io::{AsyncBufReadExt, AsyncReadExt};

use crate::progress::{self, CHILD_EVENT_FD, Live};

/// Maximum captured stdout per read: 16 MiB. Anything larger is rejected with
/// [`CliError::TooLarge`] instead of being buffered.
pub const MAX_STDOUT_BYTES: u64 = 16 * 1024 * 1024;

/// Captured result of a finished read subprocess. A non-zero `exit` is still
/// `Ok`: callers classify CLI failures (HTTP 500/409/422) themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub exit: i32,
}

/// Failure modes of [`run_read`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliError {
    /// Spawn failed (missing binary, empty argv, ...). Carries the cause.
    Spawn(String),
    /// The subprocess did not finish within `timeout_ms`; it was killed.
    Timeout,
    /// Stdout exceeded [`MAX_STDOUT_BYTES`]; the child was killed.
    TooLarge,
    /// A captured stream was not UTF-8. Names the stream.
    InvalidUtf8(&'static str),
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(cause) => write!(f, "failed to spawn portuale: {cause}"),
            Self::Timeout => write!(f, "portuale read timed out"),
            Self::TooLarge => write!(f, "portuale output exceeded size cap"),
            Self::InvalidUtf8(stream) => write!(f, "portuale {stream} is not UTF-8"),
        }
    }
}

impl std::error::Error for CliError {}

/// Run `argv` (`argv[0]` is the program) without a shell and capture it.
///
/// Never spawns a shell: each element is one exec argument. Kills the child
/// on timeout or when stdout exceeds [`MAX_STDOUT_BYTES`].
pub async fn run_read(argv: &[String], timeout_ms: u64) -> Result<Output, CliError> {
    run_read_events(argv, timeout_ms, None).await
}

/// Longest stderr line published to `events`, in characters.
pub const STDERR_LINE_CHARS: usize = 200;

/// Finds the latest non-empty stderr line while the stream is read (`\n`
/// and `\r` both end a line, so progress-style rewrites count). Only the
/// current line is buffered, capped, never the whole stream.
#[derive(Default)]
struct LineTracker {
    cur: Vec<u8>,
    last: Option<String>,
}

impl LineTracker {
    /// Feed a chunk; `true` when the latest line changed.
    fn feed(&mut self, chunk: &[u8]) -> bool {
        let mut changed = false;
        for &b in chunk {
            if b == b'\n' || b == b'\r' {
                let line = String::from_utf8_lossy(&self.cur);
                let line = line.trim();
                if !line.is_empty() {
                    self.last = Some(line.chars().take(STDERR_LINE_CHARS).collect());
                    changed = true;
                }
                self.cur.clear();
            } else if self.cur.len() < 4 * STDERR_LINE_CHARS {
                self.cur.push(b);
            }
        }
        changed
    }
}

/// Like [`run_read`], and with `events` set the child also gets an event
/// pipe (`PORTUALE_EVENT_FD`, backlog P3): every `progress` line it writes
/// replaces the value in `events`, so a watcher sees only the latest one;
/// the latest non-empty stderr line is published there too (backlog P22).
/// Without the variable portuale's cost and output are unchanged.
pub async fn run_read_events(
    argv: &[String],
    timeout_ms: u64,
    events: Option<tokio::sync::watch::Sender<Live>>,
) -> Result<Output, CliError> {
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| CliError::Spawn("empty argv: no program to run".to_owned()))?;
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // The write end stays alive until the child is spawned; dropping it
    // afterwards makes the reader see EOF when the child exits.
    let mut write_end = None;
    let mut reader = None;
    let stderr_sender = events.clone();
    if let Some(sender) = events {
        let (tx, rx) =
            tokio::net::unix::pipe::pipe().map_err(|e| CliError::Spawn(e.to_string()))?;
        let fd = tx
            .into_blocking_fd()
            .map_err(|e| CliError::Spawn(e.to_string()))?;
        let raw = fd.as_raw_fd();
        command.env("PORTUALE_EVENT_FD", CHILD_EVENT_FD.to_string());
        // SAFETY: only async-signal-safe calls (`dup2`, `fcntl`) between
        // fork and exec. `dup2` clears close-on-exec on the new descriptor;
        // when it is already the right number it is cleared explicitly.
        unsafe {
            command.pre_exec(move || {
                if raw == CHILD_EVENT_FD {
                    let flags = libc::fcntl(raw, libc::F_GETFD);
                    if flags < 0 || libc::fcntl(raw, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                } else if libc::dup2(raw, CHILD_EVENT_FD) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        write_end = Some(fd);
        reader = Some((rx, sender));
    }
    let spawned = command.spawn();
    drop(write_end);
    let mut child = spawned.map_err(|e| CliError::Spawn(e.to_string()))?;
    let events_task = reader.map(|(rx, sender)| {
        tokio::spawn(async move {
            let mut lines = tokio::io::BufReader::new(rx).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(p) = progress::parse_line(&line) {
                    sender.send_modify(|l| l.progress = Some(p));
                }
            }
        })
    });
    let mut stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    // Cap stdout via `take`: only `MAX+1` bytes are ever buffered, so the
    // oversize case is detected without holding the whole stream. Stderr
    // drains in a background task: once the capped read stops draining
    // stdout, a chatty child would block on a full pipe and stderr would
    // never EOF, deadlocking a plain `join!`.
    let work = async {
        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stderr_pipe {
                let mut tracker = LineTracker::default();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = pipe
                        .read(&mut chunk)
                        .await
                        .map_err(|e| CliError::Spawn(e.to_string()))?;
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(tx) = &stderr_sender
                        && tracker.feed(&chunk[..n])
                    {
                        let line = tracker.last.clone();
                        tx.send_modify(|l| l.stderr_line = line);
                    }
                }
            }
            Ok::<Vec<u8>, CliError>(buf)
        });
        let mut stdout_buf = Vec::new();
        if let Some(pipe) = stdout_pipe.as_mut() {
            pipe.take(MAX_STDOUT_BYTES + 1)
                .read_to_end(&mut stdout_buf)
                .await
                .map_err(|e| CliError::Spawn(e.to_string()))?;
        }
        if stdout_buf.len() as u64 > MAX_STDOUT_BYTES {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let _ = stderr_task.await;
            return Err(CliError::TooLarge);
        }
        let stdout = String::from_utf8(stdout_buf).map_err(|_| CliError::InvalidUtf8("stdout"))?;
        let status = child
            .wait()
            .await
            .map_err(|e| CliError::Spawn(e.to_string()))?;
        let stderr_buf = stderr_task
            .await
            .map_err(|e| CliError::Spawn(e.to_string()))??;
        let stderr = String::from_utf8(stderr_buf).map_err(|_| CliError::InvalidUtf8("stderr"))?;
        // `None` means killed by signal; surfacing -1 keeps `exit` total.
        Ok(Output {
            stdout,
            stderr,
            exit: status.code().unwrap_or(-1),
        })
    };

    let outcome = match tokio::time::timeout(Duration::from_millis(timeout_ms), work).await {
        Ok(result) => result,
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            Err(CliError::Timeout)
        }
    };
    if let Some(mut task) = events_task {
        // The child is gone: the pipe reaches EOF once its last lines are
        // read. Do not wait for a descendant that kept the write end open.
        if tokio::time::timeout(Duration::from_millis(200), &mut task)
            .await
            .is_err()
        {
            task.abort();
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn latest_progress_line_reaches_the_watcher() {
        let (tx, rx) = tokio::sync::watch::channel(Live::default());
        let script = r#"printf '%s\n' '{"ev":"progress","phase":"resolve","nodes":1,"deps":2,"restarts":0,"max_restarts":20,"elapsed_ms":250}' >&"$PORTUALE_EVENT_FD"; printf '%s\n' '{"ev":"progress","phase":"order","nodes":9,"deps":8,"restarts":1,"max_restarts":20,"elapsed_ms":500}' >&"$PORTUALE_EVENT_FD"; echo done"#;
        let out = run_read_events(&s(&["sh", "-c", script]), 10_000, Some(tx))
            .await
            .unwrap();
        assert_eq!(out.stdout, "done\n");
        let last = rx.borrow().progress.clone().expect("a progress value");
        assert_eq!((last.phase.as_str(), last.nodes), ("order", 9));
    }

    #[tokio::test]
    async fn latest_stderr_line_is_published_while_the_child_runs() {
        let (tx, rx) = tokio::sync::watch::channel(Live::default());
        let script = "echo first >&2; printf '\\n  \\n[gentoo] Local copy of remote index\\n' >&2; sleep 1; echo out";
        let run = tokio::spawn(async move {
            run_read_events(&s(&["sh", "-c", script]), 10_000, Some(tx)).await
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            rx.borrow().stderr_line.as_deref(),
            Some("[gentoo] Local copy of remote index")
        );
        let out = run.await.unwrap().unwrap();
        // The captured output is unchanged by the streaming.
        assert_eq!(out.stdout, "out\n");
        assert_eq!(
            out.stderr,
            "first\n\n  \n[gentoo] Local copy of remote index\n"
        );
    }

    #[test]
    fn line_tracker_caps_and_splits_on_cr() {
        let mut t = LineTracker::default();
        assert!(!t.feed(b"partial"));
        assert!(t.feed(b" line\r  \n"));
        assert_eq!(t.last.as_deref(), Some("partial line"));
        let long = format!("{}\n", "é".repeat(500));
        assert!(t.feed(long.as_bytes()));
        assert_eq!(t.last.as_ref().unwrap().chars().count(), STDERR_LINE_CHARS);
        assert!(t.feed(b"bad \xff byte\n"));
        assert!(t.last.as_deref().unwrap().contains('\u{fffd}'));
    }

    #[tokio::test]
    async fn without_events_the_variable_is_absent() {
        let out = run_read(&s(&["sh", "-c", "echo ${PORTUALE_EVENT_FD:-none}"]), 10_000)
            .await
            .unwrap();
        assert_eq!(out.stdout, "none\n");
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    #[tokio::test]
    async fn caps_huge_stdout_without_oom() {
        // ~20 MiB of NUL bytes, over the 16 MiB cap: must fail cleanly.
        let out = run_read(&s(&["head", "-c", "20000000", "/dev/zero"]), 10_000).await;
        assert_eq!(out.unwrap_err(), CliError::TooLarge);
    }

    #[tokio::test]
    async fn runs_simple_command_successfully() {
        let out = run_read(&s(&["echo", "hello"]), 10_000).await.unwrap();
        assert_eq!(out.stdout, "hello\n");
        assert_eq!(out.exit, 0);
    }

    #[tokio::test]
    async fn nonzero_exit_is_ok_output() {
        let out = run_read(&s(&["false"]), 10_000).await.unwrap();
        assert_eq!(out.exit, 1);
    }

    #[tokio::test]
    async fn times_out_and_kills_slow_child() {
        let out = run_read(&s(&["sleep", "30"]), 200).await;
        assert_eq!(out.unwrap_err(), CliError::Timeout);
    }

    #[tokio::test]
    async fn empty_argv_is_spawn_error() {
        assert!(matches!(
            run_read(&[], 1_000).await.unwrap_err(),
            CliError::Spawn(_)
        ));
    }

    #[tokio::test]
    async fn missing_binary_is_spawn_error() {
        assert!(matches!(
            run_read(&s(&["/nonexistent-ponte-test-bin"]), 1_000)
                .await
                .unwrap_err(),
            CliError::Spawn(_)
        ));
    }
}

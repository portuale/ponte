//! Read-only `portuale` subprocess runner.
//!
//! Every invocation uses `tokio::process::Command` with a vectorized argv and
//! no shell. Reads carry a caller-supplied timeout (the child is killed on
//! expiry) and stdout is capped so a pathological CLI cannot OOM the daemon.

use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;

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
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| CliError::Spawn("empty argv: no program to run".to_owned()))?;
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| CliError::Spawn(e.to_string()))?;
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
                pipe.read_to_end(&mut buf)
                    .await
                    .map_err(|e| CliError::Spawn(e.to_string()))?;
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

    match tokio::time::timeout(Duration::from_millis(timeout_ms), work).await {
        Ok(result) => result,
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            Err(CliError::Timeout)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            run_read(&s(&["/nonexistent-banchina-test-bin"]), 1_000)
                .await
                .unwrap_err(),
            CliError::Spawn(_)
        ));
    }
}

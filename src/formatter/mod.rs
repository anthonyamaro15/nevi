//! External formatter support
//!
//! Runs external formatters (biome, prettier, black, etc.) via stdin/stdout

use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::config::FormatterConfig;

/// Default timeout for formatters (5 seconds)
const DEFAULT_TIMEOUT_SECS: u64 = 5;
const MAX_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

/// Errors that can occur during formatting
#[derive(Debug)]
pub enum FormatterError {
    /// Failed to spawn the formatter process
    SpawnFailed(std::io::Error),
    /// Formatter command not found
    CommandNotFound(String),
    /// Formatter process failed with non-zero exit code
    CommandFailed {
        stderr: String,
        exit_code: Option<i32>,
    },
    /// Formatter output was not valid UTF-8
    InvalidUtf8,
    /// Formatter timed out
    Timeout,
    /// Combined stdout and stderr exceeded the capture limit
    OutputLimitExceeded,
    /// Failed to write to stdin
    StdinWriteFailed(std::io::Error),
}

impl std::fmt::Display for FormatterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FormatterError::SpawnFailed(e) => write!(f, "Failed to start formatter: {}", e),
            FormatterError::CommandNotFound(cmd) => write!(f, "Formatter not found: {}", cmd),
            FormatterError::CommandFailed { stderr, exit_code } => {
                if let Some(code) = exit_code {
                    write!(f, "Formatter failed (exit {}): {}", code, stderr.trim())
                } else {
                    write!(f, "Formatter failed: {}", stderr.trim())
                }
            }
            FormatterError::InvalidUtf8 => write!(f, "Formatter output was not valid UTF-8"),
            FormatterError::Timeout => write!(f, "Formatter timed out"),
            FormatterError::OutputLimitExceeded => write!(
                f,
                "Formatter output exceeded the {} MiB limit",
                MAX_OUTPUT_BYTES / (1024 * 1024)
            ),
            FormatterError::StdinWriteFailed(e) => {
                write!(f, "Failed to send content to formatter: {}", e)
            }
        }
    }
}

/// External formatter that runs a command with stdin/stdout
pub struct ExternalFormatter {
    command: String,
    args: Vec<String>,
    timeout: Duration,
}

impl ExternalFormatter {
    /// Create a new external formatter from config
    pub fn from_config(config: &FormatterConfig) -> Self {
        Self {
            command: config.command.clone(),
            args: config.args.clone(),
            timeout: Duration::from_secs(config.timeout.max(1)),
        }
    }

    /// Create a new external formatter with default timeout
    pub fn new(command: String, args: Vec<String>) -> Self {
        Self {
            command,
            args,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        }
    }

    /// Format content using the external command
    ///
    /// The content is piped to the command's stdin, and the formatted
    /// output is read from stdout.
    ///
    /// The `{file}` placeholder in args is replaced with the file path.
    pub fn format(&self, content: &str, file_path: &str) -> Result<String, FormatterError> {
        // Replace {file} placeholder in args
        let args: Vec<String> = self
            .args
            .iter()
            .map(|arg| arg.replace("{file}", file_path))
            .collect();

        // Spawn the formatter process
        let mut child = Command::new(program(&self.command))
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    FormatterError::CommandNotFound(self.command.clone())
                } else {
                    FormatterError::SpawnFailed(e)
                }
            })?;

        let started = Instant::now();
        let mut stdin = child.stdin.take().expect("piped stdin");
        let content = content.as_bytes().to_vec();
        let writer = thread::spawn(move || {
            match stdin.write_all(&content) {
                // A formatter may close stdin early. Its status and output
                // still determine whether formatting succeeded.
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
                result => result,
            }
        });
        let output_bytes = Arc::new(AtomicUsize::new(0));
        let stdout = read_pipe(
            child.stdout.take().expect("piped stdout"),
            started,
            self.timeout,
            Arc::clone(&output_bytes),
        );
        let stderr = read_pipe(
            child.stderr.take().expect("piped stderr"),
            started,
            self.timeout,
            Arc::clone(&output_bytes),
        );

        // Even after the child exits, its descendants may still hold pipes
        // open. Never join a worker that is still waiting for I/O.
        let status = loop {
            if output_bytes.load(Ordering::Relaxed) > MAX_OUTPUT_BYTES {
                break Err(FormatterError::OutputLimitExceeded);
            }
            let remaining = self.timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break Err(FormatterError::Timeout);
            }
            match child.try_wait() {
                Ok(Some(status))
                    if writer.is_finished() && stdout.is_finished() && stderr.is_finished() =>
                {
                    break Ok(status);
                }
                Ok(_) => thread::sleep(remaining.min(Duration::from_millis(10))),
                Err(e) => break Err(FormatterError::SpawnFailed(e)),
            }
        }
        .inspect_err(|_| {
            if child.kill().is_ok() {
                let _ = child.wait();
            } else {
                let _ = child.try_wait();
            }
        })?;

        let stdout = collect_output(stdout);
        let stderr = collect_output(stderr);
        // A reader may cross the limit after the last poll but before it exits.
        if output_bytes.load(Ordering::Relaxed) > MAX_OUTPUT_BYTES {
            return Err(FormatterError::OutputLimitExceeded);
        }
        join_io(writer)
            .and_then(|result| result)
            .map_err(FormatterError::StdinWriteFailed)?;
        let stdout = stdout?;
        let stderr = stderr?;

        if status.success() {
            String::from_utf8(stdout).map_err(|_| FormatterError::InvalidUtf8)
        } else {
            let stderr = String::from_utf8_lossy(&stderr).into_owned();
            Err(FormatterError::CommandFailed {
                stderr,
                exit_code: status.code(),
            })
        }
    }
}

fn read_pipe(
    mut pipe: impl Read + Send + 'static,
    started: Instant,
    timeout: Duration,
    output_bytes: Arc<AtomicUsize>,
) -> JoinHandle<Result<Vec<u8>, FormatterError>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut buffer = [0; 8192];
        // A descendant can keep writing after the formatter exits. Stop
        // collecting its output even when the pipe never reaches EOF.
        while started.elapsed() < timeout {
            match pipe.read(&mut buffer) {
                Ok(0) => return Ok(bytes),
                Ok(n) => {
                    // Reserve space from the shared budget before retaining a chunk.
                    let previous = output_bytes.fetch_add(n, Ordering::Relaxed);
                    if previous + n > MAX_OUTPUT_BYTES {
                        return Err(FormatterError::OutputLimitExceeded);
                    }
                    bytes.extend_from_slice(&buffer[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                    return Err(FormatterError::Timeout);
                }
                Err(e) => return Err(FormatterError::SpawnFailed(e)),
            }
        }
        Err(FormatterError::Timeout)
    })
}

fn collect_output(
    worker: JoinHandle<Result<Vec<u8>, FormatterError>>,
) -> Result<Vec<u8>, FormatterError> {
    join_io(worker).map_err(FormatterError::SpawnFailed)?
}

fn join_io<T>(worker: JoinHandle<T>) -> io::Result<T> {
    worker
        .join()
        .map_err(|_| io::Error::other("formatter I/O thread panicked"))
}

/// The configured command, spawned as written.
#[cfg(not(windows))]
fn program(command: &str) -> &str {
    command
}

/// The configured command as found on `PATH` with `PATHEXT`: `Command::new`
/// only tries `.exe` for a bare name, and npm installs formatters as `.cmd`
/// shims.
#[cfg(windows)]
fn program(command: &str) -> String {
    crate::command_resolver::resolve_command(command)
}

/// Format a buffer using an external formatter if configured
///
/// Returns Some(formatted_content) if formatting succeeded,
/// None if no formatter is configured for this language.
pub fn format_with_external(
    content: &str,
    file_path: &str,
    formatter_config: &FormatterConfig,
) -> Result<String, FormatterError> {
    let formatter = ExternalFormatter::from_config(formatter_config);
    formatter.format(content, file_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_placeholder_replacement() {
        let formatter = ExternalFormatter::new(
            "echo".to_string(),
            vec!["--file".to_string(), "{file}".to_string()],
        );

        // Test that {file} is replaced
        let args: Vec<String> = formatter
            .args
            .iter()
            .map(|arg| arg.replace("{file}", "/path/to/file.ts"))
            .collect();

        assert_eq!(args, vec!["--file", "/path/to/file.ts"]);
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "stand-in formatter or server is a Unix tool (sh, sed, cat, false); see WINDOWS.md"
    )]
    fn formatter_returns_timeout_when_process_exceeds_limit() {
        let formatter = ExternalFormatter {
            command: "sh".to_string(),
            args: vec!["-c".to_string(), "sleep 2; cat".to_string()],
            timeout: Duration::from_secs(1),
        };

        let result = formatter.format("input", "/tmp/input.txt");

        assert!(matches!(result, Err(FormatterError::Timeout)));
    }

    /// More than a pipe holds, so writing it can only end when the command
    /// reads it or goes away.
    fn large_input() -> String {
        "x".repeat(1024 * 1024)
    }

    fn shell(script: &str) -> ExternalFormatter {
        ExternalFormatter::new("sh".to_string(), vec!["-c".to_string(), script.to_string()])
    }

    #[cfg(unix)]
    #[test]
    fn formatter_drains_stdout_while_sending_input() {
        let input = large_input();
        let output = shell("head -c 1048576 /dev/zero; cat")
            .format(&input, "/tmp/input.txt")
            .expect("formatter should finish exchanging data");

        assert_eq!(output.len(), input.len() * 2);
        assert!(output.as_bytes()[..input.len()].iter().all(|&b| b == 0));
        assert_eq!(&output[input.len()..], input);
    }

    #[cfg(unix)]
    #[test]
    fn formatter_drains_stderr_and_preserves_failure_status() {
        let result = shell("head -c 1048576 /dev/zero >&2; printf 'bad config' >&2; exit 3")
            .format("input", "/tmp/input.txt");

        match result {
            Err(FormatterError::CommandFailed { stderr, exit_code }) => {
                assert_eq!(exit_code, Some(3));
                assert_eq!(stderr.len(), 1048576 + "bad config".len());
                assert!(stderr.ends_with("bad config"));
            }
            other => panic!("expected the command's own failure, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn formatter_returns_timeout_when_input_pipe_is_blocked() {
        let mut formatter = shell("exec sleep 8");
        formatter.timeout = Duration::from_secs(1);

        let started = Instant::now();
        let result = formatter.format(&large_input(), "/tmp/input.txt");

        assert!(matches!(result, Err(FormatterError::Timeout)));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn formatter_returns_timeout_when_stdout_stays_open_after_exit() {
        let mut formatter = shell("sleep 8 </dev/null 2>/dev/null &");
        formatter.timeout = Duration::from_secs(1);

        let started = Instant::now();
        let result = formatter.format("input", "/tmp/input.txt");

        assert!(matches!(result, Err(FormatterError::Timeout)));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn output_worker_times_out_while_the_stream_keeps_producing_data() {
        struct SlowChunks(u8);

        impl Read for SlowChunks {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0 == 0 {
                    return Ok(0);
                }
                self.0 -= 1;
                thread::sleep(Duration::from_millis(50));
                buf[0] = b'x';
                Ok(1)
            }
        }

        let started = Instant::now();
        let worker = read_pipe(
            SlowChunks(20),
            started,
            Duration::from_millis(100),
            Arc::new(AtomicUsize::new(0)),
        );

        assert!(matches!(
            collect_output(worker),
            Err(FormatterError::Timeout)
        ));
    }

    #[test]
    fn output_worker_accepts_eof_at_the_shared_limit() {
        let output_bytes = Arc::new(AtomicUsize::new(MAX_OUTPUT_BYTES - 1));
        let accepted = read_pipe(
            &b"x"[..],
            Instant::now(),
            Duration::from_secs(5),
            Arc::clone(&output_bytes),
        );
        assert_eq!(collect_output(accepted).unwrap(), b"x");

        let over_limit = read_pipe(
            &b"y"[..],
            Instant::now(),
            Duration::from_secs(5),
            output_bytes,
        );
        assert!(matches!(
            collect_output(over_limit),
            Err(FormatterError::OutputLimitExceeded)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn formatter_kills_and_reaps_child_when_combined_output_exceeds_limit() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "nevi-formatter-output-limit-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).expect("create dir");
        let pid_file = dir.join("formatter.pid");
        let mut formatter = shell(
            "printf '%s\n' \"$$\" > \"$1\"; head -c \"$2\" /dev/zero; head -c \"$3\" /dev/zero >&2; exec sleep 20",
        );
        let half_limit = MAX_OUTPUT_BYTES / 2;
        formatter.args.extend([
            "formatter".to_string(),
            pid_file.to_string_lossy().into_owned(),
            half_limit.to_string(),
            (half_limit + 1).to_string(),
        ]);
        formatter.timeout = Duration::from_secs(10);

        let started = Instant::now();
        let result = formatter.format(&large_input(), "/tmp/input.txt");
        let elapsed = started.elapsed();
        let pid = std::fs::read_to_string(&pid_file);
        let _ = std::fs::remove_dir_all(dir);
        let pid = pid.expect("formatter wrote its PID");
        let alive = Command::new("kill")
            .args(["-0", pid.trim()])
            .output()
            .expect("check formatter PID")
            .status
            .success();

        let error = result.expect_err("formatter exceeded the output limit");
        assert!(matches!(error, FormatterError::OutputLimitExceeded));
        assert_eq!(
            error.to_string(),
            "Formatter output exceeded the 64 MiB limit"
        );
        assert!(elapsed < Duration::from_secs(5));
        assert!(!alive, "formatter PID {} was not reaped", pid.trim());
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "stand-in formatter or server is a Unix tool (sh, sed, cat, false); see WINDOWS.md"
    )]
    fn command_that_exits_without_reading_its_input_still_formats() {
        let result = shell("printf new").format(&large_input(), "/tmp/input.txt");

        assert_eq!(result.ok().as_deref(), Some("new"));
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "stand-in formatter or server is a Unix tool (sh, sed, cat, false); see WINDOWS.md"
    )]
    fn command_that_fails_before_reading_its_input_reports_its_own_error() {
        let result =
            shell("echo 'bad config' >&2; exit 3").format(&large_input(), "/tmp/input.txt");

        match result {
            Err(FormatterError::CommandFailed { stderr, exit_code }) => {
                assert_eq!(exit_code, Some(3));
                assert!(stderr.contains("bad config"), "stderr was {stderr:?}");
            }
            other => panic!("expected the command's own failure, got {other:?}"),
        }
    }

    /// npm installs a formatter as three files side by side: `name` (a
    /// `#!/bin/sh` script Windows cannot run), `name.cmd` and `name.ps1`.
    #[cfg(windows)]
    #[test]
    fn formatter_installed_as_an_npm_cmd_shim_runs_on_windows() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "nevi-formatter-cmd-shim-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create dir");
        std::fs::write(dir.join("fmt"), "#!/bin/sh\n").expect("write sh script");
        std::fs::write(dir.join("fmt.ps1"), "").expect("write ps1");
        std::fs::write(
            dir.join("fmt.cmd"),
            "@echo off\r\necho file=%~1\r\nfindstr \"^\"\r\n",
        )
        .expect("write cmd shim");

        let formatter = ExternalFormatter::new(
            dir.join("fmt").to_string_lossy().into_owned(),
            vec!["{file}".to_string()],
        );
        let result = formatter.format("input\n", r"C:\some dir\a.ts");

        let _ = std::fs::remove_dir_all(&dir);
        let output = result.expect("the .cmd shim formats");
        assert!(
            output.contains(r"file=C:\some dir\a.ts"),
            "output was {output:?}"
        );
        assert!(output.contains("input"), "output was {output:?}");
    }
}

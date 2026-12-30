#![cfg(unix)]

use std::ffi::CStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static PTY_OPEN_LOCK: Mutex<()> = Mutex::new(());

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn assert_os_ok(ok: bool, what: &str) {
    assert!(ok, "{what} failed: {}", io::Error::last_os_error());
}

fn set_pty_size(master: &File, rows: u16, cols: u16) {
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: valid master pty fd and initialized winsize struct.
    let rc = unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ as _, &ws) };
    assert_os_ok(rc == 0, "TIOCSWINSZ");
}

fn set_cloexec(fd: libc::c_int) {
    // SAFETY: valid open file descriptor; F_SETFD only sets FD_CLOEXEC.
    let rc = unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    assert_os_ok(rc == 0, "F_SETFD(FD_CLOEXEC)");
}

fn open_pty(rows: u16, cols: u16) -> (File, File) {
    // SAFETY: standard POSIX PTY setup; descriptors are immediately wrapped in File
    // and marked close-on-exec so parallel tests never leak master fds into other
    // spawned children.
    unsafe {
        let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        assert_os_ok(master >= 0, "posix_openpt");
        let master_file = File::from_raw_fd(master);
        set_cloexec(master);
        assert_os_ok(libc::grantpt(master) == 0, "grantpt");
        assert_os_ok(libc::unlockpt(master) == 0, "unlockpt");
        let name_ptr = libc::ptsname(master);
        assert_os_ok(!name_ptr.is_null(), "ptsname");
        let slave_path = CStr::from_ptr(name_ptr).to_owned();
        let slave = libc::open(
            slave_path.as_ptr(),
            libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC,
        );
        assert_os_ok(slave >= 0, "open slave pty");
        let slave_file = File::from_raw_fd(slave);
        set_pty_size(&master_file, rows, cols);
        (master_file, slave_file)
    }
}

struct ChildGuard {
    child: Child,
    dir: PathBuf,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn spawn_nevi_in_pty(rows: u16, cols: u16, marker: &str) -> (File, ChildGuard) {
    let dir = unique_temp_dir("nevi_pty");
    let file_path = dir.join("sample.txt");
    std::fs::write(&file_path, format!("{marker}\n")).unwrap();

    // Hold the lock across PTY creation and spawn so another thread cannot fork
    // in the brief window before FD_CLOEXEC is set on master.
    let _guard = PTY_OPEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (master, slave) = open_pty(rows, cols);
    let slave_out = slave.try_clone().unwrap();
    let slave_err = slave.try_clone().unwrap();

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nevi"));
    cmd.arg(&file_path)
        .env("TERM", "xterm-256color")
        .env("HOME", &dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("XDG_DATA_HOME", dir.join("data"))
        .stdin(Stdio::from(slave))
        .stdout(Stdio::from(slave_out))
        .stderr(Stdio::from(slave_err));

    // SAFETY: only async-signal-safe syscalls run between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            // Make Nevi the session leader and controlling-tty owner, matching
            // `tmux new-session -d "exec nevi a.txt"`.
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY as _, 0 as libc::c_int) == -1 {
                return Err(io::Error::last_os_error());
            }
            // Restore default SIGHUP/SIGTERM even if the test runner ignored them.
            libc::signal(libc::SIGHUP, libc::SIG_DFL);
            libc::signal(libc::SIGTERM, libc::SIG_DFL);
            Ok(())
        });
    }

    let child = cmd.spawn().expect("failed to spawn nevi");
    (master, ChildGuard { child, dir })
}

/// Reads from `master` until `predicate` matches or `timeout` elapses.
fn read_pty_until(
    master: &mut File,
    timeout: Duration,
    mut predicate: impl FnMut(&str) -> bool,
) -> String {
    let mut collected = Vec::new();
    let mut buf = [0u8; 4096];
    let deadline = Instant::now() + timeout;

    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let millis = remaining.as_millis().min(50) as libc::c_int;
        let mut pfd = libc::pollfd {
            fd: master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        let ready = unsafe { libc::poll(&mut pfd, 1, millis) };
        if ready > 0 && (pfd.revents & libc::POLLIN != 0) {
            match master.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    collected.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&collected);
                    if predicate(&text) {
                        return text.into_owned();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }

    String::from_utf8_lossy(&collected).into_owned()
}

/// Drains output until the PTY stays quiet for `quiet_for`.
fn drain_pty_until_quiet(master: &mut File, quiet_for: Duration, max_wait: Duration) {
    let mut buf = [0u8; 4096];
    let deadline = Instant::now() + max_wait;
    let mut last_data = Instant::now();

    while Instant::now() < deadline && last_data.elapsed() < quiet_for {
        let mut pfd = libc::pollfd {
            fd: master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        let ready = unsafe { libc::poll(&mut pfd, 1, 20) };
        if ready > 0 && (pfd.revents & libc::POLLIN != 0) {
            match master.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => last_data = Instant::now(),
            }
        }
    }
}

#[test]
fn nevi_exits_when_its_controlling_pty_closes() {
    let marker = "pty_hangup_probe_marker";
    let (mut master, mut guard) = spawn_nevi_in_pty(24, 80, marker);

    // Wait until the first frame is drawn, which only happens after
    // install_shutdown_signals() and inside the main event loop.
    let wait = Duration::from_secs(5);
    let initial = read_pty_until(&mut master, wait, |s| s.contains(marker));
    assert!(initial.contains(marker), "no initial frame: {initial:?}");
    let quiet = Duration::from_millis(120);
    let max_drain = Duration::from_secs(1);
    drain_pty_until_quiet(&mut master, quiet, max_drain);

    // Close the master side of the PTY: delivers SIGHUP and hangs up the tty.
    drop(master);

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut exit_status = None;
    while Instant::now() < deadline {
        if let Some(status) = guard.child.try_wait().unwrap() {
            exit_status = Some(status);
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    let status = exit_status.expect("nevi stayed running after its controlling pty closed");
    assert!(
        status.code().is_some(),
        "expected clean exit via shutdown path, not signal termination: {status:?}"
    );
}

#[test]
fn nevi_handles_terminal_resize_while_waiting_for_input() {
    let marker = "pty_resize_probe_marker";
    let (mut master, mut guard) = spawn_nevi_in_pty(24, 80, marker);

    let wait = Duration::from_secs(5);
    let initial = read_pty_until(&mut master, wait, |s| s.contains(marker));
    assert!(initial.contains(marker), "no initial frame: {initial:?}");
    let quiet = Duration::from_millis(120);
    let max_drain = Duration::from_secs(1);
    drain_pty_until_quiet(&mut master, quiet, max_drain);

    // Resize from 24x80 to 35x100 while Nevi is waiting in poll_key.
    set_pty_size(&master, 35, 100);

    // On a 35-row terminal the statusline/command rows sit at 1-based rows 34-35,
    // which cannot appear in a 24-row render.
    let resized = read_pty_until(&mut master, Duration::from_secs(3), |s| {
        s.contains("\x1b[34;") || s.contains("\x1b[35;")
    });
    assert!(
        resized.contains("\x1b[34;") || resized.contains("\x1b[35;"),
        "expected redraw at 35 rows after SIGWINCH, got {resized:?}"
    );

    // Clean shutdown when the PTY closes afterwards.
    drop(master);
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut exited = false;
    while Instant::now() < deadline {
        if guard.child.try_wait().unwrap().is_some() {
            exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(exited, "nevi stayed running after closing resized pty");
}

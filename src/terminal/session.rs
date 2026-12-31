//! Taking over the terminal and handing it back to the shell: startup, exit,
//! external commands (`:!`, lazygit), and job-control suspend (Ctrl-Z).

use super::Terminal;
use crossterm::{
    cursor,
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, KeyboardEnhancementFlags,
        PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute, terminal,
};
use std::io::{self, Write};
use std::sync::atomic::{AtomicU8, Ordering};

/// What came of a request to suspend the editor
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuspendOutcome {
    /// The process stopped and the shell continued it, or the stop was
    /// dropped and returned at once. Either way the screen is back.
    Resumed,
    /// Stopping is ignored here, as in a bash `$(...)`, or the platform has
    /// no job control, so the screen was never handed over.
    Unavailable,
}

impl Terminal {
    /// Put the editor screen up: raw mode, the alternate screen, focus
    /// reporting, bracketed paste, and unambiguous key codes. Bracketed paste
    /// stays on whatever the mouse setting is; without it a paste arrives as
    /// typed keys and cannot be kept from running as commands.
    pub(super) fn enter_editor_screen(&mut self) -> io::Result<()> {
        if self.owns_tty {
            RAISED_SCREEN.store(self.screen as u8, Ordering::SeqCst);
        }
        self.set_raw_mode(true)?;
        execute!(
            self.stdout,
            terminal::EnterAlternateScreen,
            cursor::Hide,
            event::EnableFocusChange,
            EnableBracketedPaste,
        )?;
        // An unsupported terminal just ignores the escape code; crossterm's Windows
        // backend instead errors the push itself, so store success rather than ask first
        self.keyboard_enhancement_pushed = execute!(
            self.stdout,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
        .is_ok();
        Ok(())
    }

    /// Give the terminal back the way the shell expects it. Mouse capture is
    /// switched off here and comes back with the next render.
    pub(super) fn leave_editor_screen(&mut self) -> io::Result<()> {
        // The panic hook may already have handed the screen back. Leaving the
        // alternate screen twice moves the cursor back over the panic message.
        if self.owns_tty && RAISED_SCREEN.swap(NO_SCREEN, Ordering::SeqCst) == NO_SCREEN {
            return Ok(());
        }
        // only pop what enter_editor_screen actually pushed
        if self.keyboard_enhancement_pushed {
            execute!(self.stdout, PopKeyboardEnhancementFlags)?;
        }

        // On Windows, DisableMouseCapture bypasses the writer and calls SetConsoleMode,
        // which panics if mouse capture was never enabled in this process
        // only ask for it, when we know it's actually on
        let mouse = if self.mouse_capture_enabled {
            execute!(self.stdout, event::DisableMouseCapture)
        } else {
            Ok(())
        };
        self.mouse_capture_enabled = false;

        let written = execute!(
            self.stdout,
            event::DisableFocusChange,
            DisableBracketedPaste,
            cursor::SetCursorStyle::DefaultUserShape,
            cursor::Show,
            terminal::LeaveAlternateScreen
        );
        // Leave raw mode even if the write failed: a shell stuck in raw mode
        // is worse than a stray escape code.
        let cooked = self.set_raw_mode(false);
        mouse.and(written).and(cooked)
    }

    /// After SIGHUP the terminal is gone: nothing is written to it on exit.
    pub fn forget_lost_tty(&mut self) {
        if self.owns_tty {
            RAISED_SCREEN.store(NO_SCREEN, Ordering::SeqCst);
            self.owns_tty = false;
        }
    }

    fn set_raw_mode(&self, enabled: bool) -> io::Result<()> {
        if !self.owns_tty {
            return Ok(());
        }
        if enabled {
            terminal::enable_raw_mode()
        } else {
            terminal::disable_raw_mode()
        }
    }

    /// Suspend like Vim's Ctrl-Z and `:stop`: hand the terminal to the shell,
    /// stop the process, and take the screen back once `fg` continues it.
    /// Raw mode turns off the tty's own Ctrl-Z handling, so the editor has to
    /// send the stop itself.
    pub fn suspend(&mut self) -> anyhow::Result<SuspendOutcome> {
        if !job_control::can_stop() {
            return Ok(SuspendOutcome::Unavailable);
        }
        self.suspend_with(job_control::stop)
    }

    /// `stop` returns once the process is continued. Nothing here waits for
    /// SIGCONT: where the stop is dropped, as in a zsh `$(...)`, it returns
    /// at once and the editor just redraws. Neovim gets stuck in that spot
    /// with the shell's screen showing.
    pub(super) fn suspend_with(
        &mut self,
        stop: impl FnOnce() -> io::Result<()>,
    ) -> anyhow::Result<SuspendOutcome> {
        if let Err(error) = self.leave_editor_screen() {
            self.enter_editor_screen()?;
            return Err(error.into());
        }
        let stopped = stop();
        self.enter_editor_screen()?;
        stopped?;
        Ok(SuspendOutcome::Resumed)
    }
}

/// Where the editor screen is drawn, so the panic hook can reach it without
/// the `Terminal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum ScreenTarget {
    Stdout = 1,
    Tty = 2,
}

pub(super) const NO_SCREEN: u8 = 0;

/// The screen a real `Terminal` has up, or `NO_SCREEN`.
pub(super) static RAISED_SCREEN: AtomicU8 = AtomicU8::new(NO_SCREEN);

/// Restore the terminal before a panic on the editor thread is reported, so
/// the message lands on the normal screen instead of being wiped with the
/// alternate one. Panics on other threads leave the editor running and are
/// reported as before.
pub fn install_panic_hook() {
    let report = std::panic::take_hook();
    let editor_thread = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        on_panic(
            std::thread::current().id() == editor_thread,
            &RAISED_SCREEN,
            open_screen,
            || report(info),
        );
    }));
}

pub(super) fn on_panic(
    on_editor_thread: bool,
    raised: &AtomicU8,
    open: impl FnOnce(ScreenTarget) -> io::Result<Box<dyn Write>>,
    report: impl FnOnce(),
) {
    if on_editor_thread {
        restore_screen_after_panic(raised, open);
    }
    report();
}

fn open_screen(target: ScreenTarget) -> io::Result<Box<dyn Write>> {
    Ok(match target {
        ScreenTarget::Stdout => Box::new(io::stdout()),
        ScreenTarget::Tty => Box::new(std::fs::OpenOptions::new().write(true).open("/dev/tty")?),
    })
}

fn restore_screen_after_panic(
    raised: &AtomicU8,
    open: impl FnOnce(ScreenTarget) -> io::Result<Box<dyn Write>>,
) {
    let target = match raised.swap(NO_SCREEN, Ordering::SeqCst) {
        1 => ScreenTarget::Stdout,
        2 => ScreenTarget::Tty,
        _ => return,
    };
    if let Ok(mut out) = open(target) {
        // Each step on its own: one refused escape code must not stop the rest.
        let _ = execute!(out, PopKeyboardEnhancementFlags);
        // On Windows this changes the console mode and panics if capture was
        // never on; a panic inside the hook aborts.
        #[cfg(not(windows))]
        let _ = execute!(out, event::DisableMouseCapture);
        let _ = execute!(
            out,
            event::DisableFocusChange,
            DisableBracketedPaste,
            cursor::SetCursorStyle::DefaultUserShape,
            cursor::Show,
            terminal::LeaveAlternateScreen
        );
    }
    let _ = terminal::disable_raw_mode();
}

/// A request from outside to end the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownSignal {
    /// SIGTERM, as sent by `kill`.
    Terminate,
    /// SIGHUP: the terminal window or tmux pane was closed.
    HangUp,
}

/// Catch SIGTERM and SIGHUP so the event loop can shut down like `:qa!`
/// instead of the process ending on the spot. A second signal of the same
/// kind gets the default action, so a hung shutdown can still be killed.
pub fn install_shutdown_signals() {
    shutdown_signals::install();
}

/// The shutdown signal received since the last call, if any.
pub fn take_shutdown_signal() -> Option<ShutdownSignal> {
    shutdown_signals::take()
}

#[cfg(unix)]
pub(super) mod shutdown_signals {
    use super::ShutdownSignal;
    use std::sync::atomic::{AtomicI32, Ordering};

    static PENDING: AtomicI32 = AtomicI32::new(0);

    extern "C" fn record(signal: libc::c_int) {
        // An atomic store is async-signal-safe.
        PENDING.store(signal, Ordering::SeqCst);
    }

    pub fn install() {
        for signal in [libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: sigaction is plain data; `record` only does an atomic store.
            unsafe {
                let mut current: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(signal, std::ptr::null(), &mut current) != 0 {
                    continue;
                }
                // Started under nohup, or with SIGTERM ignored: keep ignoring.
                if current.sa_sigaction == libc::SIG_IGN {
                    continue;
                }
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = record as extern "C" fn(libc::c_int) as libc::sighandler_t;
                action.sa_flags = libc::SA_RESTART | libc::SA_RESETHAND;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
    }

    pub fn take() -> Option<ShutdownSignal> {
        match PENDING.swap(0, Ordering::SeqCst) {
            libc::SIGTERM => Some(ShutdownSignal::Terminate),
            libc::SIGHUP => Some(ShutdownSignal::HangUp),
            _ => None,
        }
    }
}

#[cfg(not(unix))]
mod shutdown_signals {
    pub fn install() {}

    pub fn take() -> Option<super::ShutdownSignal> {
        None
    }
}

pub(super) use hangup::{HangupProbe, ProbeStatus};

#[cfg(unix)]
mod hangup {
    use std::cell::Cell;
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::Duration;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in crate::terminal) enum ProbeStatus {
        /// The tty is readable, or the probe is disabled.
        Ready,
        /// The wait elapsed without input or a hangup.
        TimedOut,
        /// A signal interrupted `poll(2)`, so the tty state was not checked.
        Interrupted,
    }

    /// Polls the tty crossterm reads from without reading it, to find out
    /// whether the terminal hung up before crossterm is asked for input.
    pub struct HangupProbe {
        fd: RawFd,
        /// Keeps `fd` open when it is not stdin.
        _file: Option<File>,
        /// Some systems cannot poll this tty at all; then there is no probe.
        usable: Cell<bool>,
    }

    impl HangupProbe {
        /// A probe on the same tty crossterm reads: stdin if it is a tty,
        /// otherwise `/dev/tty`.
        pub fn for_controlling_tty() -> Option<Self> {
            // SAFETY: isatty only inspects the descriptor.
            if unsafe { libc::isatty(libc::STDIN_FILENO) } == 1 {
                return Some(Self::new(libc::STDIN_FILENO, None));
            }
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open("/dev/tty")
                .ok()?;
            Some(Self::new(file.as_raw_fd(), Some(file)))
        }

        pub(in crate::terminal) fn new(fd: RawFd, file: Option<File>) -> Self {
            Self {
                fd,
                _file: file,
                usable: Cell::new(true),
            }
        }

        pub fn usable(&self) -> bool {
            self.usable.get()
        }

        /// Wait up to `timeout` for input, a signal or a hangup. A hangup is
        /// reported as an error; a signal interrupting `poll(2)` returns
        /// `ProbeStatus::Interrupted` so callers do not ask crossterm to poll
        /// a tty that may have hung up.
        pub fn check(&self, timeout: Duration) -> io::Result<ProbeStatus> {
            if !self.usable() {
                return Ok(ProbeStatus::Ready);
            }
            let mut poll_fd = libc::pollfd {
                fd: self.fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let millis = timeout.as_millis().min(libc::c_int::MAX as u128) as libc::c_int;
            // SAFETY: one valid pollfd, and the count says so.
            let ready = unsafe { libc::poll(&mut poll_fd, 1, millis) };
            if ready < 0 {
                // Interrupted by a signal such as SIGHUP, SIGTERM or SIGWINCH.
                return Ok(ProbeStatus::Interrupted);
            }
            if ready == 0 {
                return Ok(ProbeStatus::TimedOut);
            }
            if poll_fd.revents & libc::POLLNVAL != 0 {
                self.usable.set(false);
                return Ok(ProbeStatus::Ready);
            }
            if poll_fd.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "the terminal hung up",
                ));
            }
            Ok(ProbeStatus::Ready)
        }
    }
}

#[cfg(not(unix))]
mod hangup {
    use std::io;
    use std::time::Duration;

    #[allow(dead_code)]
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in crate::terminal) enum ProbeStatus {
        Ready,
        TimedOut,
        Interrupted,
    }

    pub struct HangupProbe;

    impl HangupProbe {
        pub fn for_controlling_tty() -> Option<Self> {
            None
        }

        pub fn usable(&self) -> bool {
            false
        }

        pub fn check(&self, _timeout: Duration) -> io::Result<ProbeStatus> {
            Ok(ProbeStatus::Ready)
        }
    }
}

#[cfg(unix)]
mod job_control {
    use std::io;

    /// False when SIGTSTP is ignored, which is how bash runs `$(...)`.
    /// Stopping would do nothing there, so the screen stays up.
    pub fn can_stop() -> bool {
        // SAFETY: sigaction is plain data, and a null new action only reads
        // the current disposition into it.
        let mut current: libc::sigaction = unsafe { std::mem::zeroed() };
        let read = unsafe { libc::sigaction(libc::SIGTSTP, std::ptr::null(), &mut current) };
        read != 0 || current.sa_sigaction != libc::SIG_IGN
    }

    /// Stop the whole process group, like Vim, so language servers started
    /// by the editor pause with it and `fg` continues them all.
    pub fn stop() -> io::Result<()> {
        // SAFETY: kill has no memory-safety preconditions.
        if unsafe { libc::kill(0, libc::SIGTSTP) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(not(unix))]
mod job_control {
    pub fn can_stop() -> bool {
        false
    }

    pub fn stop() -> std::io::Result<()> {
        Ok(())
    }
}

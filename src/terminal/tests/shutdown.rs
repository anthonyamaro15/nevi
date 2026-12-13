use super::SharedOutput;
use crate::terminal::Terminal;
use crate::terminal::session::{NO_SCREEN, RAISED_SCREEN, ScreenTarget, on_panic};
use crossterm::{cursor, terminal};
use std::cell::RefCell;
use std::io::{self, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, Ordering};

fn ansi(command: impl crossterm::Command) -> String {
    let mut out = String::new();
    command.write_ansi(&mut out).unwrap();
    out
}

fn opener(
    output: &SharedOutput,
    opened: &Rc<RefCell<Option<ScreenTarget>>>,
) -> impl FnOnce(ScreenTarget) -> io::Result<Box<dyn Write>> {
    let output = output.clone();
    let opened = opened.clone();
    move |target| {
        *opened.borrow_mut() = Some(target);
        Ok(Box::new(output))
    }
}

#[test]
fn panic_on_the_editor_thread_restores_the_screen_before_the_report() {
    let raised = AtomicU8::new(ScreenTarget::Tty as u8);
    let output = SharedOutput::default();
    let opened = Rc::new(RefCell::new(None));
    let seen_at_report = RefCell::new(None);

    on_panic(true, &raised, opener(&output, &opened), || {
        *seen_at_report.borrow_mut() = Some(output.into_string());
    });

    let seen = seen_at_report.into_inner().expect("panic was reported");
    assert!(
        seen.contains(&ansi(terminal::LeaveAlternateScreen)),
        "{seen:?}"
    );
    assert!(seen.contains(&ansi(cursor::Show)), "{seen:?}");
    assert_eq!(*opened.borrow(), Some(ScreenTarget::Tty));
    assert_eq!(raised.load(Ordering::SeqCst), NO_SCREEN);
}

#[test]
fn panic_restores_the_screen_only_once() {
    let raised = AtomicU8::new(ScreenTarget::Stdout as u8);
    let first = SharedOutput::default();
    let opened = Rc::new(RefCell::new(None));
    on_panic(true, &raised, opener(&first, &opened), || {});

    let second = SharedOutput::default();
    let opened_again = Rc::new(RefCell::new(None));
    let mut reported = false;
    on_panic(true, &raised, opener(&second, &opened_again), || {
        reported = true
    });

    assert!(reported);
    assert_eq!(*opened_again.borrow(), None);
    assert_eq!(second.into_string(), "");
}

#[test]
fn panic_on_another_thread_leaves_the_editor_screen_up() {
    let raised = AtomicU8::new(ScreenTarget::Stdout as u8);
    let output = SharedOutput::default();
    let opened = Rc::new(RefCell::new(None));
    let mut reported = false;

    on_panic(false, &raised, opener(&output, &opened), || reported = true);

    assert!(reported);
    assert_eq!(*opened.borrow(), None);
    assert_eq!(raised.load(Ordering::SeqCst), ScreenTarget::Stdout as u8);
}

#[test]
fn leaving_after_the_panic_hook_restored_the_screen_writes_nothing() {
    // The only test that marks a terminal as owning the tty; it never enters
    // the screen, so the real tty's raw mode is untouched.
    let output = SharedOutput::default();
    let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
    terminal.owns_tty = true;

    RAISED_SCREEN.store(NO_SCREEN, Ordering::SeqCst);
    terminal.leave_editor_screen().unwrap();
    assert_eq!(output.into_string(), "");

    RAISED_SCREEN.store(ScreenTarget::Stdout as u8, Ordering::SeqCst);
    terminal.leave_editor_screen().unwrap();
    assert!(
        output
            .into_string()
            .contains(&ansi(terminal::LeaveAlternateScreen))
    );
    assert_eq!(RAISED_SCREEN.load(Ordering::SeqCst), NO_SCREEN);

    // Dropping must not leave the screen a second time either.
    drop(terminal);
    assert_eq!(output.into_string().matches("\u{1b}[?1049l").count(), 1);
}

#[cfg(unix)]
#[test]
fn sigterm_and_sighup_are_caught_for_the_event_loop() {
    use crate::terminal::{ShutdownSignal, install_shutdown_signals, take_shutdown_signal};

    fn ignored(signal: libc::c_int) -> bool {
        // SAFETY: a null new action only reads the current disposition.
        let mut current: libc::sigaction = unsafe { std::mem::zeroed() };
        unsafe { libc::sigaction(signal, std::ptr::null(), &mut current) };
        current.sa_sigaction == libc::SIG_IGN
    }

    for (signal, expected) in [
        (libc::SIGTERM, ShutdownSignal::Terminate),
        (libc::SIGHUP, ShutdownSignal::HangUp),
    ] {
        // Under nohup the editor keeps ignoring SIGHUP, so there is nothing to catch.
        if ignored(signal) {
            continue;
        }
        install_shutdown_signals();
        // SAFETY: raise has no memory-safety preconditions; the handler
        // installed above only stores the signal number.
        assert_eq!(unsafe { libc::raise(signal) }, 0);
        assert_eq!(take_shutdown_signal(), Some(expected));
        assert_eq!(take_shutdown_signal(), None);
    }
}

#[cfg(unix)]
fn pipe() -> (std::fs::File, std::fs::File) {
    use std::os::fd::FromRawFd;
    let mut fds = [0; 2];
    // SAFETY: pipe fills both slots with fresh descriptors we then own.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    unsafe {
        (
            std::fs::File::from_raw_fd(fds[0]),
            std::fs::File::from_raw_fd(fds[1]),
        )
    }
}

#[cfg(unix)]
fn probe_on(reader: std::fs::File) -> crate::terminal::session::HangupProbe {
    use std::os::fd::AsRawFd;
    crate::terminal::session::HangupProbe::new(reader.as_raw_fd(), Some(reader))
}

#[cfg(unix)]
#[test]
fn a_hung_up_tty_is_an_error_before_crossterm_reads_it() {
    // crossterm spins forever reading a hung-up tty, so poll_key must stop first.
    let (reader, writer) = pipe();
    drop(writer);
    let mut terminal = Terminal::new_for_test(Box::new(SharedOutput::default()));
    terminal.hangup_probe = Some(probe_on(reader));

    let error = terminal
        .poll_key(std::time::Duration::from_millis(16))
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<io::Error>().map(io::Error::kind),
        Some(io::ErrorKind::BrokenPipe),
        "{error}"
    );
}

#[cfg(unix)]
#[test]
fn the_hangup_probe_waits_out_a_quiet_tty_and_passes_input() {
    use std::time::{Duration, Instant};
    let (reader, mut writer) = pipe();
    let probe = probe_on(reader);

    let start = Instant::now();
    probe.check(Duration::from_millis(30)).unwrap();
    assert!(start.elapsed() >= Duration::from_millis(25));

    writer.write_all(b"x").unwrap();
    let start = Instant::now();
    probe.check(Duration::from_secs(5)).unwrap();
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(probe.usable());
}

#[cfg(unix)]
#[test]
fn a_tty_that_cannot_be_polled_turns_the_probe_off() {
    // No process has a descriptor this high open, so poll reports POLLNVAL.
    let probe = crate::terminal::session::HangupProbe::new(libc::c_int::MAX - 1, None);

    probe.check(std::time::Duration::ZERO).unwrap();
    assert!(!probe.usable());
}

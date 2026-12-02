use crate::input::{map_key, map_mouse};
use crate::state::ReviewApp;
use crate::ui::{HitMap, render};
use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::{Backend, CrosstermBackend};
use std::io::{self, Write};
use std::time::Duration;

/// The terminal device a live review takes over: where its mode escape sequences go, how raw
/// mode is switched, and where input events come from.
///
/// [`run`] passes stdout and crossterm's own functions, so production has no adapter code of its
/// own. Tests pass a recording sink and a scripted queue, and so drive the same [`session`] and
/// [`event_loop`] the binary runs.
struct Tty<W: Write> {
    out: W,
    raw_on: fn() -> io::Result<()>,
    raw_off: fn() -> io::Result<()>,
    read: fn() -> io::Result<Event>,
    poll: fn(Duration) -> io::Result<bool>,
}

impl<W: Write> Tty<W> {
    /// Leave raw mode, mouse capture and the alternate screen, and show the cursor again (the
    /// frames hid it; before 0.11.2 only the clean quit showed it, so a panic or an error left it
    /// hidden: lane TUI, TUI-08). Both halves are attempted even when the first fails; the first
    /// error is returned.
    fn restore(&mut self) -> io::Result<()> {
        let raw = (self.raw_off)();
        let screen = crossterm::execute!(
            self.out,
            DisableMouseCapture,
            crossterm::cursor::Show,
            LeaveAlternateScreen
        );
        raw.and(screen)
    }
}

/// RAII guard that restores the terminal on drop — fires on both normal return
/// and panic unwind, so a panic in the event loop cannot leave the user's
/// terminal in raw / alternate-screen mode.
///
/// The guard is *armed* once raw mode is on and *disarmed* by [`TerminalGuard::finish`], which
/// lets the normal path report a failed restore while the panic path gets a best-effort one.
struct TerminalGuard<W: Write> {
    tty: Tty<W>,
    armed: bool,
}

impl<W: Write> TerminalGuard<W> {
    /// The normal-path restore: disarm, then restore and report its error.
    fn finish(&mut self) -> io::Result<()> {
        self.armed = false;
        self.tty.restore()
    }
}

impl<W: Write> Drop for TerminalGuard<W> {
    fn drop(&mut self) {
        if self.armed {
            // Best-effort: ignore errors; must not panic inside Drop.
            let _ = self.tty.restore();
        }
    }
}

/// Run the interactive review loop against a real terminal.
///
/// The loop and the terminal restore behind this function are tested headlessly, driven by
/// scripted events against a `TestBackend`; the CLI's `review_tty` test runs this function
/// itself in a pseudo-terminal. The terminal is always restored, even on error or panic.
///
/// While it runs it takes SIGTERM, SIGHUP and SIGINT for the process: each gives the terminal
/// back as `q` does and exits with 128 plus the signal's number. On every way out (return, error,
/// unwind) the signal worker is closed and joined, so none outlives the call and a handler the
/// caller registered through `signal-hook` sees the signals again. A caller with no handler of its
/// own finds the three signals ignored after the call: `signal-hook`'s registry does not put the
/// default action back when the last action is removed (its documented limit). The command line
/// exits after the call.
///
/// # Errors
///
/// Returns any terminal setup, draw, or input I/O error, and refuses with an error before it
/// touches any terminal when standard output is not one: crossterm takes raw mode on
/// `/dev/tty` whatever stdout is, so a redirected review wrote its escape sequences into the
/// file and waited for a key (lane TUI, TUI-02).
pub fn run(app: ReviewApp) -> io::Result<()> {
    use std::io::IsTerminal as _;
    if !io::stdout().is_terminal() {
        return Err(io::Error::other("standard output is not a terminal"));
    }
    run_owned(app, give_back_and_exit, &TAKEOVER, || {
        let terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        let tty = Tty {
            out: io::stdout(),
            raw_on: enable_raw_mode,
            raw_off: disable_raw_mode,
            read: event::read,
            poll: event::poll,
        };
        Ok((terminal, tty))
    })
}

/// [`run`] after its terminal check: the signal worker first, owned for the whole call, then the
/// terminal `setup` makes, then the session.
fn run_owned<B, W>(
    mut app: ReviewApp,
    on_signal: fn(i32),
    takeover: &Takeover,
    setup: impl FnOnce() -> io::Result<(Terminal<B>, Tty<W>)>,
) -> io::Result<()>
where
    B: Backend,
    io::Error: From<B::Error>,
    W: Write,
{
    let _signals = watch_signals(on_signal)?;
    let (mut terminal, tty) = setup()?;
    session(&mut terminal, tty, &mut app, takeover)
}

/// Taking the terminal and giving it back, in one order for the process (lane TUI round 2,
/// row 6): raw mode is entered only while no give-back has begun, and a give-back waits for an
/// entry in progress, then marks the terminal given back and restores it. Before, a signal in
/// start-up could restore first and let the main thread turn raw mode on after it, leaving the
/// terminal raw (measured once in 1,000 starts).
struct Takeover {
    given_back: std::sync::Mutex<bool>,
}

impl Takeover {
    const fn new() -> Self {
        Self {
            given_back: std::sync::Mutex::new(false),
        }
    }

    /// Switch raw mode on, unless the terminal is being given back.
    fn enter(&self, raw_on: fn() -> io::Result<()>) -> io::Result<()> {
        let given_back = self
            .given_back
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *given_back {
            return Err(io::Error::other("the terminal is being given back"));
        }
        raw_on()
    }

    /// Mark the terminal given back and restore it. The returned lock keeps any later entry out
    /// for as long as it is held (a signal holds it until the process exits).
    fn give_back<W: Write>(&self, tty: &mut Tty<W>) -> std::sync::MutexGuard<'_, bool> {
        let mut given_back = self
            .given_back
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *given_back = true;
        let _ = tty.restore();
        let _ = tty.out.flush();
        given_back
    }
}

/// The process's one terminal.
static TAKEOVER: Takeover = Takeover::new();

/// The signal worker of one live review. Dropping it closes the iterator and joins the thread, on
/// every way out of [`run`] (lane TUI round 2, row 7: the worker outlived a session that failed in
/// set-up or panicked, and could still end a host that went on).
struct SignalWorker {
    handle: signal_hook::iterator::Handle,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for SignalWorker {
    fn drop(&mut self) {
        self.handle.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Watch SIGTERM, SIGHUP (the terminal closing) and SIGINT; the first one is handed to
/// `on_signal`. The daemon stops on its signals the same way, through the same iterator.
fn watch_signals(on_signal: fn(i32)) -> io::Result<SignalWorker> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let mut signals = signal_hook::iterator::Signals::new([SIGTERM, SIGHUP, SIGINT])?;
    let handle = signals.handle();
    let thread = std::thread::Builder::new()
        .name("ddf-review-signals".to_string())
        .spawn(move || {
            if let Some(signal) = signals.forever().next() {
                on_signal(signal);
            }
        })?;
    Ok(SignalWorker {
        handle,
        thread: Some(thread),
    })
}

/// What a signal does to a live review: the terminal given back as `q` gives it back (raw mode
/// off, mouse capture off, the cursor shown, the alternate screen left), then an exit with 128
/// plus the signal's number. Before 0.11.2 such a signal killed the review and left the terminal
/// raw, in the alternate screen, with mouse capture on and the cursor hidden (lane TUI, TUI-08).
/// Standard output's lock and the takeover's are held until the process exits, so no frame is
/// written and raw mode is not entered after the give-back. Ctrl-C at the keyboard is a key in
/// raw mode (see [`crate::map_key`]); a SIGINT comes from outside.
fn give_back_and_exit(signal: i32) {
    use deep_diff_forge_core::exit::SIGNAL_BASE;
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    const EXIT_AFTER_SIGTERM: i32 = SIGNAL_BASE + SIGTERM;
    const EXIT_AFTER_SIGHUP: i32 = SIGNAL_BASE + SIGHUP;
    const EXIT_AFTER_SIGINT: i32 = SIGNAL_BASE + SIGINT;
    let mut tty = Tty {
        out: io::stdout().lock(),
        raw_on: enable_raw_mode,
        raw_off: disable_raw_mode,
        read: event::read,
        poll: event::poll,
    };
    let _held = TAKEOVER.give_back(&mut tty);
    // One named code per signal (the CLI's exit-code contract test admits only named constants
    // outside its listed pass-through sites).
    match signal {
        SIGHUP => std::process::exit(EXIT_AFTER_SIGHUP),
        SIGINT => std::process::exit(EXIT_AFTER_SIGINT),
        _ => std::process::exit(EXIT_AFTER_SIGTERM),
    }
}

/// Take over the terminal, run the loop, and give the terminal back.
///
/// Raw mode is switched on first, through `takeover`; if that fails (or the terminal is already
/// being given back) nothing has changed and nothing is written. From then on the guard is
/// armed, so a failure entering the alternate screen, an error in the loop or a panic all leave
/// raw mode, mouse capture and the alternate screen. The loop's own error is returned unless the
/// restore itself fails.
fn session<B, W>(
    terminal: &mut Terminal<B>,
    tty: Tty<W>,
    app: &mut ReviewApp,
    takeover: &Takeover,
) -> io::Result<()>
where
    B: Backend,
    io::Error: From<B::Error>,
    W: Write,
{
    takeover.enter(tty.raw_on)?;
    let mut guard = TerminalGuard { tty, armed: true };
    crossterm::execute!(guard.tty.out, EnterAlternateScreen, EnableMouseCapture)?;

    let result = event_loop(terminal, app, guard.tty.read, guard.tty.poll);

    guard.finish()?;
    terminal.show_cursor()?;
    result
}

fn event_loop<B: Backend>(
    terminal: &mut Terminal<B>,
    app: &mut ReviewApp,
    read: fn() -> io::Result<Event>,
    poll: fn(Duration) -> io::Result<bool>,
) -> io::Result<()>
where
    io::Error: From<B::Error>,
{
    // The panes of the frame last drawn, so a click resolves against what the reviewer saw.
    // The loop keeps it, not the app: rendering stays a read of the app.
    let mut hits = HitMap::default();
    while app.is_running() {
        terminal.draw(|frame| {
            render(frame, app);
            hits = HitMap::of(app, frame.area());
        })?;
        // Block for the next event, then drain the entire queued burst before
        // the next redraw. Mouse capture (xterm any-motion mode 1003, enabled
        // above) emits one motion event per cell of travel — hundreds per
        // second. Redrawing once per event pegs a core; coalescing collapses an
        // N-event burst into a single redraw. Blocking on the first `read`
        // keeps an idle review at ~0% CPU.
        dispatch(app, &hits, &read()?);
        while app.is_running() && poll(Duration::ZERO)? {
            dispatch(app, &hits, &read()?);
        }
    }
    Ok(())
}

/// Apply one terminal event to the app's state machine.
///
/// Mouse-motion and other non-actionable events fold to a no-op so a burst of
/// them costs only the (cheap) `handle` call, not a re-render.
///
/// A click resolves against `hits`, the panes of the frame last drawn, even when an
/// earlier event in the same burst has already moved the selection.
fn dispatch(app: &mut ReviewApp, hits: &HitMap, event: &Event) {
    match event {
        Event::Key(key) => app.handle(map_key(*key)),
        Event::Mouse(mouse) => app.handle(map_mouse(*mouse, hits)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    //! The live loop, driven the way a terminal drives it: a scripted input queue, a recording
    //! raw-mode switch and escape-sequence sink, and a `TestBackend` screen. Every test runs the
    //! production `session`, so what is asserted here is what `run` does with a real terminal.

    use super::*;
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use deep_diff_forge_patch::parse;
    use ratatui::backend::{ClearType, TestBackend, WindowSize};
    use ratatui::buffer::{Buffer, Cell};
    use ratatui::layout::{Position, Size};
    use std::cell::RefCell;
    use std::collections::VecDeque;

    const PATCH: &str = "\
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,2 +1,2 @@
 fn keep() {}
-let old = 1;
+let new = 2;
--- a/src/other.rs
+++ b/src/other.rs
@@ -1,1 +1,1 @@
-a
+b
";

    /// One scripted input step, consumed by the fake `read`.
    enum Step {
        /// An event that arrives after the screen has been redrawn: `poll` reports an empty queue
        /// in front of it.
        Later(Event),
        /// An event already queued behind the previous one, in the same burst.
        Queued(Event),
        /// The terminal is resized, then reports it (crossterm's order).
        Resize(u16, u16),
        /// `read` fails.
        ReadFails,
        /// `poll` fails.
        PollFails,
        /// `read` panics, standing in for a bug anywhere in the loop.
        Panic,
    }

    /// Calls past which the fake input refuses, so a loop that stopped reading or polling
    /// properly ends with an error instead of hanging the test run.
    const MAX_CALLS: usize = 1_000;

    /// The one device operation a test makes fail.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Fault {
        None,
        RawOn,
        RawOff,
        Write,
        Draw,
    }

    /// The fake terminal device. `Tty` takes plain function pointers, which cannot capture, so the
    /// device is thread-local: each test runs on its own thread, and [`Device::install`] resets it.
    struct Device {
        script: VecDeque<Step>,
        screen: TestBackend,
        raw: bool,
        fault: Fault,
        written: Vec<u8>,
        calls: usize,
    }

    thread_local! {
        static DEVICE: RefCell<Device> = RefCell::new(Device::new(Vec::new()));
    }

    impl Device {
        fn new(script: Vec<Step>) -> Self {
            Self {
                script: script.into(),
                screen: TestBackend::new(100, 30),
                raw: false,
                fault: Fault::None,
                written: Vec::new(),
                calls: 0,
            }
        }

        fn install(script: Vec<Step>) {
            DEVICE.with(|d| *d.borrow_mut() = Self::new(script));
        }

        fn with<T>(f: impl FnOnce(&mut Self) -> T) -> T {
            DEVICE.with(|d| f(&mut d.borrow_mut()))
        }

        fn count_call(&mut self) -> io::Result<()> {
            self.calls += 1;
            if self.calls > MAX_CALLS {
                return Err(io::Error::other(
                    "the loop kept calling the input past its bound",
                ));
            }
            Ok(())
        }
    }

    fn raw_on() -> io::Result<()> {
        Device::with(|d| {
            if d.fault == Fault::RawOn {
                return Err(io::Error::other("raw mode refused"));
            }
            d.raw = true;
            Ok(())
        })
    }

    fn raw_off() -> io::Result<()> {
        Device::with(|d| {
            d.raw = false;
            if d.fault == Fault::RawOff {
                return Err(io::Error::other("raw mode stuck"));
            }
            Ok(())
        })
    }

    #[expect(
        clippy::panic_in_result_fn,
        reason = "Step::Panic stands in for a bug anywhere in the loop"
    )]
    fn read() -> io::Result<Event> {
        let step = Device::with(|d| {
            d.count_call()?;
            Ok::<_, io::Error>(d.script.pop_front())
        })?;
        match step {
            Some(Step::Later(event) | Step::Queued(event)) => Ok(event),
            Some(Step::Resize(width, height)) => {
                Device::with(|d| d.screen.resize(width, height));
                Ok(Event::Resize(width, height))
            }
            Some(Step::ReadFails | Step::PollFails) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the input device failed",
            )),
            Some(Step::Panic) => panic!("a bug in the loop"),
            None => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "scripted input ended",
            )),
        }
    }

    fn poll(timeout: Duration) -> io::Result<bool> {
        Device::with(|d| {
            d.count_call()?;
            if timeout != Duration::ZERO {
                return Err(io::Error::other("the drain waited"));
            }
            match d.script.front() {
                Some(Step::Queued(_)) => Ok(true),
                Some(Step::PollFails) => Err(io::Error::other("poll failed")),
                _ => Ok(false),
            }
        })
    }

    /// Escape sequences sent to the terminal, recorded on the device.
    struct Sink;

    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Device::with(|d| {
                if d.fault == Fault::Write {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "stdout closed"));
                }
                d.written.extend_from_slice(bytes);
                Ok(bytes.len())
            })
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The device's screen as a ratatui backend with crossterm's `io::Error`.
    struct Screen;

    /// A `TestBackend` result (which cannot fail) as crossterm's `io::Result`.
    fn lift<T>(result: Result<T, std::convert::Infallible>) -> io::Result<T> {
        result.map_err(|never| match never {})
    }

    impl Backend for Screen {
        type Error = io::Error;
        fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
        where
            I: Iterator<Item = (u16, u16, &'a Cell)>,
        {
            Device::with(|d| {
                if d.fault == Fault::Draw {
                    return Err(io::Error::other("draw failed"));
                }
                lift(d.screen.draw(content))
            })
        }
        fn hide_cursor(&mut self) -> io::Result<()> {
            Device::with(|d| lift(d.screen.hide_cursor()))
        }
        fn show_cursor(&mut self) -> io::Result<()> {
            Device::with(|d| lift(d.screen.show_cursor()))
        }
        fn get_cursor_position(&mut self) -> io::Result<Position> {
            Device::with(|d| lift(d.screen.get_cursor_position()))
        }
        fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
            Device::with(|d| lift(d.screen.set_cursor_position(position)))
        }
        fn clear(&mut self) -> io::Result<()> {
            Device::with(|d| lift(d.screen.clear()))
        }
        fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
            Device::with(|d| lift(d.screen.clear_region(clear_type)))
        }
        fn size(&self) -> io::Result<Size> {
            Device::with(|d| lift(d.screen.size()))
        }
        fn window_size(&mut self) -> io::Result<WindowSize> {
            Device::with(|d| lift(d.screen.window_size()))
        }
        fn flush(&mut self) -> io::Result<()> {
            Device::with(|d| lift(Backend::flush(&mut d.screen)))
        }
    }

    fn app() -> ReviewApp {
        let files = parse(PATCH).unwrap();
        let notes = crate::notes::engine_annotations(&files, &deep_diff_forge_graph::rank(&files));
        ReviewApp::from_review_with_annotations(&files, notes)
    }

    fn key(c: char) -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
    }

    fn tty() -> Tty<Sink> {
        Tty {
            out: Sink,
            raw_on,
            raw_off,
            read,
            poll,
        }
    }

    /// Entering: the alternate screen (`ESC [?1049h`), then mouse capture.
    fn entered() -> Vec<u8> {
        let mut bytes = Vec::new();
        crossterm::execute!(bytes, EnterAlternateScreen, EnableMouseCapture).unwrap();
        assert!(bytes.starts_with(b"\x1b[?1049h"), "{bytes:?}");
        bytes
    }

    /// Restoring: mouse capture off, the cursor shown (`ESC [?25h`), then the alternate screen
    /// left (`ESC [?1049l`).
    fn restored() -> Vec<u8> {
        let mut bytes = Vec::new();
        crossterm::execute!(
            bytes,
            DisableMouseCapture,
            crossterm::cursor::Show,
            LeaveAlternateScreen
        )
        .unwrap();
        assert!(bytes.ends_with(b"\x1b[?1049l"), "{bytes:?}");
        assert!(
            bytes.windows(6).any(|w| w == b"\x1b[?25h"),
            "the cursor is shown: {bytes:?}"
        );
        bytes
    }

    /// What one live review did: the session's result, the frames drawn, the final screen.
    struct Outcome {
        result: io::Result<()>,
        frames: usize,
        screen: Buffer,
        cursor_visible: bool,
    }

    fn review(app: &mut ReviewApp, script: Vec<Step>, fault: Fault) -> Outcome {
        Device::install(script);
        Device::with(|d| d.fault = fault);
        let mut terminal = Terminal::new(Screen).unwrap();
        let result = session(&mut terminal, tty(), app, &Takeover::new());
        Outcome {
            result,
            frames: terminal.get_frame().count(),
            screen: Device::with(|d| d.screen.buffer().clone()),
            cursor_visible: Device::with(|d| d.screen.cursor_visible()),
        }
    }

    /// The frame the headless renderer draws for `app` at this size.
    fn expected_frame(app: &ReviewApp, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| render(frame, app)).unwrap();
        terminal.backend().buffer().clone()
    }

    /// The device was restored: raw mode off and the restore sequence written last.
    fn assert_restored() {
        Device::with(|d| {
            assert!(!d.raw, "raw mode left on");
            assert!(
                d.written.ends_with(&restored()),
                "no restore sequence at the end: {:?}",
                String::from_utf8_lossy(&d.written)
            );
        });
    }

    #[test]
    fn a_key_moves_the_review_and_q_quits_with_the_terminal_restored() {
        let mut live = app();
        let out = review(
            &mut live,
            vec![Step::Later(key('j')), Step::Later(key('q'))],
            Fault::None,
        );
        out.result.unwrap();
        assert!(!live.is_running());
        assert_eq!(live.selected_index(), 1, "j selected the second file");
        // One frame before each blocking read; the quit is not drawn.
        assert_eq!(out.frames, 2);
        let mut moved = app();
        moved.handle(crate::state::AppEvent::Next);
        assert_eq!(
            out.screen,
            expected_frame(&moved, 100, 30),
            "the live frame is the render"
        );
        assert!(out.cursor_visible, "the cursor is shown again");
        let written = Device::with(|d| d.written.clone());
        assert_eq!(written, [entered(), restored()].concat());
        assert_restored();
    }

    #[test]
    fn a_queued_burst_is_applied_before_one_redraw() {
        let mut live = app();
        let script = vec![
            Step::Later(key('j')),
            Step::Queued(key('k')),
            Step::Queued(key('j')),
            Step::Later(key('q')),
        ];
        let out = review(&mut live, script, Fault::None);
        out.result.unwrap();
        assert_eq!(live.selected_index(), 1);
        assert_eq!(out.frames, 2, "three queued keys, one redraw");
    }

    #[test]
    fn events_queued_after_quit_are_not_read() {
        let mut live = app();
        let out = review(
            &mut live,
            vec![Step::Later(key('q')), Step::Queued(key('j'))],
            Fault::None,
        );
        out.result.unwrap();
        assert_eq!(live.selected_index(), 0, "the key after q was applied");
        assert_eq!(
            Device::with(|d| d.script.len()),
            1,
            "the key after q was read"
        );
        assert_eq!(out.frames, 1);
    }

    #[test]
    fn a_resize_redraws_at_the_new_size() {
        let mut live = app();
        let out = review(
            &mut live,
            vec![Step::Resize(60, 20), Step::Later(key('q'))],
            Fault::None,
        );
        out.result.unwrap();
        assert_eq!(out.frames, 2);
        assert_eq!(out.screen, expected_frame(&app(), 60, 20));
    }

    fn click(column: u16, row: u16) -> Event {
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        })
    }

    /// The screen row of the tree line naming `path` in the frame `app` draws at this size.
    fn tree_row(app: &ReviewApp, width: u16, height: u16, path: &str) -> u16 {
        let lines = crate::ui::render_to_lines(app, width, height);
        let row = lines
            .iter()
            .position(|line| line.chars().take(30).collect::<String>().contains(path))
            .unwrap_or_else(|| panic!("{path} is in the tree: {lines:#?}"));
        u16::try_from(row).unwrap()
    }

    /// A click on a tree row of the live frame selects the file that row shows.
    #[test]
    fn a_click_selects_the_tree_row_the_live_frame_drew() {
        let mut live = app();
        let other = live
            .files()
            .iter()
            .position(|f| f.path == "src/other.rs")
            .unwrap();
        assert_ne!(live.selected_index(), other);
        let row = tree_row(&live, 100, 30, "other.rs");
        let out = review(
            &mut live,
            vec![Step::Later(click(5, row)), Step::Later(key('q'))],
            Fault::None,
        );
        out.result.unwrap();
        assert_eq!(live.selected_index(), other);
    }

    /// Review 2026-11-01: the loop, not the app, keeps the drawn frame's panes. After a resize
    /// to 60 columns, column 25 is in the diff pane, though at 100 columns it is in the tree.
    #[test]
    fn a_click_after_a_resize_resolves_against_the_resized_frame() {
        let mut live = app();
        let before = live.selected_index();
        let row = tree_row(&live, 100, 30, "other.rs");
        let out = review(
            &mut live,
            vec![
                Step::Resize(60, 20),
                Step::Later(click(25, row)),
                Step::Later(key('q')),
            ],
            Fault::None,
        );
        out.result.unwrap();
        assert_eq!(live.selected_index(), before, "the click was in the diff");
        assert_eq!(live.focus(), crate::state::Focus::Diff);
    }

    #[test]
    fn a_mouse_click_reaches_the_review() {
        let mut live = app();
        let click = click(70, 10);
        let before = live.focus();
        let out = review(
            &mut live,
            vec![Step::Later(click), Step::Later(key('q'))],
            Fault::None,
        );
        out.result.unwrap();
        assert_ne!(
            live.focus(),
            before,
            "a click in the diff pane moves focus there"
        );
    }

    #[test]
    fn input_that_ends_returns_its_error_and_restores_the_terminal() {
        let mut live = app();
        let out = review(&mut live, vec![Step::Later(key('j'))], Fault::None);
        let error = out.result.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(error.to_string(), "scripted input ended");
        assert_eq!(live.selected_index(), 1, "input before the end was applied");
        assert!(out.cursor_visible);
        assert_restored();
    }

    #[test]
    fn a_failing_read_returns_its_error_and_restores_the_terminal() {
        let out = review(&mut app(), vec![Step::ReadFails], Fault::None);
        let error = out.result.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(error.to_string(), "the input device failed");
        assert_restored();
    }

    #[test]
    fn a_failing_poll_returns_its_error_and_restores_the_terminal() {
        let out = review(
            &mut app(),
            vec![Step::Later(key('j')), Step::PollFails],
            Fault::None,
        );
        assert_eq!(out.result.unwrap_err().to_string(), "poll failed");
        assert_restored();
    }

    #[test]
    fn a_failing_draw_returns_its_error_and_restores_the_terminal() {
        let out = review(&mut app(), vec![Step::Later(key('q'))], Fault::Draw);
        assert_eq!(out.result.unwrap_err().to_string(), "draw failed");
        assert_eq!(
            Device::with(|d| d.script.len()),
            1,
            "no input is read without a frame"
        );
        assert_restored();
    }

    #[test]
    fn a_panic_in_the_loop_restores_the_terminal() {
        Device::install(vec![Step::Panic]);
        let mut terminal = Terminal::new(Screen).unwrap();
        let mut live = app();
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            session(&mut terminal, tty(), &mut live, &Takeover::new())
        }));
        assert!(unwound.is_err(), "the panic propagates after the restore");
        assert_restored();
    }

    /// Lane TUI, TUI-08: the frames hide the cursor; a panic, or a loop error, shows it again
    /// in the restore itself (before 0.11.2 only the clean quit's `show_cursor` did).
    #[test]
    fn a_panic_or_an_error_shows_the_cursor_again() {
        let show = b"\x1b[?25h";
        for script in [
            vec![Step::Later(key('j')), Step::Panic],
            vec![Step::Later(key('j'))],
        ] {
            Device::install(script);
            let mut terminal = Terminal::new(Screen).unwrap();
            let mut live = app();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                session(&mut terminal, tty(), &mut live, &Takeover::new())
            }));
            Device::with(|d| {
                let drawn = d.written.len() - restored().len();
                assert!(
                    d.written[drawn..].windows(show.len()).any(|w| w == show),
                    "the restore shows the cursor: {:?}",
                    String::from_utf8_lossy(&d.written)
                );
            });
            assert_restored();
        }
    }

    /// Lane TUI, TUI-08: Ctrl-C quits the live review with the terminal restored (raw mode
    /// makes it a key; before 0.11.2 it was ignored and the review kept running).
    #[test]
    fn ctrl_c_quits_with_the_terminal_restored() {
        let mut live = app();
        let ctrl_c = Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        let out = review(&mut live, vec![Step::Later(ctrl_c)], Fault::None);
        out.result.unwrap();
        assert!(!live.is_running());
        assert_restored();
    }

    #[test]
    fn a_failed_restore_is_reported_after_a_clean_quit() {
        let out = review(&mut app(), vec![Step::Later(key('q'))], Fault::RawOff);
        assert_eq!(out.result.unwrap_err().to_string(), "raw mode stuck");
        // The screen half of the restore still ran.
        assert!(Device::with(|d| d.written.ends_with(&restored())));
    }

    #[test]
    fn refused_raw_mode_changes_nothing() {
        let out = review(&mut app(), vec![Step::Later(key('q'))], Fault::RawOn);
        assert_eq!(out.result.unwrap_err().to_string(), "raw mode refused");
        assert_eq!(out.frames, 0);
        Device::with(|d| {
            assert!(
                d.written.is_empty(),
                "nothing is written to a terminal never entered"
            );
            assert_eq!(d.script.len(), 1);
        });
    }

    /// Before 2026-10-31 the guard was armed only after the alternate screen was entered, so a
    /// failed write (stdout closed) returned with the terminal still in raw mode.
    #[test]
    fn a_failed_alternate_screen_entry_turns_raw_mode_back_off() {
        let out = review(&mut app(), vec![Step::Later(key('q'))], Fault::Write);
        assert_eq!(out.result.unwrap_err().to_string(), "stdout closed");
        assert_eq!(out.frames, 0);
        assert!(!Device::with(|d| d.raw), "raw mode left on");
    }

    /// Lane TUI round 2, row 6: a give-back that comes first (a signal during start-up, before
    /// the main thread turns raw mode on) keeps raw mode off: the session refuses to take the
    /// terminal and writes nothing after the give-back. Before, the main thread could enter raw
    /// mode after the signal's restore and leave the terminal raw (once in 1,000 starts).
    #[test]
    fn a_give_back_before_raw_mode_keeps_raw_mode_off() {
        Device::install(vec![Step::Later(key('q'))]);
        let takeover = Takeover::new();
        drop(takeover.give_back(&mut tty()));
        let given_back = Device::with(|d| d.written.clone());
        assert_eq!(given_back, restored());
        let mut terminal = Terminal::new(Screen).unwrap();
        let result = session(&mut terminal, tty(), &mut app(), &takeover);
        assert_eq!(
            result.unwrap_err().to_string(),
            "the terminal is being given back"
        );
        Device::with(|d| {
            assert!(!d.raw, "raw mode entered after the give-back");
            assert_eq!(d.written, given_back, "nothing written after the give-back");
        });
    }

    /// Lane TUI round 2, row 6: a give-back after raw mode was entered leaves it.
    #[test]
    fn a_give_back_after_raw_mode_leaves_it() {
        Device::install(Vec::new());
        let takeover = Takeover::new();
        takeover.enter(raw_on).unwrap();
        assert!(Device::with(|d| d.raw));
        drop(takeover.give_back(&mut tty()));
        assert_restored();
        assert_eq!(
            takeover.enter(raw_on).unwrap_err().to_string(),
            "the terminal is being given back"
        );
        assert!(!Device::with(|d| d.raw));
    }

    /// The signals a worker under test handed on.
    static HANDED: std::sync::Mutex<Option<std::sync::mpsc::Sender<i32>>> =
        std::sync::Mutex::new(None);

    fn hand_on(signal: i32) {
        if let Some(sender) = HANDED.lock().unwrap().as_ref() {
            let _ = sender.send(signal);
        }
    }

    /// Lane TUI round 2, row 7: the signal worker is closed and joined on every way out of the
    /// review, here a set-up that fails and one that panics, and the host goes on: a later
    /// SIGTERM reaches the host's own handler and no worker of the review. Before, the worker was
    /// closed only after a session that returned, so it outlived both and would have ended the
    /// host on the signal.
    #[test]
    fn no_signal_worker_outlives_the_review() {
        use signal_hook::consts::SIGTERM;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let (sender, handed) = std::sync::mpsc::channel();
        *HANDED.lock().unwrap() = Some(sender);
        let host = Arc::new(AtomicBool::new(false));
        signal_hook::flag::register(SIGTERM, Arc::clone(&host)).unwrap();
        Device::install(Vec::new());
        let failed = run_owned::<Screen, Sink>(app(), hand_on, &Takeover::new(), || {
            Err(io::Error::other("set-up failed"))
        });
        assert_eq!(failed.unwrap_err().to_string(), "set-up failed");
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_owned::<Screen, Sink>(app(), hand_on, &Takeover::new(), || {
                panic!("set-up panicked")
            })
        }));
        assert!(unwound.is_err());
        signal_hook::low_level::raise(SIGTERM).unwrap();
        assert!(host.load(Ordering::SeqCst), "the host's own handler saw it");
        assert_eq!(
            handed.recv_timeout(Duration::from_millis(500)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout),
            "a worker of the review took the signal"
        );
        assert!(!Device::with(|d| d.raw), "the terminal was never taken");
    }
}

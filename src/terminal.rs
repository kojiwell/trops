//! Uses the whole screen of the terminal, and reads single keys.
//!
//! This needs only a few instructions that all common terminals know. The part
//! that takes care, the settings of the terminal and the signals, would be left
//! to trops by a library too.

use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError};

use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::termios::{SetArg, Termios, cfmakeraw, tcgetattr, tcsetattr};
use signal_hook::consts::{SIGCONT, SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGTSTP, SIGWINCH};
use signal_hook::low_level::{emulate_default_handler, pipe};

/// The other screen, so that what was printed before stays. No cursor, and no
/// new line for a character that does not fit.
const ENTER: &str = "\x1b[?1049h\x1b[?25l\x1b[?7l";
/// A terminal without another screen, such as a text console, is emptied.
const LEAVE: &str = "\x1b[0m\x1b[H\x1b[J\x1b[?7h\x1b[?25h\x1b[?1049l";

/// The keys of a terminal can start with Esc. If nothing follows for this many
/// milliseconds, it was the key itself.
const ESC_ALONE: u16 = 100;

/// The settings to go back to, while trops uses the whole screen.
static BEFORE: Mutex<Option<Termios>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Esc,
    Backspace,
    Char(char),
    /// Together with this letter.
    Ctrl(char),
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Key(Key),
    /// The size has changed, or something else was on the screen.
    Redraw,
    /// The program has to end because of this signal. Ctrl-C is one too.
    Signal(i32),
}

/// Says why the whole screen cannot be used, if that is so.
pub fn problem() -> Option<&'static str> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Some("it needs a terminal for the keyboard and the screen");
    }
    match std::env::var("TERM").as_deref() {
        Err(_) | Ok("" | "dumb" | "unknown") => {
            Some("this terminal cannot do it. The variable TERM says what it can do")
        }
        Ok(_) => None,
    }
}

/// While this exists, the program has the whole screen.
pub struct Terminal {
    typed: Vec<u8>,
    wake: UnixStream,
    arrived: Vec<(i32, Arc<AtomicBool>)>,
}

impl Terminal {
    pub fn new() -> io::Result<Self> {
        let (wake, sender) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        let mut arrived = Vec::new();
        for signal in [SIGINT, SIGQUIT, SIGTERM, SIGHUP, SIGTSTP, SIGCONT, SIGWINCH] {
            let flag = Arc::new(AtomicBool::new(false));
            signal_hook::flag::register(signal, Arc::clone(&flag))?;
            pipe::register(signal, sender.try_clone()?)?;
            arrived.push((signal, flag));
        }
        // Otherwise the message would be on the screen that goes away.
        static HOOK: Once = Once::new();
        HOOK.call_once(|| {
            let usual = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                leave();
                usual(info);
            }));
        });
        let terminal = Self {
            typed: Vec::new(),
            wake,
            arrived,
        };
        enter()?;
        Ok(terminal)
    }

    /// Columns and lines.
    pub fn size(&self) -> (usize, usize) {
        match terminal_size::terminal_size() {
            Some((width, height)) if width.0 > 0 && height.0 > 0 => {
                (width.0.into(), height.0.into())
            }
            _ => (80, 24),
        }
    }

    /// Writes these lines, one for each of the terminal. They must fit, and must
    /// not control the terminal.
    pub fn draw(&self, lines: &[String]) -> io::Result<()> {
        let mut text = String::new();
        for (index, line) in lines.iter().enumerate() {
            // Emptied first: after a full line, this would take its last
            // character away.
            text += &format!("\x1b[{};1H\x1b[K{line}", index + 1);
        }
        // In one piece, so that it does not flicker.
        let mut stdout = io::stdout().lock();
        stdout.write_all(text.as_bytes())?;
        stdout.flush()
    }

    pub fn wait_for_event(&mut self) -> io::Result<Event> {
        loop {
            if let Some(event) = self.signal()? {
                return Ok(event);
            }
            let mut is_over = false;
            if !self.typed.is_empty() && first_key(&self.typed, false).is_none() {
                is_over = !self.wait(PollTimeout::from(ESC_ALONE))?;
            }
            if let Some((key, length)) = first_key(&self.typed, is_over) {
                self.typed.drain(..length);
                match key {
                    Key::Ctrl('c') => return Ok(Event::Signal(SIGINT)),
                    Key::Ctrl('z') => {
                        stop()?;
                        return Ok(Event::Redraw);
                    }
                    key => return Ok(Event::Key(key)),
                }
            }
            if self.typed.is_empty() {
                self.wait(PollTimeout::NONE)?;
            }
        }
    }

    /// Waits for keys and signals. Returns whether something came.
    fn wait(&mut self, timeout: PollTimeout) -> io::Result<bool> {
        let stdin = io::stdin();
        let mut fds = [
            PollFd::new(self.wake.as_fd(), PollFlags::POLLIN),
            PollFd::new(stdin.as_fd(), PollFlags::POLLIN),
        ];
        match poll(&mut fds, timeout) {
            Ok(0) => return Ok(false),
            Ok(_) | Err(Errno::EINTR) => {}
            Err(error) => return Err(error.into()),
        }
        let has_keys = fds[1].revents().is_some_and(|events| !events.is_empty());
        if !has_keys {
            return Ok(true);
        }
        let mut buffer = [0; 1024];
        // Not through `io::stdin()`, which would read ahead.
        match nix::unistd::read(&stdin, &mut buffer) {
            // The terminal is gone.
            Ok(0) | Err(Errno::EIO) => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(length) => {
                self.typed.extend_from_slice(&buffer[..length]);
                Ok(true)
            }
            Err(Errno::EINTR | Errno::EAGAIN) => Ok(true),
            Err(error) => Err(error.into()),
        }
    }

    fn signal(&self) -> io::Result<Option<Event>> {
        let mut buffer = [0; 64];
        while (&self.wake)
            .read(&mut buffer)
            .is_ok_and(|length| length > 0)
        {}
        let mut event = None;
        for (signal, flag) in &self.arrived {
            if !flag.swap(false, Ordering::SeqCst) {
                continue;
            }
            match *signal {
                SIGWINCH => event = Some(Event::Redraw),
                SIGTSTP => {
                    stop()?;
                    event = Some(Event::Redraw);
                }
                // The shell may have changed the settings in the meantime.
                SIGCONT => {
                    enter()?;
                    event = Some(Event::Redraw);
                }
                signal => return Ok(Some(Event::Signal(signal))),
            }
        }
        Ok(event)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        leave();
    }
}

/// Ends the program as the signal does without a handler, so that the shell
/// knows about it.
pub fn end_by(signal: i32) -> ! {
    leave();
    let _ = emulate_default_handler(signal);
    std::process::exit(128 + signal)
}

/// Lets the shell go on until the user comes back with `fg`.
fn stop() -> io::Result<()> {
    leave();
    emulate_default_handler(SIGTSTP)?;
    enter()
}

fn enter() -> io::Result<()> {
    let mut before = BEFORE.lock().unwrap_or_else(PoisonError::into_inner);
    let settings = match &*before {
        Some(settings) => settings.clone(),
        None => tcgetattr(io::stdin())?,
    };
    let mut raw = settings.clone();
    cfmakeraw(&mut raw);
    *before = Some(settings);
    tcsetattr(io::stdin(), SetArg::TCSANOW, &raw)?;
    let mut stdout = io::stdout().lock();
    stdout.write_all(ENTER.as_bytes())?;
    stdout.flush()
}

/// Does nothing if the terminal is as before already.
fn leave() {
    let mut before = BEFORE.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(settings) = before.take() else {
        return;
    };
    // The terminal may be gone, and then nothing has to be restored.
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(LEAVE.as_bytes());
    let _ = stdout.flush();
    let _ = tcsetattr(io::stdin(), SetArg::TCSANOW, &settings);
}

/// The first key and how many bytes it has, or nothing if some are missing.
/// `is_over` says that no more will come.
fn first_key(typed: &[u8], is_over: bool) -> Option<(Key, usize)> {
    let (first, rest) = typed.split_first()?;
    let key = match first {
        b'\r' | b'\n' => Key::Enter,
        0x7f | 0x08 => Key::Backspace,
        0x1b => return after_esc(rest, is_over).map(|(key, length)| (key, length + 1)),
        0x01..=0x1a => Key::Ctrl(char::from(first | 0x60)),
        0x00..0x20 => Key::Other,
        _ => {
            let length = match first {
                0xf0.. => 4,
                0xe0.. => 3,
                0xc0.. => 2,
                _ => 1,
            };
            let bytes = &typed[..length.min(typed.len())];
            return match std::str::from_utf8(bytes) {
                Ok(text) => text.chars().next().map(|c| (Key::Char(c), length)),
                Err(error) if error.error_len().is_none() && !is_over => None,
                Err(_) => Some((Key::Other, 1)),
            };
        }
    };
    Some((key, 1))
}

fn after_esc(rest: &[u8], is_over: bool) -> Option<(Key, usize)> {
    let (kind, rest) = match rest.split_first() {
        Some((kind @ (b'[' | b'O'), rest)) => (*kind, rest),
        // Esc twice, or a key together with Alt.
        Some((0x1b, _)) => return Some((Key::Esc, 0)),
        Some(_) => return Some((Key::Other, 1)),
        None => return is_over.then_some((Key::Esc, 0)),
    };
    // Numbers, and then one letter or `~`.
    let end = rest.iter().position(|byte| (0x40..=0x7e).contains(byte));
    let Some(end) = end else {
        return is_over.then_some((Key::Other, rest.len() + 1));
    };
    let key = match (&rest[..end], rest[end]) {
        (b"", b'A') => Key::Up,
        (b"", b'B') => Key::Down,
        (b"", b'H') => Key::Home,
        (b"", b'F') => Key::End,
        (b"", b'M') if kind == b'O' => Key::Enter,
        (b"1" | b"7", b'~') => Key::Home,
        (b"4" | b"8", b'~') => Key::End,
        (b"5", b'~') => Key::PageUp,
        (b"6", b'~') => Key::PageDown,
        _ => Key::Other,
    };
    Some((key, end + 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        for (typed, key) in [
            ("\x1b[A", Key::Up),
            ("\x1bOB", Key::Down),
            ("\x1b[5~", Key::PageUp),
            ("\x1b[6~", Key::PageDown),
            ("\x1b[1~", Key::Home),
            ("\x1bOF", Key::End),
            ("\x1b[1;5A", Key::Other),
            ("\x1bx", Key::Other),
            ("\r", Key::Enter),
            ("\x7f", Key::Backspace),
            ("\x03", Key::Ctrl('c')),
            ("j", Key::Char('j')),
            ("漢", Key::Char('漢')),
        ] {
            let bytes = typed.as_bytes();
            assert_eq!(first_key(bytes, false), Some((key, bytes.len())));
            // It can arrive in parts.
            for end in 0..bytes.len() {
                assert_eq!(first_key(&bytes[..end], false), None, "{typed:?} {end}");
            }
        }
        assert_eq!(first_key(b"\x1b", true), Some((Key::Esc, 1)));
        assert_eq!(first_key(b"\x1b\x1b[A", false), Some((Key::Esc, 1)));
        assert_eq!(first_key(b"\xff", false), Some((Key::Other, 1)));
        assert_eq!(first_key(b"\xe6\xbc", true), Some((Key::Other, 1)));
    }
}

//! Runs a command as usual, and keeps a copy of what it prints.
//!
//! Many programs print colours, or work at all, only when they are connected
//! to a terminal. So where trops itself is connected to one, the command gets
//! a terminal of its own, and trops passes everything on between the two.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use nix::fcntl::{FcntlArg, FdFlag, OFlag, fcntl};
use nix::libc;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::pty::{Winsize, openpty};
use nix::sys::signal::{Signal, kill};
use nix::sys::termios::{OutputFlags, SetArg, Termios, cfmakeraw, tcgetattr, tcsetattr};
use nix::unistd::Pid;
use signal_hook::consts::{SIGCHLD, SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGWINCH};

/// The beginning and the end of the output, which can be too long to keep.
#[derive(Debug)]
pub struct Copy {
    /// How much of each end is kept.
    half: usize,
    pub start: Vec<u8>,
    pub end: VecDeque<u8>,
    /// Of the whole output.
    pub total: u64,
}

impl Copy {
    pub fn new(half: usize) -> Self {
        Self {
            half,
            start: Vec::new(),
            end: VecDeque::new(),
            total: 0,
        }
    }

    pub fn add(&mut self, bytes: &[u8]) {
        self.total += bytes.len() as u64;
        let space = self.half - self.start.len();
        let (start, end) = bytes.split_at(space.min(bytes.len()));
        self.start.extend_from_slice(start);
        self.end.extend(end);
        let too_much = self.end.len().saturating_sub(self.half);
        self.end.drain(..too_much);
    }

    /// Whether something is missing between the start and the end.
    pub fn is_cut(&self) -> bool {
        self.total > (self.start.len() + self.end.len()) as u64
    }
}

/// Runs the command until it ends. Returns its exit code as a shell shows it.
pub fn run(command: &[OsString], copy: &mut Copy) -> io::Result<i32> {
    let (stdin, stdout, stderr) = (io::stdin(), io::stdout(), io::stderr());
    let (program, args) = command.split_first().ok_or(io::ErrorKind::InvalidInput)?;
    let mut child = Command::new(program);
    child.args(args);

    // With the keyboard and the screen, the command gets its own terminal in
    // full. With the screen only, it is still in the terminal of the user, so
    // Ctrl-C reaches it without the help of trops.
    let has_keyboard = stdin.is_terminal() && stdout.is_terminal();
    let terminal = if stdout.is_terminal() || stderr.is_terminal() {
        let real = if stdout.is_terminal() {
            stdout.as_fd()
        } else {
            stderr.as_fd()
        };
        Some(Terminal::like(real, has_keyboard)?)
    } else {
        None
    };
    let mut sources = Vec::new();
    let mut connect = |is_terminal: bool| -> io::Result<Stdio> {
        match &terminal {
            Some(terminal) if is_terminal => Ok(terminal.inner.try_clone()?.into()),
            _ => {
                let (read, write) = io::pipe()?;
                sources.push(File::from(OwnedFd::from(read)));
                Ok(write.into())
            }
        }
    };
    // In this order, because the sources are matched with it below.
    let out = connect(stdout.is_terminal())?;
    let err = connect(stderr.is_terminal())?;
    child.stdout(out).stderr(err);
    let mut screens: Vec<Screen> = Vec::new();
    let mut sources = sources.into_iter();
    if !stdout.is_terminal() {
        screens.extend(sources.next().map(|from| Screen::new(from, false)));
    }
    if !stderr.is_terminal() {
        screens.extend(sources.next().map(|from| Screen::new(from, true)));
    }
    if let Some(terminal) = &terminal {
        let from = File::from(terminal.outer.try_clone()?);
        screens.push(Screen::new(from, !stdout.is_terminal()));
    }
    if has_keyboard && let Some(terminal) = &terminal {
        child.stdin(Stdio::from(terminal.inner.try_clone()?));
        // SAFETY: both calls are allowed between fork and exec, and neither
        // uses memory of this program.
        unsafe {
            child.pre_exec(|| {
                nix::unistd::setsid()?;
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    let signals = Signals::new()?;
    let mut child_process = child.spawn()?;
    // Closes the copies that belong to the child. Otherwise the pipes would
    // never end.
    drop(child);
    let id = Pid::from_raw(child_process.id().cast_signed());
    let keyboard = match &terminal {
        Some(terminal) if has_keyboard => {
            Some(Keyboard::new(File::from(terminal.outer.try_clone()?))?)
        }
        _ => None,
    };
    let status = pass_on(
        &mut screens,
        keyboard,
        copy,
        &signals,
        terminal.as_ref(),
        id,
        || child_process.try_wait(),
    )?;
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
}

/// Passes on what the command prints and what the user types, until the
/// command has ended.
fn pass_on(
    screens: &mut [Screen],
    mut keyboard: Option<Keyboard>,
    copy: &mut Copy,
    signals: &Signals,
    terminal: Option<&Terminal>,
    child: Pid,
    mut ended: impl FnMut() -> io::Result<Option<ExitStatus>>,
) -> io::Result<ExitStatus> {
    loop {
        // Programs that go on in the background can hold the output open, so
        // the end of the command counts and not the end of the output.
        let status = ended()?;
        let stdin = io::stdin();
        let mut fds = vec![PollFd::new(signals.wake.as_fd(), PollFlags::POLLIN)];
        let open: Vec<usize> = (0..screens.len()).filter(|i| screens[*i].open).collect();
        fds.extend(
            open.iter()
                .map(|index| PollFd::new(screens[*index].from.as_fd(), PollFlags::POLLIN)),
        );
        if let Some(keyboard) = &keyboard
            && status.is_none()
        {
            // Nothing more is read until the command has taken the last part.
            fds.push(if keyboard.typed.is_empty() {
                PollFd::new(stdin.as_fd(), PollFlags::POLLIN)
            } else {
                PollFd::new(keyboard.to.as_fd(), PollFlags::POLLOUT)
            });
        }
        let timeout = if status.is_some() {
            PollTimeout::ZERO
        } else {
            PollTimeout::NONE
        };
        match poll(&mut fds, timeout) {
            Ok(_) | Err(nix::errno::Errno::EINTR) => {}
            Err(error) => return Err(error.into()),
        }
        let ready: Vec<bool> = fds
            .iter()
            .map(|fd| fd.revents().is_some_and(|events| !events.is_empty()))
            .collect();
        drop(fds);

        if ready[0] {
            signals.clear();
        }
        if signals.take(SIGWINCH)
            && let Some(terminal) = terminal
        {
            terminal.resize();
        }
        for (signal, name) in [(SIGTERM, Signal::SIGTERM), (SIGHUP, Signal::SIGHUP)] {
            if signals.take(signal) {
                // It may have ended by itself in the meantime.
                let _ = kill(child, name);
            }
        }
        let mut is_quiet = true;
        for (place, index) in open.iter().enumerate() {
            if ready[place + 1] {
                is_quiet &= !screens[*index].pass_on(copy)?;
            }
        }
        if let Some(status) = status {
            if is_quiet {
                return Ok(status);
            }
        } else if ready.len() > open.len() + 1
            && ready[open.len() + 1]
            && let Some(open) = &mut keyboard
            && !open.pass_on()?
        {
            keyboard = None;
        }
    }
}

/// One way from the command to the user.
struct Screen {
    from: File,
    /// Goes to the error output.
    is_error: bool,
    open: bool,
}

impl Screen {
    fn new(from: File, is_error: bool) -> Self {
        Self {
            from,
            is_error,
            open: true,
        }
    }

    /// Returns whether there was something.
    fn pass_on(&mut self, copy: &mut Copy) -> io::Result<bool> {
        let mut buffer = [0; 16 * 1024];
        let length = match self.from.read(&mut buffer) {
            Ok(length) => length,
            Err(error) if is_not_now(&error) => return Ok(false),
            // Linux says this when nobody has the terminal open any more.
            Err(error) if error.raw_os_error() == Some(libc::EIO) => 0,
            Err(error) => return Err(error),
        };
        if length == 0 {
            self.open = false;
            return Ok(false);
        }
        let bytes = &buffer[..length];
        copy.add(bytes);
        let written = if self.is_error {
            io::stderr().write_all(bytes)
        } else {
            let mut stdout = io::stdout().lock();
            stdout.write_all(bytes).and_then(|()| stdout.flush())
        };
        if let Err(error) = written {
            if error.kind() != io::ErrorKind::BrokenPipe {
                return Err(error);
            }
            // The reader, such as `head`, has enough. Without trops, the
            // command would find that out by itself.
            self.open = false;
            self.from = File::open("/dev/null")?;
        }
        Ok(true)
    }
}

fn is_not_now(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

/// The real keyboard. While this exists, every key goes to the command, also
/// Ctrl-C.
struct Keyboard {
    to: File,
    typed: Vec<u8>,
    before: Termios,
}

impl Keyboard {
    fn new(to: File) -> io::Result<Self> {
        let before = tcgetattr(io::stdin())?;
        let mut raw = before.clone();
        cfmakeraw(&mut raw);
        tcsetattr(io::stdin(), SetArg::TCSADRAIN, &raw)?;
        Ok(Self {
            to,
            typed: Vec::new(),
            before,
        })
    }

    /// Returns `false` when the keyboard is gone.
    fn pass_on(&mut self) -> io::Result<bool> {
        if self.typed.is_empty() {
            let mut buffer = [0; 1024];
            // Not through `io::stdin()`, which would read ahead.
            match nix::unistd::read(io::stdin(), &mut buffer) {
                Ok(0) | Err(nix::errno::Errno::EIO) => return Ok(false),
                Ok(length) => self.typed.extend_from_slice(&buffer[..length]),
                Err(nix::errno::Errno::EINTR | nix::errno::Errno::EAGAIN) => {}
                Err(error) => return Err(error.into()),
            }
        }
        match self.to.write(&self.typed) {
            Ok(length) => drop(self.typed.drain(..length)),
            Err(error) if is_not_now(&error) => {}
            Err(_) => return Ok(false),
        }
        Ok(true)
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        // The terminal may be gone, and then nothing has to be restored.
        let _ = tcsetattr(io::stdin(), SetArg::TCSADRAIN, &self.before);
    }
}

/// The terminal that the command sees.
struct Terminal {
    /// The side of trops.
    outer: OwnedFd,
    /// The side of the command. Kept open here, because the last output can
    /// get lost when nobody has it open.
    inner: OwnedFd,
}

nix::ioctl_read_bad!(read_size, libc::TIOCGWINSZ, Winsize);
nix::ioctl_write_ptr_bad!(write_size, libc::TIOCSWINSZ, Winsize);

fn size_of(terminal: BorrowedFd) -> Option<Winsize> {
    let mut size = Winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: `size` is what this request fills in.
    unsafe { read_size(terminal.as_raw_fd(), &mut size) }.ok()?;
    Some(size)
}

impl Terminal {
    /// With the settings and the size of the real one.
    fn like(real: BorrowedFd, has_keyboard: bool) -> io::Result<Self> {
        let mut settings = tcgetattr(real)?;
        if !has_keyboard {
            // The real terminal does this already.
            settings.output_flags.remove(OutputFlags::OPOST);
        }
        let pair = openpty(&size_of(real), &settings)?;
        for fd in [&pair.master, &pair.slave] {
            fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
        }
        fcntl(&pair.master, FcntlArg::F_SETFL(OFlag::O_NONBLOCK))?;
        Ok(Self {
            outer: pair.master,
            inner: pair.slave,
        })
    }

    /// Follows the real terminal.
    fn resize(&self) {
        let stdout = io::stdout();
        if let Some(size) = size_of(stdout.as_fd()) {
            // SAFETY: `size` is what this request reads.
            let _ = unsafe { write_size(self.outer.as_raw_fd(), &size) };
        }
    }
}

/// Notes which signals arrived, and ends a wait when one does.
struct Signals {
    wake: UnixStream,
    arrived: Vec<(i32, Arc<AtomicBool>)>,
}

impl Signals {
    fn new() -> io::Result<Self> {
        let (wake, sender) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        let mut arrived = Vec::new();
        // Ctrl-C and Ctrl-\ are meant for the command. trops goes on, to keep
        // what was printed until then.
        for signal in [SIGCHLD, SIGWINCH, SIGINT, SIGQUIT, SIGTERM, SIGHUP] {
            let flag = Arc::new(AtomicBool::new(false));
            signal_hook::flag::register(signal, Arc::clone(&flag))?;
            signal_hook::low_level::pipe::register(signal, sender.try_clone()?)?;
            arrived.push((signal, flag));
        }
        Ok(Self { wake, arrived })
    }

    fn clear(&self) {
        let mut buffer = [0; 64];
        while (&self.wake)
            .read(&mut buffer)
            .is_ok_and(|length| length > 0)
        {}
    }

    fn take(&self, signal: i32) -> bool {
        self.arrived
            .iter()
            .any(|(number, flag)| *number == signal && flag.swap(false, Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ends_are_kept() {
        for size in [1, 3, 7, 100] {
            let all: Vec<u8> = (0..100).collect();
            let mut copy = Copy::new(10);
            all.chunks(size).for_each(|part| copy.add(part));
            assert_eq!(copy.start, all[..10]);
            assert_eq!(copy.end, &all[90..]);
            assert_eq!(copy.total, 100);
            assert!(copy.is_cut());
        }
        let mut copy = Copy::new(10);
        copy.add(&[1; 20]);
        assert!(!copy.is_cut());
    }
}

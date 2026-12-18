// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Keep the image protocol probe from leaving a reader on the terminal.
//!
//! `ratatui-image` queries the terminal from a detached thread that blocks reading stdin until
//! the terminal's last answer arrives.  When the terminal answers late or never (tmux without
//! passthrough, for one), the probe gives up but the thread stays blocked in `read(0)` and
//! swallows the next key press.  [`ProbeStdin`] points fd 0 at a private pseudo-terminal for
//! the duration of the probe and feeds it from the real terminal; dropping it closes the
//! pseudo-terminal, which ends any reader that is still waiting, and puts the real stdin back.

use std::io;
use std::os::fd::OwnedFd;
use std::thread::JoinHandle;

use rustix::event::{poll, PollFd, PollFlags};
use rustix::io::{dup, read, write, Errno};
use rustix::{fs, pipe, pty, stdio, termios};
use tracing::{event, Level};

/// Fd 0 redirected to a private pseudo-terminal fed from the real stdin; restored on drop.
pub(crate) struct ProbeStdin {
    /// The real stdin, put back on fd 0 when this is dropped.
    saved: OwnedFd,
    /// Write end of the pipe that tells the pump to stop.
    stop: OwnedFd,
    /// The thread copying real input into the pseudo-terminal.
    pump: Option<JoinHandle<()>>,
}

impl ProbeStdin {
    /// Redirect fd 0 to a fresh pseudo-terminal that mirrors the real stdin's input.
    ///
    /// The pseudo-terminal starts with the real terminal's modes, so a probe that restores "the
    /// original modes" after the real stdin is back leaves them unchanged.
    pub(crate) fn install() -> io::Result<Self> {
        let saved = dup(io::stdin())?;
        let master = pty::openpt(pty::OpenptFlags::RDWR | pty::OpenptFlags::NOCTTY)?;
        pty::grantpt(&master)?;
        pty::unlockpt(&master)?;
        let name = pty::ptsname(&master, Vec::new())?;
        let slave = fs::open(
            name.as_c_str(),
            fs::OFlags::RDWR | fs::OFlags::NOCTTY,
            fs::Mode::empty(),
        )?;
        termios::tcsetattr(
            &slave,
            termios::OptionalActions::Now,
            &termios::tcgetattr(&saved)?,
        )?;
        let (stop_reader, stop) = pipe::pipe()?;
        let real = dup(&saved)?;
        let pump = std::thread::Builder::new()
            .name("mdcat-probe-stdin".into())
            .spawn(move || pump(&real, &master, &stop_reader))?;
        stdio::dup2_stdin(&slave)?;
        event!(target: "mdcat::probe", Level::DEBUG, "Redirected stdin for the image probe");
        Ok(Self {
            saved,
            stop,
            pump: Some(pump),
        })
    }
}

impl Drop for ProbeStdin {
    /// Stop the pump (closing the pseudo-terminal, which ends a stranded reader) and restore stdin.
    fn drop(&mut self) {
        if let Err(error) = write(&self.stop, &[0]) {
            event!(target: "mdcat::probe", Level::WARN, %error, "Cannot stop the stdin pump");
        }
        if let Some(pump) = self.pump.take() {
            if pump.join().is_err() {
                event!(target: "mdcat::probe", Level::WARN, "The stdin pump panicked");
            }
        }
        match stdio::dup2_stdin(&self.saved) {
            Ok(()) => event!(target: "mdcat::probe", Level::DEBUG, "Restored stdin"),
            Err(error) => {
                event!(target: "mdcat::probe", Level::ERROR, %error, "Cannot restore stdin");
            }
        }
    }
}

/// Copy input from `real` to `master` until `stop` becomes readable or either side fails.
fn pump(real: &OwnedFd, master: &OwnedFd, stop: &OwnedFd) {
    let mut buffer = [0_u8; 256];
    loop {
        let mut fds = [
            PollFd::new(stop, PollFlags::IN),
            PollFd::new(real, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(error) => {
                event!(target: "mdcat::probe", Level::WARN, %error, "Cannot poll stdin");
                return;
            }
        }
        if !fds[0].revents().is_empty() {
            return;
        }
        if fds[1].revents().is_empty() {
            continue;
        }
        let count = match read(real, &mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(count) => count,
        };
        let mut rest = &buffer[..count];
        while !rest.is_empty() {
            match write(master, rest) {
                Ok(written) => rest = &rest[written..],
                Err(Errno::INTR) => {}
                Err(_) => return,
            }
        }
    }
}

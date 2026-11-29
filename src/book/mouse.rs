// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Mouse capture for the book pager. Without it a terminal turns scroll gestures into arrow
//! keys; with it they arrive as wheel events.

use std::io::{self, Write};
use std::panic;

use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture, MouseEventKind};
use ratatui::crossterm::execute;
use tracing::{event, Level};

/// Lines one notch of the wheel scrolls.
pub(crate) const WHEEL_LINES: u16 = 3;

/// Columns one sideways notch pans; smaller than a key press since touchpads send many.
pub(crate) const WHEEL_COLUMNS: u16 = 4;

/// A turn of the wheel or a scroll gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wheel {
    Up,
    Down,
    Left,
    Right,
}

impl Wheel {
    /// The wheel movement `kind` reports, if it is one.
    pub(crate) fn from_kind(kind: MouseEventKind) -> Option<Self> {
        match kind {
            MouseEventKind::ScrollUp => Some(Wheel::Up),
            MouseEventKind::ScrollDown => Some(Wheel::Down),
            MouseEventKind::ScrollLeft => Some(Wheel::Left),
            MouseEventKind::ScrollRight => Some(Wheel::Right),
            MouseEventKind::Down(_)
            | MouseEventKind::Up(_)
            | MouseEventKind::Drag(_)
            | MouseEventKind::Moved => None,
        }
    }
}

/// Whether the terminal reports the mouse to us; releases it again when dropped.
#[derive(Debug)]
pub(crate) struct Capture<W: Write> {
    out: W,
    on: bool,
}

impl<W: Write> Capture<W> {
    /// A released mouse on the terminal `out` writes to.
    pub(crate) fn new(out: W) -> Self {
        Capture { out, on: false }
    }

    /// Capture or release the mouse, if that changes anything.
    pub(crate) fn set(&mut self, on: bool) -> io::Result<()> {
        if on == self.on {
            return Ok(());
        }
        if on {
            execute!(self.out, EnableMouseCapture)?;
        } else {
            execute!(self.out, DisableMouseCapture)?;
        }
        self.on = on;
        event!(target: "mdcat::book", Level::DEBUG, on, "Switched mouse capture");
        Ok(())
    }
}

impl<W: Write> Drop for Capture<W> {
    fn drop(&mut self) {
        if let Err(error) = self.set(false) {
            event!(target: "mdcat::book", Level::ERROR, %error, "Failed to release the mouse");
        }
    }
}

/// Release the mouse before the panic hook installed so far runs, so that its report reaches a
/// usable terminal even if the process aborts without unwinding.
pub(crate) fn release_on_panic() {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if let Err(error) = execute!(io::stdout(), DisableMouseCapture) {
            event!(target: "mdcat::book", Level::ERROR, %error, "Failed to release the mouse");
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes crossterm writes to enable or disable capture.
    fn bytes(on: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if on {
            execute!(out, EnableMouseCapture).unwrap();
        } else {
            execute!(out, DisableMouseCapture).unwrap();
        }
        out
    }

    #[test]
    fn capture_writes_only_on_change_and_releases_when_dropped() {
        let mut out = Vec::new();
        {
            let mut capture = Capture::new(&mut out);
            capture.set(false).unwrap();
            capture.set(true).unwrap();
            capture.set(true).unwrap();
        }
        assert_eq!(out, [bytes(true), bytes(false)].concat());
    }

    #[test]
    fn capture_is_released_when_unwinding_from_a_panic() {
        let mut out = Vec::new();
        let result = panic::catch_unwind(panic::AssertUnwindSafe(|| {
            let mut capture = Capture::new(&mut out);
            capture.set(true).unwrap();
            panic!("expected by the test");
        }));
        assert!(result.is_err());
        assert!(out.ends_with(&bytes(false)));
    }

    #[test]
    fn only_scrolling_is_a_wheel_movement() {
        assert_eq!(
            Wheel::from_kind(MouseEventKind::ScrollLeft),
            Some(Wheel::Left)
        );
        assert_eq!(Wheel::from_kind(MouseEventKind::Moved), None);
    }
}

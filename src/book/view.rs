// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! What one pane of the pager shows: its open document and where each document is scrolled to.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use pulldown_cmark_mdcat::ratatui::{ImagePicker, MdcatWidgetState};
use tracing::{event, Level};

/// One reader's place in the book. Positions are kept by path, so that they survive switching
/// the book to another order.
pub(crate) struct View {
    /// The index of the open document in the open order.
    current: usize,
    path: PathBuf,
    /// Scroll position and render cache of every document drawn in this view.
    states: HashMap<PathBuf, MdcatWidgetState>,
    /// Columns of document shown by the last draw, for clamping the pan.
    width: u16,
    /// Rows of document shown by the last draw, for paging and clamping.
    height: u16,
    /// The documents left by following a link, most recent last.
    history: Vec<PathBuf>,
}

impl View {
    /// A view on the document at `path`, first in reading order.
    pub(crate) fn new(path: PathBuf) -> Self {
        View {
            current: 0,
            path,
            states: HashMap::new(),
            width: 0,
            height: 0,
            history: Vec::new(),
        }
    }

    /// A new view starting where this one is, in every document.
    pub(crate) fn duplicate(&self, picker: Option<&ImagePicker>) -> Self {
        let states = self
            .states
            .iter()
            .map(|(path, state)| {
                let mut copy = new_state(picker);
                copy.set_scroll(state.scroll());
                copy.set_column(state.column());
                (path.clone(), copy)
            })
            .collect();
        View {
            current: self.current,
            path: self.path.clone(),
            states,
            width: self.width,
            height: self.height,
            history: self.history.clone(),
        }
    }

    /// The index of the open document in the open order.
    pub(crate) fn current(&self) -> usize {
        self.current
    }

    /// The path of the open document.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Open the document at `path`, which is at `index` in reading order.
    pub(crate) fn show(&mut self, index: usize, path: &Path) {
        self.current = index;
        self.path = path.to_path_buf();
    }

    /// Note `path` as a document to come back to.
    pub(crate) fn remember(&mut self, path: PathBuf) {
        self.history.push(path);
    }

    /// The document most recently left by a link, no longer remembered.
    pub(crate) fn recall(&mut self) -> Option<PathBuf> {
        self.history.pop()
    }

    /// Note the size the open document is about to be drawn at.
    pub(crate) fn resize(&mut self, width: u16, height: u16) {
        self.width = width;
        self.height = height;
    }

    /// The render state of the open document, created for drawing it the first time.
    pub(crate) fn state_for_render(
        &mut self,
        picker: Option<&ImagePicker>,
    ) -> &mut MdcatWidgetState {
        self.states
            .entry(self.path.clone())
            .or_insert_with(|| new_state(picker))
    }

    fn state(&self) -> Option<&MdcatWidgetState> {
        self.states.get(&self.path)
    }

    /// The scroll offset of the open document.
    pub(crate) fn scroll(&self) -> u16 {
        self.state().map_or(0, MdcatWidgetState::scroll)
    }

    /// The horizontal offset of the open document.
    pub(crate) fn column(&self) -> u16 {
        self.state().map_or(0, MdcatWidgetState::column)
    }

    /// The plain text of each rendered line of the open document, as of the last draw.
    pub(crate) fn line_texts(&self) -> Vec<String> {
        self.state()
            .map_or_else(Vec::new, MdcatWidgetState::line_texts)
    }

    /// Rows a page up or down moves, keeping one line of context.
    pub(crate) fn page(&self) -> u16 {
        self.height.saturating_sub(1).max(1)
    }

    /// The largest useful scroll offset of the open document, as of the last draw.
    pub(crate) fn max_scroll(&self) -> u16 {
        let lines = match self.state() {
            Some(state) => state.total_lines(),
            None => 0,
        };
        u16::try_from(lines)
            .unwrap_or(u16::MAX)
            .saturating_sub(self.height)
    }

    /// The largest useful horizontal offset of the open document, as of the last draw; 0 when
    /// no line is clipped.
    pub(crate) fn max_column(&self) -> u16 {
        let widest = match self.state() {
            Some(state) => state.widest_line(),
            None => 0,
        };
        u16::try_from(widest)
            .unwrap_or(u16::MAX)
            .saturating_sub(self.width)
    }

    /// Scroll the open document to `scroll`, clamped so that its last line stays at the bottom.
    pub(crate) fn scroll_to(&mut self, scroll: u16) {
        let scroll = scroll.min(self.max_scroll());
        if let Some(state) = self.states.get_mut(&self.path) {
            state.set_scroll(scroll);
        }
    }

    /// Pan the open document to `column`, clamped so that its widest line ends at the right.
    pub(crate) fn pan_to(&mut self, column: u16) {
        let column = column.min(self.max_column());
        if let Some(state) = self.states.get_mut(&self.path) {
            event!(target: "mdcat::book", Level::TRACE, column, "Panning");
            state.set_column(column);
        }
    }
}

/// An empty render state which draws images with `picker`, if any.
fn new_state(picker: Option<&ImagePicker>) -> MdcatWidgetState {
    let mut state = MdcatWidgetState::new();
    if let Some(picker) = picker {
        state.set_image_picker(picker.clone());
    }
    state
}

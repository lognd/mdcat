// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! The built-in pager of book mode: one document per pane, with n and p moving between
//! documents in reading order, Left and Right panning over clipped lines, the wheel scrolling
//! and panning, Ctrl-b splitting panes as in tmux, and a quiet status line at the bottom.

use std::collections::HashMap;
use std::io;
use std::mem;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use mdcat::args::ImageProtocolChoice;
use mdcat::toc::build_toc_events;
use pulldown_cmark_mdcat::ratatui::{
    detect_image_picker, ImageMode, ImagePicker, ImageProtocol, MdcatWidget, RenderOptions,
    Renderer,
};
use pulldown_cmark_mdcat::resources::ResourceUrlHandler;
use pulldown_cmark_mdcat::{expand_tabs, strip_frontmatter, Environment, Settings};
use ratatui::backend::Backend;
use ratatui::crossterm::event::{
    self as input, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType};
use ratatui::{Frame, Terminal};
use tracing::{event, Level};

use super::contents::Contents;
use super::links::LinkList;
use super::mouse::{self, Capture, Wheel};
use super::order::LinkTarget;
use super::panes::{self, Command, PaneId, Panes};
use super::recent::{self, Recent};
use super::search::{self, Search};
use super::view::View;
use super::Book;

/// The key hint at the right of the status line.
/// How many links PgUp and PgDn move by in the link list.
const LINK_PAGE: isize = 8;

const KEY_HINT: &str = "n/p file  / search  f links  b back  N window  Tab contents  q quit";

/// The status line while the pager waits for the key after Ctrl-b.
const PREFIX_HINT: &str = "Ctrl-b:  % \" split   arrows/o focus   x close   z zoom";

/// Columns one Left or Right pans.
const PAN_COLUMNS: u16 = 8;

/// Columns of left margin with `--margin`, matching mdcat's margin writer.
const MARGIN_COLUMNS: u16 = 2;

/// Whether and how the pager draws inline images.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PagerImages {
    /// Show images as alt text and links only.
    Off,
    /// Draw images if the terminal answers for kitty, iTerm2 or sixel graphics.
    Auto,
    /// Draw images with this protocol, as `--image-protocol` asked.
    Forced(ImageProtocol),
}

impl PagerImages {
    /// The image setting for `--image-protocol` (or its config default), if given.
    pub fn from_choice(choice: Option<ImageProtocolChoice>) -> Self {
        match choice {
            None => PagerImages::Auto,
            Some(ImageProtocolChoice::None) => PagerImages::Off,
            Some(ImageProtocolChoice::ITerm2) => PagerImages::Forced(ImageProtocol::Iterm2),
            Some(ImageProtocolChoice::Kitty) => PagerImages::Forced(ImageProtocol::Kitty),
            Some(ImageProtocolChoice::Sixel) => PagerImages::Forced(ImageProtocol::Sixel),
        }
    }
}

/// How the pager lays out and renders documents.
#[derive(Debug, Clone, Copy)]
pub struct PagerOptions {
    /// The widest column count to render a document at; a narrower terminal uses its width.
    pub max_columns: u16,
    /// Indent documents by two columns, like `--margin`.
    pub margin: bool,
    /// Expand tabs with this tab stop width before parsing, like `--tabs`.
    pub tabs: Option<u16>,
    /// Whether to draw inline images.
    pub images: PagerImages,
    /// Render typographic punctuation, like `--smart-punctuation`.
    pub smart_punctuation: bool,
    /// Render `:emoji:` shortcodes as Unicode emoji, like `--emoji`.
    pub emoji: bool,
    /// Put a table of contents of its headings before each document, like `--toc`.
    pub toc: bool,
    /// Draw no colour and no text styling, like `--no-colour`.
    pub plain: bool,
}

/// The widest column count to render at for `--columns` (or its config default): unlike plain
/// mdcat the pager fills its width unless one is given; 0 is unbounded too.
pub fn max_columns(columns: Option<u16>) -> u16 {
    match columns {
        None | Some(0) => u16::MAX,
        Some(columns) => columns,
    }
}

/// Something the reader asked for with a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    NextDocument,
    PreviousDocument,
    PanRight,
    PanLeft,
    LineDown,
    LineUp,
    PageDown,
    PageUp,
    Top,
    Bottom,
    ToggleContents,
    CloseContents,
    Confirm,
    NextOrder,
    NextWindow,
    ToggleMouse,
    FollowLink,
    Back,
    Search,
    NextMatch,
    PreviousMatch,
    Quit,
}

/// The action bound to `key`, if any.
pub(crate) fn action_for(key: KeyEvent) -> Option<Action> {
    if key.kind != KeyEventKind::Press {
        return None;
    }
    let action = match key.code {
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Action::Quit,
        KeyCode::Char('n' | ']') => Action::NextDocument,
        KeyCode::Char('p' | '[') => Action::PreviousDocument,
        KeyCode::Right | KeyCode::Char('l') => Action::PanRight,
        KeyCode::Left | KeyCode::Char('h') => Action::PanLeft,
        KeyCode::Down => Action::LineDown,
        KeyCode::Up => Action::LineUp,
        KeyCode::PageDown | KeyCode::Char(' ') => Action::PageDown,
        KeyCode::PageUp => Action::PageUp,
        KeyCode::Char('g') => Action::Top,
        KeyCode::Char('G') => Action::Bottom,
        KeyCode::Char('q') => Action::Quit,
        KeyCode::Tab => Action::ToggleContents,
        KeyCode::Esc => Action::CloseContents,
        KeyCode::Enter => Action::Confirm,
        KeyCode::Char('o') => Action::NextOrder,
        KeyCode::Char('N') => Action::NextWindow,
        KeyCode::Char('m') => Action::ToggleMouse,
        KeyCode::Char('f') => Action::FollowLink,
        KeyCode::Char('b') | KeyCode::Backspace => Action::Back,
        KeyCode::Char('/') => Action::Search,
        KeyCode::Char('.') => Action::NextMatch,
        KeyCode::Char(',') => Action::PreviousMatch,
        _ => return None,
    };
    Some(action)
}

/// A document's source, loaded the first time the reader opens it.
struct Loaded<'a> {
    markdown: String,
    renderer: Renderer<'a>,
}

/// The pager over a book: which order is open, the documents read so far and the panes
/// reading them.
pub(crate) struct Pager<'a> {
    /// The book in each order the reader can switch to, restricted to the active window;
    /// `order` picks the open one.
    books: Vec<Book>,
    /// The same books with every document, whatever the window.
    full: Vec<Book>,
    /// When documents changed and the window the book is restricted to.
    recent: Recent,
    order: usize,
    /// Whether `books` holds every alternative order yet; they are resolved on first demand.
    alternatives_known: bool,
    render_options: RenderOptions<'a>,
    options: PagerOptions,
    image_picker: Option<ImagePicker>,
    /// Every document read so far, shared by the panes.
    documents: HashMap<PathBuf, Loaded<'a>>,
    panes: Panes<View>,
    /// The table of contents, while it is open.
    contents: Option<Contents>,
    /// The links of the open document, while the list is open.
    links: Option<LinkList>,
    /// The search of the open document, while one is being typed or stepped through.
    search: Option<Search>,
    /// Whether the reader wants the mouse captured.
    mouse: bool,
    /// Whether Ctrl-b was pressed and the pane command is awaited.
    prefix: bool,
    /// Why the last pane command did nothing, until the next key.
    notice: Option<String>,
}

impl<'a> Pager<'a> {
    /// Create a pager on the first document of `book`, rendering like `settings`.
    pub(crate) fn new(
        book: Book,
        recent: Recent,
        settings: &Settings<'a>,
        resource_handler: &'a dyn ResourceUrlHandler,
        options: PagerOptions,
        image_picker: Option<ImagePicker>,
    ) -> Self {
        let render_options = RenderOptions::default()
            .syntax_set(settings.syntax_set)
            .theme(settings.theme.clone())
            .syntax_theme(settings.syntax_theme.clone())
            .resource_handler(resource_handler)
            .smart_punctuation(options.smart_punctuation)
            .emoji(options.emoji)
            .plain(options.plain)
            .images(match &image_picker {
                Some(picker) => ImageMode::Picker(picker.clone()),
                None => ImageMode::TextOnly,
            });
        let visible = recent.visible(&book).unwrap_or_else(|| book.clone());
        let panes = Panes::new(View::new(visible.chapters[0].path.clone()));
        Pager {
            books: vec![visible],
            full: vec![book],
            recent,
            order: 0,
            alternatives_known: false,
            render_options,
            options,
            image_picker,
            documents: HashMap::new(),
            panes,
            contents: None,
            links: None,
            search: None,
            mouse: true,
            prefix: false,
            notice: None,
        }
    }

    /// The book in the open order.
    fn book(&self) -> &Book {
        &self.books[self.order]
    }

    /// The focused pane's place in the book.
    fn view(&self) -> &View {
        self.panes.focused()
    }

    /// The index of the focused pane's document in reading order.
    fn current(&self) -> usize {
        self.view().current()
    }

    /// Open the document at `index` in reading order in the focused pane, keeping every
    /// document's scroll position.
    pub(crate) fn open(&mut self, index: usize) {
        if index == self.current() {
            return;
        }
        let Some(chapter) = self.books[self.order].chapters.get(index) else {
            return;
        };
        event!(
            target: "mdcat::book",
            Level::DEBUG,
            from = self.panes.focused().current(),
            to = index,
            "Opening {}",
            chapter.path.display()
        );
        self.panes.focused_mut().show(index, &chapter.path);
    }

    /// Rebuild `books` from `full` for the active window and put every pane on the document
    /// nearest the one it was reading.
    fn refilter(&mut self) {
        self.books = self
            .full
            .iter()
            .map(|full| {
                self.recent.visible(full).unwrap_or_else(|| {
                    event!(
                        target: "mdcat::book",
                        Level::WARN,
                        order = ?full.order,
                        "No document in the window {}; showing the whole book",
                        self.recent.window().label()
                    );
                    full.clone()
                })
            })
            .collect();
        let (full, kept) = (&self.full[self.order], &self.books[self.order]);
        for view in self.panes.all_mut() {
            let index = nearest(full, kept, view.path());
            view.show(index, &kept.chapters[index].path);
        }
    }

    /// Switch the book to its next order that applies, every pane staying on its document.
    fn next_order(&mut self) {
        if !self.alternatives_known {
            self.full = self.full[self.order].alternatives();
            self.order = 0;
            self.alternatives_known = true;
            self.refilter();
        }
        if self.books.len() < 2 {
            event!(target: "mdcat::book", Level::DEBUG, "No other order applies");
            return;
        }
        self.order = (self.order + 1) % self.books.len();
        self.refilter();
        event!(
            target: "mdcat::book",
            Level::DEBUG,
            order = ?self.book().order,
            current = self.current(),
            "Switched order to {}",
            self.book().order_label()
        );
    }

    /// Restrict the book to the next window of time that has documents in it, wrapping round
    /// to all of them.
    fn next_window(&mut self) {
        let full = &self.full[self.order];
        let count = |window: &recent::Window| {
            full.chapters
                .iter()
                .filter(|chapter| window.keeps(&self.recent.changes, &chapter.path))
                .count()
        };
        let Some(next) = recent::next_window(&self.recent.windows, self.recent.active, count)
        else {
            event!(target: "mdcat::book", Level::DEBUG, "No other window has documents");
            self.notice = Some("no documents changed recently".to_string());
            return;
        };
        self.recent.active = next;
        self.refilter();
        event!(
            target: "mdcat::book",
            Level::DEBUG,
            window = %self.recent.window().label(),
            documents = self.book().chapters.len(),
            "Switched window"
        );
    }

    /// Handle a key: the prefix, the pane command after it, or an action; returns `false`
    /// once the reader asked to quit.
    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key.kind != KeyEventKind::Press {
            return true;
        }
        self.notice = None;
        let action = action_for(key);
        let prefixed = mem::take(&mut self.prefix);
        if is_quit_chord(key) {
            return self.apply(Action::Quit);
        }
        if self.search.as_ref().is_some_and(Search::is_editing) {
            self.prefix = false;
            return self.edit_search(key);
        }
        if prefixed {
            if let Some(command) = panes::command_for(key) {
                self.run_command(command);
            }
            return true;
        }
        if panes::is_prefix(key) {
            self.prefix = true;
            return true;
        }
        action.is_none_or(|action| self.apply(action))
    }

    /// Carry out a pane command; the table of contents must be closed first.
    fn run_command(&mut self, command: Command) {
        if self.contents.is_some() || self.links.is_some() {
            return;
        }
        event!(target: "mdcat::book", Level::DEBUG, ?command, "Pane command");
        match command {
            Command::Split(split) => {
                let picker = self.image_picker.as_ref();
                if !self.panes.split(split, |view| view.duplicate(picker)) {
                    self.notice = Some("pane too small to split".to_string());
                }
            }
            Command::Focus(direction) => self.panes.focus_towards(direction),
            Command::FocusNext => self.panes.focus_next(),
            Command::Close => {
                if !self.panes.close() {
                    self.notice = Some("the last pane stays open (q quits)".to_string());
                }
            }
            Command::Zoom => self.panes.toggle_zoom(),
        }
    }

    /// Apply `action` to the table of contents if it is open, else to the open document;
    /// returns `false` once the reader asked to quit.
    pub(crate) fn apply(&mut self, action: Action) -> bool {
        if action == Action::ToggleMouse {
            self.mouse = !self.mouse;
            return true;
        }
        if self.links.is_some() {
            return self.apply_to_links(action);
        }
        match self.contents.as_mut() {
            Some(contents) => {
                match action {
                    Action::LineDown => contents.move_by(1),
                    Action::LineUp => contents.move_by(-1),
                    Action::PageDown => contents.move_by(contents.page()),
                    Action::PageUp => contents.move_by(-contents.page()),
                    Action::Top => contents.move_by(isize::MIN),
                    Action::Bottom => contents.move_by(isize::MAX),
                    Action::PanRight => contents.expand(),
                    Action::PanLeft => contents.collapse(),
                    Action::Confirm => {
                        let selected = contents.selected();
                        self.close_contents();
                        self.open(selected);
                    }
                    Action::ToggleContents | Action::CloseContents => self.close_contents(),
                    Action::Quit => return self.apply_to_document(action),
                    Action::NextDocument
                    | Action::PreviousDocument
                    | Action::NextOrder
                    | Action::NextWindow
                    | Action::FollowLink
                    | Action::Back
                    | Action::Search
                    | Action::NextMatch
                    | Action::PreviousMatch
                    | Action::ToggleMouse => {}
                }
                true
            }
            None => self.apply_to_document(action),
        }
    }

    /// Open the list of links of the focused document.
    fn open_links(&mut self) {
        let path = self.view().path().to_path_buf();
        self.load(&path);
        let Some(loaded) = self.documents.get(&path) else {
            return;
        };
        let links = LinkList::new(&loaded.markdown, &path, self.book());
        if links.is_empty() {
            self.notice = Some("no links in this document".to_string());
            return;
        }
        self.links = Some(links);
    }

    /// Apply `action` to the open link list; returns `false` once the reader asked to quit.
    fn apply_to_links(&mut self, action: Action) -> bool {
        let Some(links) = self.links.as_mut() else {
            return true;
        };
        match action {
            Action::LineDown => links.move_by(1),
            Action::LineUp => links.move_by(-1),
            Action::PageDown => links.move_by(LINK_PAGE),
            Action::PageUp => links.move_by(-LINK_PAGE),
            Action::Top => links.move_by(isize::MIN),
            Action::Bottom => links.move_by(isize::MAX),
            Action::Confirm => {
                let target = links.selected().map(|(_, target)| target.clone());
                self.links = None;
                if let Some(target) = target {
                    self.follow(target);
                }
            }
            Action::FollowLink | Action::CloseContents => {
                event!(target: "mdcat::book", Level::DEBUG, "Closing the link list");
                self.links = None;
            }
            Action::Quit => return self.apply_to_document(action),
            _ => {}
        }
        true
    }

    /// The matches of the search in the rendered lines of the focused document.
    fn matches(&self) -> Vec<search::Match> {
        match self.search.as_ref() {
            Some(search) => search::find(&self.view().line_texts(), search.query()),
            None => Vec::new(),
        }
    }

    /// Begin typing a search in the focused document.
    fn start_search(&mut self) {
        self.search = Some(Search::begin(self.view().scroll()));
    }

    /// Drop the search and its highlights.
    fn clear_search(&mut self) {
        if self.search.take().is_some() {
            event!(target: "mdcat::book", Level::DEBUG, "Clearing the search");
        }
    }

    /// Scroll the focused document so that match `index` is on screen, making it current.
    fn show_match(&mut self, index: usize) {
        let matches = self.matches();
        let Some(found) = matches.get(index) else {
            return;
        };
        if let Some(search) = self.search.as_mut() {
            search.set_current(index);
        }
        let view = self.panes.focused_mut();
        let top = usize::from(view.scroll());
        let visible = usize::from(view.page()) + 1;
        if found.line < top || found.line >= top + visible {
            let target = u16::try_from(found.line.saturating_sub(2)).unwrap_or(u16::MAX);
            view.scroll_to(target);
        }
    }

    /// Move to the next or previous match of the accepted search, wrapping around.
    fn step_match(&mut self, forward: bool) {
        let count = self.matches().len();
        let Some(search) = self.search.as_ref() else {
            self.notice = Some("no search yet (/ to search)".to_string());
            return;
        };
        if count == 0 {
            return;
        }
        let index = if forward {
            search.next_index(count)
        } else {
            search.previous_index(count)
        };
        event!(target: "mdcat::book", Level::DEBUG, index, count, "Stepping to a match");
        self.show_match(index);
    }

    /// Handle a key while the query is being typed; returns `false` once the reader quit.
    fn edit_search(&mut self, key: KeyEvent) -> bool {
        let Some(search) = self.search.as_mut() else {
            return true;
        };
        match key.code {
            KeyCode::Esc => {
                let origin = search.origin();
                event!(target: "mdcat::book", Level::DEBUG, "Cancelling the search");
                self.search = None;
                self.panes.focused_mut().scroll_to(origin);
                return true;
            }
            KeyCode::Enter => {
                search.accept();
                if search.query().is_empty() {
                    self.search = None;
                } else {
                    let count = self.matches().len();
                    event!(target: "mdcat::book", Level::DEBUG, count, "Accepting the search");
                    if count == 0 {
                        self.notice = Some("no matches".to_string());
                    }
                }
                return true;
            }
            KeyCode::Backspace => {
                search.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => search.push(c),
            _ => return true,
        }
        // Incremental: go to the first match from where the search began.
        let origin = search.origin();
        let first = search::first_from(&self.matches(), usize::from(origin));
        match first {
            Some(index) => self.show_match(index),
            None => {
                if let Some(search) = self.search.as_mut() {
                    search.set_current(0);
                }
            }
        }
        true
    }

    /// The part of the status line about the search: the query and where the reader is among
    /// the matches, or that there are none.
    fn search_summary(&self) -> Option<String> {
        let search = self.search.as_ref()?;
        let count = self.matches().len();
        let counts = if search.query().is_empty() {
            String::new()
        } else if count == 0 {
            "   no matches".to_string()
        } else {
            format!("   {}/{count}", search.current() + 1)
        };
        Some(format!("/{}{counts}", search.query()))
    }

    /// Go where a followed link leads: another document of the book, or say why not.
    fn follow(&mut self, target: LinkTarget) {
        match target {
            LinkTarget::Document { index, .. } => {
                let from = self.view().path().to_path_buf();
                event!(target: "mdcat::book", Level::DEBUG, to = index, "Following a link");
                if index != self.current() {
                    self.panes.focused_mut().remember(from);
                    self.open(index);
                }
            }
            LinkTarget::SameDocument(anchor) => {
                event!(target: "mdcat::book", Level::DEBUG, %anchor, "Link within the document");
                self.notice = Some(format!("#{anchor}: sections are not jumped to"));
            }
            LinkTarget::External(url) => {
                event!(target: "mdcat::book", Level::DEBUG, %url, "External link not opened");
                self.notice = Some(format!("{url}: not opened from the pager"));
            }
            LinkTarget::Unresolved(path) => {
                event!(target: "mdcat::book", Level::WARN, %path, "Link to a document outside the book");
                self.notice = Some(format!("{path}: not a document of this book"));
            }
        }
    }

    /// Return to the document the focused pane followed a link from.
    fn go_back(&mut self) {
        while let Some(path) = self.panes.focused_mut().recall() {
            let found = self.book().chapters.iter().position(|c| c.path == path);
            if let Some(index) = found {
                event!(target: "mdcat::book", Level::DEBUG, to = index, "Going back");
                self.open(index);
                return;
            }
        }
        self.notice = Some("nowhere to go back to".to_string());
    }

    fn close_contents(&mut self) {
        event!(target: "mdcat::book", Level::DEBUG, "Closing the table of contents");
        self.contents = None;
    }

    fn apply_to_document(&mut self, action: Action) -> bool {
        match action {
            Action::NextDocument => self.open(self.current() + 1),
            Action::PreviousDocument => self.open(self.current().saturating_sub(1)),
            Action::ToggleContents => {
                event!(target: "mdcat::book", Level::DEBUG, "Opening the table of contents");
                self.contents = Some(Contents::new(self.current(), self.book()));
            }
            Action::NextOrder => self.next_order(),
            Action::NextWindow => self.next_window(),
            Action::FollowLink => self.open_links(),
            Action::Back => self.go_back(),
            Action::Search => self.start_search(),
            Action::NextMatch => self.step_match(true),
            Action::PreviousMatch => self.step_match(false),
            Action::CloseContents => self.clear_search(),
            Action::Confirm | Action::ToggleMouse => {}
            Action::Quit => {
                event!(target: "mdcat::book", Level::DEBUG, "Quitting the pager");
                return false;
            }
            Action::PanRight
            | Action::PanLeft
            | Action::LineDown
            | Action::LineUp
            | Action::PageDown
            | Action::PageUp
            | Action::Top
            | Action::Bottom => move_within(self.panes.focused_mut(), action),
        }
        true
    }

    /// Scroll or pan the pane under the wheel, or focus the pane clicked on, never changing
    /// document; returns whether anything may need redrawing, so that mouse movement alone
    /// does not.
    pub(crate) fn handle_mouse(&mut self, mouse: MouseEvent) -> bool {
        let under = self.panes.pane_at(mouse.column, mouse.row);
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            return match under {
                Some(id) if self.contents.is_none() && self.links.is_none() => {
                    self.panes.focus_on(id);
                    true
                }
                _ => false,
            };
        }
        let Some(wheel) = Wheel::from_kind(mouse.kind) else {
            return false;
        };
        event!(target: "mdcat::book", Level::TRACE, ?wheel, pane = ?under, "Wheel");
        if let Some(links) = self.links.as_mut() {
            match wheel {
                Wheel::Up => links.move_by(-1),
                Wheel::Down => links.move_by(1),
                Wheel::Left | Wheel::Right => {}
            }
            return true;
        }
        if let Some(contents) = self.contents.as_mut() {
            match wheel {
                Wheel::Up => contents.move_by(-1),
                Wheel::Down => contents.move_by(1),
                Wheel::Left | Wheel::Right => {}
            }
            return true;
        }
        let id: PaneId = under.unwrap_or(self.panes.focus());
        if let Some(view) = self.panes.get_mut(id) {
            turn(view, wheel);
        }
        true
    }

    /// How far down its document the focused pane is: a percent, or `(END)` once its last line is
    /// visible, followed by the title of the document Right opens next, if any.
    fn progress(&self) -> String {
        let view = self.view();
        let max = view.max_scroll();
        if view.scroll() < max {
            let percent = u32::from(view.scroll()) * 100 / u32::from(max);
            return format!("{percent}%");
        }
        match self.book().chapters.get(view.current() + 1) {
            Some(next) => format!("(END) -> {}", next.title),
            None => "(END)".to_string(),
        }
    }

    /// Read the document at `path` unless it was read already.
    ///
    /// A document that cannot be read shows the error in its place, so the rest of the book
    /// stays readable.
    fn load(&mut self, path: &Path) {
        if self.documents.contains_key(path) {
            return;
        }
        let source = mdcat::read_input(path.to_string_lossy()).and_then(|(base_dir, input)| {
            let input = strip_frontmatter(&input);
            let markdown = match self.options.tabs {
                Some(tab_width) => expand_tabs(input, tab_width).into_owned(),
                None => input.to_string(),
            };
            Ok((Environment::for_local_directory(&base_dir)?, markdown))
        });
        let (environment, markdown) = match source {
            Ok(source) => source,
            Err(error) => {
                event!(
                    target: "mdcat::book",
                    Level::ERROR,
                    "Failed to read {}: {error:#}",
                    path.display()
                );
                let markdown = format!("**Error:** {}: {error:#}", path.display());
                let environment =
                    std::env::current_dir().and_then(|cwd| Environment::for_local_directory(&cwd));
                match environment {
                    Ok(environment) => (environment, markdown),
                    Err(error) => {
                        event!(target: "mdcat::book", Level::ERROR, %error, "No base directory");
                        return;
                    }
                }
            }
        };
        let mut render_options = self.render_options.clone().environment(environment);
        if self.options.toc {
            let file_ref = path.file_name().and_then(|name| name.to_str());
            render_options = render_options.toc(build_toc_events, file_ref.map(str::to_string));
        }
        let renderer = Renderer::new(render_options);
        self.documents
            .insert(path.to_path_buf(), Loaded { markdown, renderer });
    }

    /// The area to render the open document into: below the margin, at most `max_columns` wide.
    fn content_area(&self, body: Rect) -> Rect {
        let margin = if self.options.margin {
            MARGIN_COLUMNS.min(body.width)
        } else {
            0
        };
        Rect {
            x: body.x + margin,
            width: (body.width - margin).min(self.options.max_columns),
            ..body
        }
    }

    /// Draw the panes and the status line.
    pub(crate) fn draw(&mut self, frame: &mut Frame<'_>) {
        let [body, status] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(frame.area());
        let panes = self.panes.layout(body);
        // A pane on its own, whether the only one or zoomed, needs no border.
        let bordered = panes.len() > 1;
        for (id, area) in panes {
            let inner = if bordered {
                let block = self.pane_block(id);
                let inner = block.inner(area);
                frame.render_widget(block, area);
                inner
            } else {
                area
            };
            self.draw_pane(frame, id, self.content_area(inner));
        }
        frame.render_widget(self.status_line(status.width), status);
        let current = self.current();
        if let Some(links) = self.links.as_mut() {
            links.render(&self.books[self.order], body, frame.buffer_mut());
        }
        if let Some(contents) = self.contents.as_mut() {
            contents.render(
                &self.books[self.order],
                &self.recent,
                current,
                body,
                frame.buffer_mut(),
            );
        }
    }

    /// The border of the pane `id`, titled with its document; the focused one stands out.
    fn pane_block(&mut self, id: PaneId) -> Block<'static> {
        let focused = id == self.panes.focus();
        let chapters = &self.books[self.order].chapters;
        let title = self.panes.get_mut(id).map_or_else(String::new, |view| {
            let current = view.current();
            format!(
                " {}  {}/{} ",
                chapters[current].title,
                current + 1,
                chapters.len()
            )
        });
        if focused {
            let style = if self.options.plain {
                Style::new().add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)
            };
            Block::bordered()
                .border_type(BorderType::Thick)
                .border_style(style)
                .title(Line::styled(title, style.add_modifier(Modifier::REVERSED)))
        } else {
            let style = Style::new().add_modifier(Modifier::DIM);
            Block::bordered()
                .border_style(style)
                .title(Line::styled(title, style))
        }
    }

    /// Draw the document of the pane `id` into `area`.
    fn draw_pane(&mut self, frame: &mut Frame<'_>, id: PaneId, area: Rect) {
        let Some(view) = self.panes.get_mut(id) else {
            return;
        };
        view.resize(area.width, area.height);
        let path = view.path().to_path_buf();
        self.load(&path);
        let (Some(view), Some(loaded)) = (self.panes.get_mut(id), self.documents.get(&path)) else {
            return;
        };
        render_document(frame, area, view, loaded, self.image_picker.as_ref());
        // A resize or a re-render at a new width can leave the scroll or pan past the end.
        if view.scroll() > view.max_scroll() || view.column() > view.max_column() {
            view.scroll_to(view.scroll());
            view.pan_to(view.column());
            render_document(frame, area, view, loaded, self.image_picker.as_ref());
        }
        if let Some(search) = self.search.as_ref() {
            let matches = search::find(&view.line_texts(), search.query());
            search::highlight(
                frame.buffer_mut(),
                area,
                view.scroll(),
                view.column(),
                &matches,
                search.current(),
            );
        }
    }

    /// The active window and how many documents it keeps, like `all (17)` or `last 1w (3 of 17)`.
    fn window_label(&self) -> String {
        let total = self.full[self.order].chapters.len();
        let kept = self.book().chapters.len();
        match self.recent.window() {
            recent::Window::All => format!("all ({total})"),
            window => format!("{} ({kept} of {total})", window.label()),
        }
    }

    /// The status line: while a pane command is awaited or was refused, that; else the focused
    /// pane's title, position, pan offset if any line is clipped, whether it is zoomed and the
    /// mouse released, order source and progress, then the key hint.
    fn status_line(&self, width: u16) -> Line<'static> {
        if self.prefix {
            return Line::styled(
                format!(" {PREFIX_HINT}"),
                Style::new().add_modifier(Modifier::BOLD),
            );
        }
        if let Some(notice) = self.notice.as_deref() {
            return Line::styled(
                format!(" {notice}"),
                Style::new().add_modifier(Modifier::BOLD),
            );
        }
        let summary = self.search_summary();
        if let Some(summary) = summary.as_deref() {
            if self.search.as_ref().is_some_and(Search::is_editing) {
                return Line::styled(
                    format!(" {summary}_   Enter keep  Esc cancel"),
                    Style::new().add_modifier(Modifier::BOLD),
                );
            }
        }
        let find = summary.map_or_else(String::new, |s| format!("   {s}"));
        let book = self.book();
        let view = self.view();
        let chapter = &book.chapters[view.current()];
        let pan = match view.max_column() {
            0 => String::new(),
            max => format!("   col {}/{max}", view.column()),
        };
        let zoomed = if self.panes.is_zoomed() {
            "   zoomed"
        } else {
            ""
        };
        let released = if self.mouse { "" } else { "   mouse off" };
        let left = format!(
            " {}   {}/{}{pan}{find}{zoomed}{released}   {}   {}   {}",
            chapter.title,
            view.current() + 1,
            book.chapters.len(),
            self.window_label(),
            book.order_label(),
            self.progress()
        );
        let used = Line::from(left.as_str()).width() + KEY_HINT.len() + 1;
        let text = match usize::from(width).checked_sub(used) {
            Some(gap) if gap >= 2 => format!("{left}{}{KEY_HINT} ", " ".repeat(gap)),
            _ => left,
        };
        Line::styled(text, Style::new().add_modifier(Modifier::DIM))
    }

    /// Draw and handle input until the reader quits; resizes redraw at the new size.
    fn event_loop<B: Backend, W: io::Write>(
        &mut self,
        terminal: &mut Terminal<B>,
        capture: &mut Capture<W>,
    ) -> Result<()>
    where
        B::Error: Send + Sync + 'static,
    {
        loop {
            capture
                .set(self.mouse)
                .context("Failed to switch mouse capture")?;
            terminal
                .draw(|frame| self.draw(frame))
                .context("Failed to draw the pager")?;
            if !self.handle_input()? {
                return Ok(());
            }
        }
    }

    /// Wait for input that calls for a redraw; returns `false` once the reader asked to quit.
    ///
    /// A gesture sends a burst of wheel events, so these are all applied before redrawing.
    fn handle_input(&mut self) -> Result<bool> {
        let mut scrolled = false;
        loop {
            match input::read().context("Failed to read terminal input")? {
                Event::Key(key) => {
                    return Ok(self.handle_key(key));
                }
                Event::Mouse(mouse) => scrolled |= self.handle_mouse(mouse),
                Event::Resize(columns, rows) => {
                    event!(target: "mdcat::book", Level::TRACE, columns, rows, "Resized");
                    return Ok(true);
                }
                _ => return Ok(true),
            }
            if scrolled && !input::poll(Duration::ZERO).context("Failed to poll terminal input")? {
                return Ok(true);
            }
        }
    }
}

/// The index in `kept` of the document to show for a pane that was reading `path`: that
/// document if `kept` has it, else the next one of `full` that it has, else the previous one,
/// else the first.
fn nearest(full: &Book, kept: &Book, path: &Path) -> usize {
    let position = |wanted: &Path| {
        kept.chapters
            .iter()
            .position(|chapter| chapter.path == wanted)
    };
    if let Some(index) = position(path) {
        return index;
    }
    let Some(at) = full
        .chapters
        .iter()
        .position(|chapter| chapter.path == path)
    else {
        return 0;
    };
    let (before, after) = full.chapters.split_at(at);
    after
        .iter()
        .find_map(|chapter| position(&chapter.path))
        .or_else(|| {
            before
                .iter()
                .rev()
                .find_map(|chapter| position(&chapter.path))
        })
        .unwrap_or(0)
}

/// Whether `key` is Ctrl-C, which quits even after the pane prefix.
fn is_quit_chord(key: KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

/// Scroll or pan `view` as the key `action` asks.
fn move_within(view: &mut View, action: Action) {
    match action {
        Action::PanRight => view.pan_to(view.column().saturating_add(PAN_COLUMNS)),
        Action::PanLeft => view.pan_to(view.column().saturating_sub(PAN_COLUMNS)),
        Action::LineDown => view.scroll_to(view.scroll().saturating_add(1)),
        Action::LineUp => view.scroll_to(view.scroll().saturating_sub(1)),
        Action::PageDown => view.scroll_to(view.scroll().saturating_add(view.page())),
        Action::PageUp => view.scroll_to(view.scroll().saturating_sub(view.page())),
        Action::Top => view.scroll_to(0),
        Action::Bottom => view.scroll_to(u16::MAX),
        Action::NextDocument
        | Action::PreviousDocument
        | Action::ToggleContents
        | Action::CloseContents
        | Action::Confirm
        | Action::NextOrder
        | Action::NextWindow
        | Action::FollowLink
        | Action::Back
        | Action::Search
        | Action::NextMatch
        | Action::PreviousMatch
        | Action::ToggleMouse
        | Action::Quit => {}
    }
}

/// Scroll or pan `view` by one notch of the wheel.
fn turn(view: &mut View, wheel: Wheel) {
    match wheel {
        Wheel::Up => view.scroll_to(view.scroll().saturating_sub(mouse::WHEEL_LINES)),
        Wheel::Down => view.scroll_to(view.scroll().saturating_add(mouse::WHEEL_LINES)),
        Wheel::Left => view.pan_to(view.column().saturating_sub(mouse::WHEEL_COLUMNS)),
        Wheel::Right => view.pan_to(view.column().saturating_add(mouse::WHEEL_COLUMNS)),
    }
}

/// Render the open document of `view` where it is scrolled to.
fn render_document(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &mut View,
    loaded: &Loaded<'_>,
    picker: Option<&ImagePicker>,
) {
    let widget = MdcatWidget::with_renderer(loaded.markdown.as_str(), loaded.renderer.clone());
    frame.render_stateful_widget(widget, area, view.state_for_render(picker));
}

/// Find an image protocol for `images`, probing the terminal; `None` means text only.
///
/// Must run after the terminal entered raw mode, since it reads the terminal's answers.
fn image_picker(images: PagerImages) -> Option<ImagePicker> {
    if images == PagerImages::Off {
        return None;
    }
    let mut picker = match detect_image_picker() {
        Ok(picker) => picker,
        Err(error) => {
            event!(target: "mdcat::book", Level::WARN, %error, "Image detection failed");
            return None;
        }
    };
    match images {
        PagerImages::Forced(protocol) => picker.set_protocol_type(protocol),
        PagerImages::Auto if picker.protocol_type() == ImageProtocol::Halfblocks => {
            event!(target: "mdcat::book", Level::DEBUG, "No graphics protocol, text only");
            return None;
        }
        PagerImages::Auto | PagerImages::Off => {}
    }
    event!(
        target: "mdcat::book",
        Level::DEBUG,
        protocol = ?picker.protocol_type(),
        "Drawing images"
    );
    Some(picker)
}

/// Page through `book` on the terminal until the reader quits, restoring the terminal after.
pub fn run(
    book: Book,
    recent: Recent,
    settings: &Settings<'_>,
    resource_handler: &dyn ResourceUrlHandler,
    options: PagerOptions,
) -> Result<()> {
    event!(
        target: "mdcat::book",
        Level::DEBUG,
        ?options,
        documents = book.chapters.len(),
        "Starting the pager"
    );
    let mut terminal = ratatui::try_init().context("Failed to set up the terminal")?;
    mouse::release_on_panic();
    // Probe for images before capturing, so that mouse reports cannot mix into the answers.
    let picker = image_picker(options.images);
    let mut capture = Capture::new(io::stdout());
    let result = Pager::new(book, recent, settings, resource_handler, options, picker)
        .event_loop(&mut terminal, &mut capture);
    drop(capture);
    let restored = ratatui::try_restore();
    result?;
    restored.map_err(|error: io::Error| anyhow::anyhow!("Failed to restore the terminal: {error}"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use pulldown_cmark_mdcat::resources::NoopResourceHandler;
    use pulldown_cmark_mdcat::terminal::{TerminalProgram, TerminalSize};
    use pulldown_cmark_mdcat::Theme;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::crossterm::event::MouseEventKind;
    use syntect::parsing::SyntaxSet;

    use mdcat::args::BookOrder;

    use super::recent::Changes;
    use super::*;

    fn book() -> Book {
        fixture_book("long")
    }

    fn fixture_book(name: &str) -> Book {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/book")
            .join(name);
        Book::resolve(&root, BookOrder::Auto).unwrap()
    }

    fn options() -> PagerOptions {
        PagerOptions {
            max_columns: u16::MAX,
            margin: false,
            tabs: None,
            images: PagerImages::Off,
            smart_punctuation: false,
            emoji: false,
            toc: false,
            plain: false,
        }
    }

    fn settings(syntax_set: &SyntaxSet) -> Settings<'_> {
        Settings {
            terminal_capabilities: TerminalProgram::Ansi.capabilities(),
            terminal_size: TerminalSize::default(),
            syntax_set,
            theme: Theme::dark(),
            syntax_theme: None,
        }
    }

    fn row(buffer: &Buffer, y: u16) -> String {
        (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect::<String>()
    }

    /// The position of the first cell of `needle` inside the bordered contents overlay.
    fn find(buffer: &Buffer, needle: &str) -> (u16, u16) {
        (0..buffer.area.height)
            .find_map(|y| {
                let row = row(buffer, y);
                let inside = row.split('\u{2502}').nth(1)?;
                let start = row.find(inside)?;
                inside.find(needle).map(|offset| {
                    let byte = start + offset;
                    let x = row[..byte].chars().count();
                    (u16::try_from(x).unwrap(), y)
                })
            })
            .unwrap_or_else(|| panic!("{needle:?} not on screen:\n{}", screen(buffer)))
    }

    fn screen(buffer: &Buffer) -> String {
        (0..buffer.area.height)
            .map(|y| row(buffer, y))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Draw `pager` on a terminal of `width` x `height` and return what is on screen.
    fn draw(pager: &mut Pager<'_>, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| pager.draw(frame)).unwrap();
        terminal.backend().buffer().clone()
    }

    fn no_recent() -> Recent {
        Recent::new(Changes::default(), None)
    }

    fn with_pager(test: impl FnOnce(&mut Pager<'_>)) {
        with_pager_on("long", test);
    }

    fn with_pager_on(fixture: &str, test: impl FnOnce(&mut Pager<'_>)) {
        let book = fixture_book(fixture);
        let syntax_set = two_face::syntax::extra_newlines();
        let settings = settings(&syntax_set);
        let mut pager = Pager::new(
            book,
            no_recent(),
            &settings,
            &NoopResourceHandler,
            options(),
            None,
        );
        test(&mut pager);
    }

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// Draw the "flags" fixture with `options` and return what is on screen.
    fn flags_screen(options: PagerOptions) -> (Buffer, String) {
        let book = fixture_book("flags");
        let syntax_set = two_face::syntax::extra_newlines();
        let settings = settings(&syntax_set);
        let mut pager = Pager::new(
            book,
            no_recent(),
            &settings,
            &NoopResourceHandler,
            options,
            None,
        );
        let buffer = draw(&mut pager, 80, 24);
        let text = screen(&buffer);
        (buffer, text)
    }

    #[test]
    fn smart_punctuation_option_renders_typographic_quotes() {
        let (_, plain) = flags_screen(options());
        assert!(plain.contains("\"hello\""), "{plain}");
        let (_, smart) = flags_screen(PagerOptions {
            smart_punctuation: true,
            ..options()
        });
        assert!(smart.contains("\u{201c}hello\u{201d}"), "{smart}");
    }

    #[test]
    fn emoji_option_renders_shortcodes() {
        let (_, off) = flags_screen(options());
        assert!(off.contains(":tada:"), "{off}");
        let (_, on) = flags_screen(PagerOptions {
            emoji: true,
            ..options()
        });
        assert!(!on.contains(":tada:"), "{on}");
    }

    #[test]
    fn toc_option_lists_headings_before_the_document() {
        let (_, off) = flags_screen(options());
        assert_eq!(off.matches("Inner heading").count(), 1, "{off}");
        let (_, on) = flags_screen(PagerOptions {
            toc: true,
            ..options()
        });
        assert!(on.matches("Inner heading").count() >= 2, "{on}");
    }

    #[test]
    fn plain_option_draws_no_colour() {
        let coloured = |buffer: &Buffer| {
            buffer
                .content()
                .iter()
                .any(|cell| cell.fg != Color::Reset || cell.bg != Color::Reset)
        };
        let (styled, _) = flags_screen(options());
        assert!(coloured(&styled));
        let (plain, _) = flags_screen(PagerOptions {
            plain: true,
            ..options()
        });
        assert!(!coloured(&plain));
    }

    #[test]
    fn keys_map_to_actions() {
        let cases = [
            (KeyCode::Char('n'), Action::NextDocument),
            (KeyCode::Char(']'), Action::NextDocument),
            (KeyCode::Char('p'), Action::PreviousDocument),
            (KeyCode::Char('['), Action::PreviousDocument),
            (KeyCode::Right, Action::PanRight),
            (KeyCode::Char('l'), Action::PanRight),
            (KeyCode::Left, Action::PanLeft),
            (KeyCode::Char('h'), Action::PanLeft),
            (KeyCode::Down, Action::LineDown),
            (KeyCode::Up, Action::LineUp),
            (KeyCode::PageDown, Action::PageDown),
            (KeyCode::Char(' '), Action::PageDown),
            (KeyCode::PageUp, Action::PageUp),
            (KeyCode::Char('g'), Action::Top),
            (KeyCode::Char('G'), Action::Bottom),
            (KeyCode::Char('q'), Action::Quit),
            (KeyCode::Tab, Action::ToggleContents),
            (KeyCode::Esc, Action::CloseContents),
            (KeyCode::Enter, Action::Confirm),
            (KeyCode::Char('o'), Action::NextOrder),
            (KeyCode::Char('N'), Action::NextWindow),
            (KeyCode::Char('m'), Action::ToggleMouse),
        ];
        for (code, action) in cases {
            assert_eq!(action_for(press(code)), Some(action), "{code:?}");
        }
        assert_eq!(
            action_for(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(Action::Quit)
        );
        assert_eq!(action_for(press(KeyCode::Char('x'))), None);
    }

    #[test]
    fn next_and_previous_move_between_documents_and_stop_at_the_ends() {
        with_pager(|pager| {
            draw(pager, 60, 10);
            assert!(pager.apply(Action::PreviousDocument));
            assert_eq!(pager.current(), 0);
            pager.apply(Action::NextDocument);
            assert_eq!(pager.current(), 1);
            assert!(screen(&draw(pager, 60, 10)).contains("Second chapter"));
            pager.apply(Action::NextDocument);
            pager.apply(Action::NextDocument);
            assert_eq!(pager.current(), 1);
            pager.apply(Action::PreviousDocument);
            assert_eq!(pager.current(), 0);
            assert!(!pager.apply(Action::Quit));
        });
    }

    #[test]
    fn scrolling_is_clamped_to_the_document() {
        with_pager(|pager| {
            draw(pager, 60, 10);
            let view = 9;
            pager.apply(Action::LineDown);
            assert_eq!(pager.view().scroll(), 1);
            pager.apply(Action::LineUp);
            pager.apply(Action::LineUp);
            assert_eq!(pager.view().scroll(), 0);
            pager.apply(Action::PageDown);
            assert_eq!(pager.view().scroll(), view - 1);
            pager.apply(Action::PageUp);
            assert_eq!(pager.view().scroll(), 0);
            pager.apply(Action::Bottom);
            let bottom = pager.view().scroll();
            assert!(bottom > view, "the fixture is longer than two pages");
            pager.apply(Action::LineDown);
            pager.apply(Action::PageDown);
            assert_eq!(pager.view().scroll(), bottom);
            let screen = screen(&draw(pager, 60, 10));
            assert!(
                screen.contains("Last line of the first chapter"),
                "{screen}"
            );
            pager.apply(Action::Top);
            assert_eq!(pager.view().scroll(), 0);
        });
    }

    #[test]
    fn left_and_right_pan_over_clipped_lines_without_changing_document() {
        with_pager_on("wide", |pager| {
            let before = screen(&draw(pager, 40, 10));
            assert!(!before.contains("END_OF_WIDE_LINE"), "{before}");
            pager.apply(Action::PanLeft);
            assert_eq!(pager.view().column(), 0);
            for _ in 0..40 {
                pager.apply(Action::PanRight);
            }
            assert_eq!(pager.current(), 0);
            let panned = pager.view().column();
            assert!(panned > 0);
            assert_eq!(panned, pager.view().max_column());
            let buffer = draw(pager, 40, 10);
            assert!(
                screen(&buffer).contains("END_OF_WIDE_LINE"),
                "{}",
                screen(&buffer)
            );
            assert!(
                row(&buffer, 9).contains(&format!("col {panned}/{panned}")),
                "{:?}",
                row(&buffer, 9)
            );
            pager.apply(Action::NextDocument);
            draw(pager, 40, 10);
            pager.apply(Action::PanRight);
            assert_eq!((pager.current(), pager.view().column()), (1, 0));
            pager.apply(Action::PreviousDocument);
            assert_eq!(pager.view().column(), panned);
            // A wide enough terminal clips nothing, so the pan goes back to the left.
            let status = row(&draw(pager, 200, 10), 9);
            assert_eq!(pager.view().column(), 0);
            assert!(!status.contains("col "), "{status:?}");
        });
    }

    fn wheel(kind: MouseEventKind) -> MouseEvent {
        MouseEvent {
            kind,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        }
    }

    #[test]
    fn the_wheel_scrolls_without_changing_document() {
        with_pager(|pager| {
            draw(pager, 60, 10);
            assert!(pager.handle_mouse(wheel(MouseEventKind::ScrollDown)));
            assert_eq!(pager.view().scroll(), mouse::WHEEL_LINES);
            pager.handle_mouse(wheel(MouseEventKind::ScrollRight));
            pager.handle_mouse(wheel(MouseEventKind::ScrollLeft));
            assert_eq!((pager.current(), pager.view().column()), (0, 0));
            pager.handle_mouse(wheel(MouseEventKind::ScrollUp));
            pager.handle_mouse(wheel(MouseEventKind::ScrollUp));
            assert_eq!((pager.current(), pager.view().scroll()), (0, 0));
            assert!(!pager.handle_mouse(wheel(MouseEventKind::Moved)));
        });
    }

    #[test]
    fn the_wheel_pans_over_clipped_lines_without_changing_document() {
        with_pager_on("wide", |pager| {
            draw(pager, 40, 10);
            pager.handle_mouse(wheel(MouseEventKind::ScrollRight));
            assert_eq!(pager.view().column(), mouse::WHEEL_COLUMNS);
            for _ in 0..100 {
                pager.handle_mouse(wheel(MouseEventKind::ScrollRight));
            }
            assert_eq!(
                (pager.current(), pager.view().column()),
                (0, pager.view().max_column())
            );
            for _ in 0..100 {
                pager.handle_mouse(wheel(MouseEventKind::ScrollLeft));
            }
            assert_eq!((pager.current(), pager.view().column()), (0, 0));
        });
    }

    #[test]
    fn the_wheel_moves_the_selection_in_the_contents() {
        with_pager(|pager| {
            draw(pager, 60, 10);
            pager.apply(Action::ToggleContents);
            pager.handle_mouse(wheel(MouseEventKind::ScrollDown));
            pager.apply(Action::Confirm);
            assert_eq!((pager.current(), pager.view().scroll()), (1, 0));
        });
    }

    #[test]
    fn m_toggles_the_mouse_and_the_status_line_says_when_it_is_off() {
        with_pager(|pager| {
            assert!(pager.mouse);
            assert!(!row(&draw(pager, 80, 10), 9).contains("mouse"));
            pager.apply(Action::ToggleMouse);
            assert!(!pager.mouse);
            let status = row(&draw(pager, 80, 10), 9);
            assert!(status.contains("1/2   mouse off"), "{status:?}");
            pager.apply(Action::ToggleContents);
            pager.apply(Action::ToggleMouse);
            assert!(pager.mouse && pager.contents.is_some());
        });
    }

    /// Press Ctrl-b and then `code`.
    fn command(pager: &mut Pager<'_>, code: KeyCode) {
        let prefix = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL);
        assert!(pager.handle_key(prefix));
        assert!(pager.handle_key(press(code)));
    }

    #[test]
    fn ctrl_b_splits_panes_which_keep_their_own_document_and_scroll() {
        with_pager(|pager| {
            draw(pager, 80, 20);
            pager.apply(Action::PageDown);
            let before = pager.view().scroll();
            command(pager, KeyCode::Char('%'));
            assert_eq!(pager.panes.count(), 2);
            draw(pager, 80, 20);
            assert_eq!((pager.current(), pager.view().scroll()), (0, before));
            pager.apply(Action::NextDocument);
            draw(pager, 80, 20);
            pager.apply(Action::LineDown);
            command(pager, KeyCode::Left);
            assert_eq!((pager.current(), pager.view().scroll()), (0, before));
            let shown = screen(&draw(pager, 80, 20));
            assert!(shown.contains("First chapter  1/2"), "{shown}");
            assert!(shown.contains("Second chapter  2/2"), "{shown}");
            command(pager, KeyCode::Right);
            assert_eq!((pager.current(), pager.view().scroll()), (1, 1));
            command(pager, KeyCode::Char('"'));
            assert_eq!(pager.panes.count(), 3);
            draw(pager, 80, 20);
            assert_eq!((pager.current(), pager.view().scroll()), (1, 1));
        });
    }

    #[test]
    fn the_focused_pane_has_a_thick_cyan_border_and_a_reversed_title() {
        with_pager(|pager| {
            let single = screen(&draw(pager, 80, 12));
            assert!(
                !single.contains(['\u{2502}', '\u{2503}']),
                "one pane has no border:\n{single}"
            );
            command(pager, KeyCode::Char('%'));
            for focused in [40, 0] {
                let buffer = draw(pager, 80, 12);
                for x in [0, 40] {
                    let corner = &buffer[(x, 0)];
                    let title = &buffer[(x + 2, 0)];
                    if x == focused {
                        assert_eq!(corner.symbol(), "\u{250f}", "{}", screen(&buffer));
                        assert_eq!(corner.fg, Color::Cyan);
                        assert!(title.modifier.contains(Modifier::REVERSED));
                    } else {
                        assert_eq!(corner.symbol(), "\u{250c}", "{}", screen(&buffer));
                        assert!(corner.modifier.contains(Modifier::DIM));
                        assert!(!title.modifier.contains(Modifier::REVERSED));
                    }
                }
                command(pager, KeyCode::Char('o'));
            }
        });
    }

    #[test]
    fn clicking_focuses_a_pane_and_the_wheel_scrolls_the_one_under_it() {
        with_pager(|pager| {
            draw(pager, 80, 12);
            command(pager, KeyCode::Char('%'));
            draw(pager, 80, 12);
            let at = |kind, column| MouseEvent {
                column,
                row: 3,
                ..wheel(kind)
            };
            pager.handle_mouse(at(MouseEventKind::ScrollDown, 5));
            assert_eq!(pager.view().scroll(), 0, "the focused pane stayed");
            assert!(pager.handle_mouse(at(MouseEventKind::Down(MouseButton::Left), 5)));
            assert_eq!(pager.view().scroll(), mouse::WHEEL_LINES);
            pager.handle_key(press(KeyCode::Down));
            assert_eq!(pager.view().scroll(), mouse::WHEEL_LINES + 1);
            pager.handle_mouse(at(MouseEventKind::Down(MouseButton::Left), 75));
            assert_eq!(pager.view().scroll(), 0, "keys moved only the left pane");
        });
    }

    #[test]
    fn x_closes_and_z_zooms_but_the_last_pane_stays() {
        with_pager(|pager| {
            draw(pager, 80, 12);
            command(pager, KeyCode::Char('%'));
            pager.apply(Action::NextDocument);
            command(pager, KeyCode::Char('z'));
            let buffer = draw(pager, 80, 12);
            let shown = screen(&buffer);
            assert!(!shown.contains("First chapter"), "{shown}");
            assert!(row(&buffer, 11).contains("zoomed"), "{shown}");
            command(pager, KeyCode::Char('z'));
            assert!(screen(&draw(pager, 80, 12)).contains("First chapter"));
            command(pager, KeyCode::Char('x'));
            assert_eq!((pager.panes.count(), pager.current()), (1, 0));
            command(pager, KeyCode::Char('x'));
            assert_eq!(pager.panes.count(), 1);
            let status = row(&draw(pager, 80, 12), 11);
            assert!(status.contains("last pane stays open"), "{status:?}");
            pager.handle_key(press(KeyCode::Down));
            let status = row(&draw(pager, 80, 12), 11);
            assert!(status.contains("First chapter"), "{status:?}");
        });
    }

    #[test]
    fn the_prefix_shows_the_commands_and_swallows_only_the_next_key() {
        with_pager(|pager| {
            draw(pager, 80, 12);
            let prefix = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL);
            pager.handle_key(prefix);
            let status = row(&draw(pager, 80, 12), 11);
            assert!(status.contains("% \" split"), "{status:?}");
            assert!(pager.handle_key(press(KeyCode::Char('q'))), "not a quit");
            assert!(!pager.handle_key(press(KeyCode::Char('q'))));
            pager.handle_key(prefix);
            assert!(!pager.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
        });
    }

    #[test]
    fn a_small_terminal_refuses_to_split_and_survives_shrinking() {
        with_pager(|pager| {
            draw(pager, 30, 8);
            command(pager, KeyCode::Char('%'));
            assert_eq!(pager.panes.count(), 1);
            let status = row(&draw(pager, 30, 8), 7);
            assert!(status.contains("too small"), "{status:?}");
            draw(pager, 80, 30);
            command(pager, KeyCode::Char('%'));
            command(pager, KeyCode::Char('"'));
            assert_eq!(pager.panes.count(), 3);
            for (width, height) in [(5, 3), (1, 1), (80, 30)] {
                draw(pager, width, height);
            }
        });
    }

    #[test]
    fn each_document_keeps_its_scroll_position() {
        with_pager(|pager| {
            draw(pager, 60, 10);
            pager.apply(Action::PageDown);
            let first = pager.view().scroll();
            assert!(first > 0);
            pager.apply(Action::NextDocument);
            draw(pager, 60, 10);
            assert_eq!(pager.view().scroll(), 0);
            pager.apply(Action::LineDown);
            pager.apply(Action::PreviousDocument);
            assert_eq!(pager.view().scroll(), first);
            pager.apply(Action::NextDocument);
            assert_eq!(pager.view().scroll(), 1);
        });
    }

    #[test]
    fn status_line_shows_title_position_order_percent_and_hint() {
        with_pager(|pager| {
            let buffer = draw(pager, 140, 10);
            let status = row(&buffer, 9);
            assert!(
                status.starts_with(" First chapter   1/2   all (2)   README + by path   0%"),
                "{status:?}"
            );
            assert!(
                status.ends_with(
                    "n/p file  / search  f links  b back  N window  Tab contents  q quit "
                ),
                "{status:?}"
            );
        });
    }

    #[test]
    fn end_of_a_document_shows_end_and_the_next_title() {
        with_pager(|pager| {
            draw(pager, 80, 10);
            pager.apply(Action::PageDown);
            let status = row(&draw(pager, 80, 10), 9);
            assert!(
                status.contains("   1/2   all (2)   README + by path   "),
                "{status:?}"
            );
            assert!(!status.contains("(END)"), "{status:?}");
            pager.apply(Action::Bottom);
            let status = row(&draw(pager, 80, 10), 9);
            assert!(
                status.contains("all (2)   README + by path   (END) -> Second chapter"),
                "{status:?}"
            );
        });
    }

    #[test]
    fn end_of_the_last_document_has_no_next_title() {
        with_pager(|pager| {
            pager.apply(Action::NextDocument);
            draw(pager, 80, 10);
            pager.apply(Action::Bottom);
            let status = row(&draw(pager, 80, 10), 9);
            assert!(
                status.contains("2/2   all (2)   README + by path   (END) "),
                "{status:?}"
            );
            assert!(!status.contains("->  "), "{status:?}");
            assert!(!status.contains("(END) ->"), "{status:?}");
        });
    }

    #[test]
    fn narrow_status_line_drops_the_hint() {
        with_pager(|pager| {
            let status = row(&draw(pager, 30, 10), 9);
            assert!(status.starts_with(" First chapter   1/2"), "{status:?}");
            assert!(!status.contains("quit"), "{status:?}");
        });
    }

    #[test]
    fn resizing_re_renders_at_the_new_width_and_clamps_the_scroll() {
        with_pager(|pager| {
            let wide = screen(&draw(pager, 80, 10));
            let narrow = screen(&draw(pager, 30, 10));
            assert_ne!(wide, narrow);
            pager.apply(Action::Bottom);
            let bottom_narrow = pager.view().scroll();
            draw(pager, 80, 40);
            assert!(pager.view().scroll() < bottom_narrow);
        });
    }

    #[test]
    fn content_is_capped_and_indented() {
        let book = book();
        let syntax_set = two_face::syntax::extra_newlines();
        let settings = settings(&syntax_set);
        let options = PagerOptions {
            max_columns: 20,
            margin: true,
            ..options()
        };
        let pager = Pager::new(
            book,
            no_recent(),
            &settings,
            &NoopResourceHandler,
            options,
            None,
        );
        let area = pager.content_area(Rect::new(0, 0, 100, 9));
        assert_eq!(area, Rect::new(2, 0, 20, 9));
        let area = pager.content_area(Rect::new(0, 0, 1, 9));
        assert_eq!(area, Rect::new(1, 0, 0, 9));
    }

    #[test]
    fn documents_fill_a_wide_terminal_without_columns() {
        let book = book();
        let syntax_set = two_face::syntax::extra_newlines();
        let settings = settings(&syntax_set);
        let options = PagerOptions {
            max_columns: max_columns(None),
            ..options()
        };
        let mut pager = Pager::new(
            book,
            no_recent(),
            &settings,
            &NoopResourceHandler,
            options,
            None,
        );
        assert_eq!(
            pager.content_area(Rect::new(0, 0, 200, 9)),
            Rect::new(0, 0, 200, 9)
        );
        let shown = screen(&draw(&mut pager, 200, 9));
        assert!(
            shown.contains(
                "Paragraph 1 of the first chapter, long enough to wrap when the terminal is narrow."
            ),
            "{shown}"
        );
    }

    #[test]
    fn contents_are_closed_until_tab_opens_them() {
        with_pager(|pager| {
            let closed = screen(&draw(pager, 60, 10));
            assert!(!pager.contents.is_some());
            assert!(!closed.contains("Contents"), "{closed}");
            pager.apply(Action::ToggleContents);
            let open = screen(&draw(pager, 60, 10));
            assert!(open.contains("Contents 1/2"), "{open}");
            assert!(open.contains("First chapter"), "{open}");
            assert!(open.contains("Second chapter"), "{open}");
            assert!(open.contains("Enter open"), "{open}");
        });
    }

    #[test]
    fn contents_highlight_the_current_document() {
        with_pager(|pager| {
            pager.apply(Action::NextDocument);
            pager.apply(Action::ToggleContents);
            let buffer = draw(pager, 60, 10);
            let (x, y) = find(&buffer, "Second chapter");
            let cell = &buffer[(x, y)];
            assert!(cell.modifier.contains(Modifier::REVERSED), "selected");
            assert!(cell.modifier.contains(Modifier::BOLD), "current");
            let (x, y) = find(&buffer, " First chapter ");
            assert!(!buffer[(x + 1, y)].modifier.contains(Modifier::REVERSED));
        });
    }

    #[test]
    fn enter_jumps_to_the_selected_document_and_closes_the_contents() {
        with_pager(|pager| {
            draw(pager, 60, 10);
            pager.apply(Action::PageDown);
            let scroll = pager.view().scroll();
            pager.apply(Action::ToggleContents);
            pager.apply(Action::LineDown);
            // Changing document does nothing while the contents are open.
            pager.apply(Action::PreviousDocument);
            pager.apply(Action::Confirm);
            assert!(!pager.contents.is_some());
            assert_eq!(pager.current(), 1);
            let shown = screen(&draw(pager, 60, 10));
            assert!(!shown.contains("Contents"), "{shown}");
            pager.apply(Action::ToggleContents);
            pager.apply(Action::Top);
            pager.apply(Action::Confirm);
            assert_eq!(pager.current(), 0);
            assert_eq!(pager.view().scroll(), scroll);
        });
    }

    #[test]
    fn tab_or_esc_close_the_contents_without_moving() {
        for close in [Action::ToggleContents, Action::CloseContents] {
            with_pager(|pager| {
                draw(pager, 60, 10);
                pager.apply(Action::ToggleContents);
                pager.apply(Action::Bottom);
                pager.apply(close);
                assert!(!pager.contents.is_some());
                assert_eq!(pager.current(), 0);
                assert_eq!(pager.view().scroll(), 0);
                let shown = screen(&draw(pager, 60, 10));
                assert!(!shown.contains("Contents"), "{shown}");
            });
        }
    }

    #[test]
    fn o_switches_to_the_next_order_keeping_the_document_and_its_scroll() {
        let book = fixture_book("index-table");
        let syntax_set = two_face::syntax::extra_newlines();
        let settings = settings(&syntax_set);
        let mut pager = Pager::new(
            book,
            no_recent(),
            &settings,
            &NoopResourceHandler,
            options(),
            None,
        );
        pager.apply(Action::NextDocument);
        draw(&mut pager, 30, 4);
        pager.apply(Action::LineDown);
        assert_eq!(pager.view().path().file_name().unwrap(), "goals.md");
        let status = row(&draw(&mut pager, 120, 4), 3);
        assert!(
            status.contains("2/10   all (10)   README.md, by path +3 unlisted"),
            "{status:?}"
        );

        pager.apply(Action::NextOrder);
        assert_eq!(pager.view().path().file_name().unwrap(), "goals.md");
        assert_eq!(pager.current(), 4);
        let status = row(&draw(&mut pager, 120, 4), 3);
        assert!(
            status.contains("5/10   all (10)   README + by path"),
            "{status:?}"
        );

        pager.apply(Action::NextOrder);
        assert_eq!(pager.current(), 1);
        assert_eq!(pager.book().order, BookOrder::Auto);
        draw(&mut pager, 30, 4);
        assert_eq!(pager.view().scroll(), 1);
    }

    #[test]
    fn o_does_nothing_with_one_order_or_with_the_contents_open() {
        with_pager(|pager| {
            pager.apply(Action::NextDocument);
            pager.apply(Action::NextOrder);
            assert_eq!(pager.current(), 1);
            assert_eq!(pager.books.len(), 1);
            pager.apply(Action::ToggleContents);
            pager.apply(Action::NextOrder);
            assert!(pager.contents.is_some());
            assert_eq!(pager.current(), 1);
        });
    }

    #[test]
    fn quit_works_with_the_contents_open() {
        with_pager(|pager| {
            pager.apply(Action::ToggleContents);
            assert!(!pager.apply(Action::Quit));
        });
    }

    #[test]
    fn image_protocol_choice_maps_to_pager_images() {
        assert_eq!(PagerImages::from_choice(None), PagerImages::Auto);
        assert_eq!(
            PagerImages::from_choice(Some(ImageProtocolChoice::None)),
            PagerImages::Off
        );
        assert_eq!(
            PagerImages::from_choice(Some(ImageProtocolChoice::Kitty)),
            PagerImages::Forced(ImageProtocol::Kitty)
        );
    }

    #[test]
    fn max_columns_fills_the_width_unless_columns_is_given() {
        assert_eq!(max_columns(None), u16::MAX);
        assert_eq!(max_columns(Some(0)), u16::MAX);
        assert_eq!(max_columns(Some(100)), 100);
    }

    /// Run `test` on the `long` fixture (README.md, second.md) with README.md old and
    /// second.md changed an hour ago.
    fn with_recent_pager(since: Option<&str>, test: impl FnOnce(&mut Pager<'_>)) {
        let book = fixture_book("long");
        let ages: Vec<(String, i64)> = book
            .chapters
            .iter()
            .map(|chapter| {
                let recent = chapter.path.ends_with("second.md");
                (
                    chapter.path.to_string_lossy().into_owned(),
                    if recent { 3600 } else { 90 * 86400 },
                )
            })
            .collect();
        let ages: Vec<(&str, i64)> = ages
            .iter()
            .map(|(path, age)| (path.as_str(), *age))
            .collect();
        let changes = Changes::from_ages(100 * 86400, &ages);
        let recent = Recent::new(changes, since.map(recent::Since::parse));
        let syntax_set = two_face::syntax::extra_newlines();
        let settings = settings(&syntax_set);
        let mut pager = Pager::new(
            book,
            recent,
            &settings,
            &NoopResourceHandler,
            options(),
            None,
        );
        test(&mut pager);
    }

    #[test]
    fn n_cycles_the_windows_and_the_status_line_names_the_active_one() {
        with_recent_pager(None, |pager| {
            let status = |pager: &Pager<'_>| {
                pager
                    .status_line(200)
                    .spans
                    .iter()
                    .map(|span| span.content.to_string())
                    .collect::<String>()
            };
            assert!(status(pager).contains("all (2)"), "{}", status(pager));
            pager.apply(Action::NextWindow);
            assert_eq!(pager.book().chapters.len(), 1);
            assert!(
                status(pager).contains("last 1d (1 of 2)"),
                "{}",
                status(pager)
            );
            // The pane that was on README.md moved to the nearest document that is kept.
            assert!(pager.book().chapters[pager.current()]
                .path
                .ends_with("second.md"));
            pager.apply(Action::NextWindow);
            assert!(status(pager).contains("last 1w (1 of 2)"));
            pager.apply(Action::NextWindow);
            pager.apply(Action::NextWindow);
            assert!(status(pager).contains("all (2)"));
            assert_eq!(pager.book().chapters.len(), 2);
        });
    }

    #[test]
    fn a_since_window_opens_the_book_filtered_and_cycling_returns_to_all() {
        with_recent_pager(Some("3d"), |pager| {
            assert_eq!(pager.book().chapters.len(), 1);
            assert_eq!(pager.recent.window().label(), "since 3d");
            pager.apply(Action::NextWindow);
            assert_eq!(pager.recent.window().label(), "all");
            assert_eq!(pager.book().chapters.len(), 2);
        });
    }

    #[test]
    fn n_with_nothing_recent_says_so_and_n_is_ignored_in_the_contents() {
        with_pager(|pager| {
            pager.apply(Action::NextWindow);
            assert_eq!(
                pager.notice.as_deref(),
                Some("no documents changed recently")
            );
            assert_eq!(pager.recent.window().label(), "all");
        });
        with_recent_pager(None, |pager| {
            pager.apply(Action::ToggleContents);
            pager.apply(Action::NextWindow);
            assert_eq!(pager.recent.window().label(), "all");
        });
    }

    #[test]
    fn panes_move_to_the_nearest_kept_document() {
        let full = fixture_book("long");
        let kept = full
            .filtered(|chapter| chapter.path.ends_with("second.md"))
            .unwrap();
        assert_eq!(nearest(&full, &kept, &full.chapters[0].path), 0);
        let none = full
            .filtered(|chapter| chapter.path.ends_with("README.md"))
            .unwrap();
        assert_eq!(nearest(&full, &none, &full.chapters[1].path), 0);
        assert_eq!(nearest(&full, &kept, Path::new("elsewhere.md")), 0);
    }

    fn titles(pager: &Pager<'_>) -> Vec<String> {
        pager
            .book()
            .chapters
            .iter()
            .map(|c| c.title.clone())
            .collect()
    }

    fn follow_nth(pager: &mut Pager<'_>, nth: usize) {
        pager.apply(Action::FollowLink);
        for _ in 0..nth {
            pager.apply(Action::LineDown);
        }
        pager.apply(Action::Confirm);
    }

    #[test]
    fn f_lists_the_links_and_enter_opens_a_document_of_the_book() {
        with_pager_on("cross-links", |pager| {
            let before = titles(pager);
            pager.apply(Action::FollowLink);
            let shown = screen(&draw(pager, 100, 14));
            assert!(shown.contains("Links"), "{shown}");
            assert!(shown.contains("the second"), "{shown}");
            assert!(shown.contains("https://example.com/"), "{shown}");
            assert!(shown.contains("not in the book"), "{shown}");
            pager.apply(Action::Confirm);
            assert!(pager.links.is_none());
            assert_eq!(before[pager.current()], "Two");
        });
    }

    #[test]
    fn b_returns_through_the_followed_links_and_says_when_there_is_none() {
        with_pager_on("cross-links", |pager| {
            pager.apply(Action::Back);
            assert_eq!(pager.notice.as_deref(), Some("nowhere to go back to"));
            follow_nth(pager, 0);
            assert_eq!(pager.current(), 1);
            pager.apply(Action::Back);
            assert_eq!(pager.current(), 0);
            pager.apply(Action::Back);
            assert_eq!(pager.current(), 0);
        });
    }

    #[test]
    fn a_link_with_an_anchor_opens_its_document() {
        with_pager_on("cross-links", |pager| {
            follow_nth(pager, 1);
            assert_eq!(pager.current(), 1);
        });
    }

    #[test]
    fn external_and_unresolved_links_only_show_a_message() {
        with_pager_on("cross-links", |pager| {
            follow_nth(pager, 2);
            assert_eq!(pager.current(), 0);
            let status = row(&draw(pager, 100, 10), 9);
            assert!(status.contains("https://example.com/"), "{status:?}");
            assert!(status.contains("not opened"), "{status:?}");
            follow_nth(pager, 3);
            assert_eq!(pager.current(), 0);
            let status = row(&draw(pager, 100, 10), 9);
            assert!(status.contains("README.md"), "{status:?}");
        });
    }

    #[test]
    fn the_link_list_closes_without_moving_and_quits() {
        with_pager_on("cross-links", |pager| {
            for close in [Action::FollowLink, Action::CloseContents] {
                pager.apply(Action::FollowLink);
                assert!(pager.links.is_some());
                pager.apply(close);
                assert!(pager.links.is_none());
                assert_eq!(pager.current(), 0);
            }
            pager.apply(Action::FollowLink);
            assert!(!pager.apply(Action::Quit));
        });
    }

    #[test]
    fn a_document_without_links_says_so() {
        with_pager(|pager| {
            pager.apply(Action::FollowLink);
            assert!(pager.links.is_none());
            assert_eq!(pager.notice.as_deref(), Some("no links in this document"));
        });
    }

    #[test]
    fn f_b_and_backspace_are_bound() {
        assert_eq!(
            action_for(press(KeyCode::Char('f'))),
            Some(Action::FollowLink)
        );
        assert_eq!(action_for(press(KeyCode::Char('b'))), Some(Action::Back));
        assert_eq!(action_for(press(KeyCode::Backspace)), Some(Action::Back));
    }

    /// Type `text` into the pager as key presses.
    fn type_keys(pager: &mut Pager<'_>, text: &str) {
        for c in text.chars() {
            pager.handle_key(press(KeyCode::Char(c)));
        }
    }

    #[test]
    fn typing_a_query_scrolls_to_the_first_match_as_you_type() {
        with_pager(|pager| {
            draw(pager, 80, 10);
            assert_eq!(pager.view().scroll(), 0);
            pager.handle_key(press(KeyCode::Char('/')));
            type_keys(pager, "paragraph 9");
            assert!(pager.search.as_ref().unwrap().is_editing());
            let buffer = draw(pager, 80, 10);
            assert!(pager.view().scroll() > 0);
            assert!(
                screen(&buffer).contains("Paragraph 9"),
                "{}",
                screen(&buffer)
            );
            let status = row(&buffer, 9);
            assert!(status.starts_with(" /paragraph 9   1/"), "{status:?}");
        });
    }

    #[test]
    fn enter_keeps_the_search_and_escape_cancels_it() {
        with_pager(|pager| {
            draw(pager, 80, 10);
            pager.handle_key(press(KeyCode::Char('/')));
            type_keys(pager, "paragraph 9");
            pager.handle_key(press(KeyCode::Enter));
            assert!(!pager.search.as_ref().unwrap().is_editing());
            let kept = pager.view().scroll();
            assert!(kept > 0);
            // Typed characters are keys again once accepted.
            pager.handle_key(press(KeyCode::Char('g')));
            assert_eq!(pager.view().scroll(), 0);
            pager.handle_key(press(KeyCode::Esc));
            assert!(pager.search.is_none());

            pager.handle_key(press(KeyCode::Char('/')));
            type_keys(pager, "paragraph 9");
            draw(pager, 80, 10);
            assert!(pager.view().scroll() > 0);
            pager.handle_key(press(KeyCode::Esc));
            assert!(pager.search.is_none());
            assert_eq!(pager.view().scroll(), 0);
        });
    }

    #[test]
    fn typed_characters_do_not_trigger_actions_while_searching() {
        with_pager(|pager| {
            draw(pager, 80, 10);
            pager.handle_key(press(KeyCode::Char('/')));
            assert!(pager.handle_key(press(KeyCode::Char('q'))));
            type_keys(pager, "n");
            assert_eq!(pager.current(), 0);
            assert_eq!(pager.search.as_ref().unwrap().query(), "qn");
            pager.handle_key(press(KeyCode::Backspace));
            assert_eq!(pager.search.as_ref().unwrap().query(), "q");
        });
    }

    #[test]
    fn dot_and_comma_step_through_the_matches_and_wrap() {
        with_pager(|pager| {
            draw(pager, 80, 10);
            pager.handle_key(press(KeyCode::Char('/')));
            type_keys(pager, "paragraph");
            pager.handle_key(press(KeyCode::Enter));
            let count = pager.matches().len();
            assert!(count > 3);
            let at = |pager: &Pager<'_>| pager.search.as_ref().unwrap().current();
            assert_eq!(at(pager), 0);
            pager.handle_key(press(KeyCode::Char('.')));
            assert_eq!(at(pager), 1);
            pager.handle_key(press(KeyCode::Char(',')));
            pager.handle_key(press(KeyCode::Char(',')));
            assert_eq!(at(pager), count - 1);
            pager.handle_key(press(KeyCode::Char('.')));
            assert_eq!(at(pager), 0);
            // The current match is always on screen.
            pager.handle_key(press(KeyCode::Char(',')));
            let line = pager.matches()[count - 1].line;
            let scroll = usize::from(pager.view().scroll());
            assert!((scroll..scroll + 10).contains(&line));
        });
    }

    #[test]
    fn matches_are_highlighted_and_the_current_one_stands_out() {
        with_pager(|pager| {
            draw(pager, 80, 10);
            pager.handle_key(press(KeyCode::Char('/')));
            type_keys(pager, "paragraph");
            pager.handle_key(press(KeyCode::Enter));
            let buffer = draw(pager, 80, 10);
            let first = pager.matches()[0];
            let scroll = usize::from(pager.view().scroll());
            let y = u16::try_from(first.line - scroll).unwrap();
            let x = u16::try_from(first.column).unwrap();
            assert_eq!(buffer[(x, y)].bg, Color::Yellow);
            // A later visible match is marked, but differently.
            let other = pager
                .matches()
                .into_iter()
                .skip(1)
                .find(|m| m.line > first.line && m.line < scroll + 9)
                .unwrap();
            let y = u16::try_from(other.line - scroll).unwrap();
            let cell = &buffer[(u16::try_from(other.column).unwrap(), y)];
            assert_ne!(cell.bg, Color::Yellow);
            assert!(cell.modifier.contains(Modifier::REVERSED));
            // Text outside matches is untouched.
            assert_eq!(buffer[(x + 9, y)].bg, Color::Reset);
        });
    }

    #[test]
    fn the_status_line_counts_matches_and_reports_none() {
        with_pager(|pager| {
            draw(pager, 100, 10);
            pager.handle_key(press(KeyCode::Char('/')));
            type_keys(pager, "paragraph");
            pager.handle_key(press(KeyCode::Enter));
            let count = pager.matches().len();
            let status = row(&draw(pager, 100, 10), 9);
            assert!(
                status.contains(&format!("   /paragraph   1/{count}   ")),
                "{status:?}"
            );
            pager.handle_key(press(KeyCode::Char('.')));
            let status = row(&draw(pager, 100, 10), 9);
            assert!(status.contains(&format!("   2/{count}")), "{status:?}");

            pager.handle_key(press(KeyCode::Esc));
            pager.handle_key(press(KeyCode::Char('/')));
            type_keys(pager, "zzzqqq");
            let status = row(&draw(pager, 100, 10), 9);
            assert!(status.contains("/zzzqqq   no matches"), "{status:?}");
            pager.handle_key(press(KeyCode::Enter));
            assert_eq!(pager.notice.as_deref(), Some("no matches"));
        });
    }

    #[test]
    fn search_keys_do_not_collide_with_other_bindings() {
        assert_eq!(action_for(press(KeyCode::Char('/'))), Some(Action::Search));
        assert_eq!(
            action_for(press(KeyCode::Char('.'))),
            Some(Action::NextMatch)
        );
        assert_eq!(
            action_for(press(KeyCode::Char(','))),
            Some(Action::PreviousMatch)
        );
        assert_eq!(
            action_for(press(KeyCode::Char('n'))),
            Some(Action::NextDocument)
        );
        assert_eq!(
            action_for(press(KeyCode::Char('p'))),
            Some(Action::PreviousDocument)
        );
    }

    #[test]
    fn search_is_ignored_while_an_overlay_is_open() {
        with_pager(|pager| {
            pager.apply(Action::ToggleContents);
            pager.apply(Action::Search);
            assert!(pager.search.is_none());
        });
    }
}

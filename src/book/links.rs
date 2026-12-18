// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! The link list overlay of the book pager: the links of the open document, one of which the
//! reader follows, opening the document it names when that is part of the book.

use std::path::Path;

use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use pulldown_cmark_mdcat::markdown_options;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, StatefulWidget, Widget};
use tracing::{event, Level};

use super::contents::centred;
use super::order::LinkTarget;
use super::Book;

/// The key hint on the bottom border of the overlay.
const HINT: &str = " Enter follow  f/Esc close ";

/// A link of a document: the text it shows and where it points, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Link {
    pub text: String,
    pub target: String,
}

/// The links of `markdown` in document order, each text and target pair once.
pub(crate) fn document_links(markdown: &str) -> Vec<Link> {
    let mut links: Vec<Link> = Vec::new();
    let mut open: Option<Link> = None;
    for parsed in Parser::new_ext(markdown, markdown_options(false)) {
        match parsed {
            Event::Start(Tag::Link { dest_url, .. }) => {
                open = Some(Link {
                    text: String::new(),
                    target: dest_url.to_string(),
                });
            }
            Event::Text(text) | Event::Code(text) => {
                if let Some(link) = open.as_mut() {
                    link.text.push_str(&text);
                }
            }
            Event::End(TagEnd::Link) => {
                if let Some(mut link) = open.take() {
                    if link.text.trim().is_empty() {
                        link.text = link.target.clone();
                    }
                    if !links.contains(&link) {
                        links.push(link);
                    }
                }
            }
            _ => {}
        }
    }
    links
}

/// The open list of links: each with where it leads, and the one selected.
#[derive(Debug)]
pub(crate) struct LinkList {
    entries: Vec<(Link, LinkTarget)>,
    cursor: usize,
    state: ListState,
}

impl LinkList {
    /// The links of `markdown`, written in the document at `from`, resolved against `book`.
    pub(crate) fn new(markdown: &str, from: &Path, book: &Book) -> Self {
        let entries: Vec<(Link, LinkTarget)> = document_links(markdown)
            .into_iter()
            .map(|link| {
                let target = book.resolve_link(from, &link.target);
                (link, target)
            })
            .collect();
        event!(
            target: "mdcat::book",
            Level::DEBUG,
            links = entries.len(),
            "Opening the link list of {}",
            from.display()
        );
        LinkList {
            entries,
            cursor: 0,
            state: ListState::default(),
        }
    }

    /// Whether the document has no links.
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Move the selection by `delta` entries, stopping at the ends.
    pub(crate) fn move_by(&mut self, delta: isize) {
        let last = self.entries.len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(delta).min(last);
    }

    /// The selected link and where it leads.
    pub(crate) fn selected(&self) -> Option<&(Link, LinkTarget)> {
        self.entries.get(self.cursor)
    }

    /// Draw the overlay centred in `area`, over whatever is there.
    pub(crate) fn render(&mut self, book: &Book, area: Rect, buf: &mut Buffer) {
        let dim = Style::new().add_modifier(Modifier::DIM);
        let items: Vec<ListItem<'_>> = self
            .entries
            .iter()
            .map(|(link, target)| {
                let (note, style) = match target {
                    LinkTarget::Document { index, .. } => {
                        (format!("-> {}", book.chapters[*index].title), Style::new())
                    }
                    LinkTarget::SameDocument(anchor) => (format!("#{anchor}"), dim),
                    LinkTarget::External(url) => (url.clone(), dim),
                    LinkTarget::Unresolved(path) => (format!("{path} (not in the book)"), dim),
                };
                ListItem::new(Line::styled(format!(" {}  {note} ", link.text), style))
            })
            .collect();
        let widest = items.iter().map(ListItem::width).max().unwrap_or(0);
        let popup = centred(area, widest.max(HINT.len()), items.len());
        self.state.select(Some(self.cursor));
        let list = List::new(items)
            .block(Block::bordered().title(" Links ").title_bottom(HINT))
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
        Clear.render(popup, buf);
        StatefulWidget::render(list, popup, buf, &mut self.state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_come_out_in_order_with_their_text_once() {
        let markdown = "[a](a.md) and `x` [**b** c](b.md#s) [a](a.md) <https://e.com> [](c.md)";
        let links = document_links(markdown);
        let pairs: Vec<(&str, &str)> = links
            .iter()
            .map(|link| (link.text.as_str(), link.target.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("a", "a.md"),
                ("b c", "b.md#s"),
                ("https://e.com", "https://e.com"),
                ("c.md", "c.md")
            ]
        );
    }
}

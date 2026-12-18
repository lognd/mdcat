// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Search within the open document of the book pager: the query being typed, the matches in
//! the rendered lines and where to draw them highlighted.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use tracing::{event, Level};

/// One occurrence of the query in a rendered line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Match {
    /// The rendered line the match is on.
    pub(crate) line: usize,
    /// The display column the match starts at.
    pub(crate) column: usize,
    /// The display width of the match.
    pub(crate) width: usize,
}

/// The state of a search: the query, whether it is still being typed, and the match the
/// reader is at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Search {
    /// The text looked for, ignoring case.
    query: String,
    /// Whether keys still edit the query.
    editing: bool,
    /// The index of the current match.
    current: usize,
    /// The scroll offset when the search began, which cancelling returns to.
    origin: u16,
}

impl Search {
    /// Begin typing a query, remembering the scroll offset `origin` to return to on cancel.
    pub(crate) fn begin(origin: u16) -> Self {
        event!(target: "mdcat::book", Level::DEBUG, origin, "Starting a search");
        Self {
            query: String::new(),
            editing: true,
            current: 0,
            origin,
        }
    }

    /// The text looked for.
    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    /// Whether keys still edit the query.
    pub(crate) fn is_editing(&self) -> bool {
        self.editing
    }

    /// The scroll offset to return to when the search is cancelled.
    pub(crate) fn origin(&self) -> u16 {
        self.origin
    }

    /// Add `c` to the query.
    pub(crate) fn push(&mut self, c: char) {
        self.query.push(c);
    }

    /// Remove the last character of the query; returns whether there was one.
    pub(crate) fn pop(&mut self) -> bool {
        self.query.pop().is_some()
    }

    /// Stop editing and keep the matches for stepping through.
    pub(crate) fn accept(&mut self) {
        self.editing = false;
    }

    /// The index of the current match.
    pub(crate) fn current(&self) -> usize {
        self.current
    }

    /// Make match `index` the current one.
    pub(crate) fn set_current(&mut self, index: usize) {
        self.current = index;
    }

    /// The index of the match after the current one among `count`, wrapping around.
    pub(crate) fn next_index(&self, count: usize) -> usize {
        if count == 0 {
            0
        } else {
            (self.current + 1) % count
        }
    }

    /// The index of the match before the current one among `count`, wrapping around.
    pub(crate) fn previous_index(&self, count: usize) -> usize {
        if count == 0 {
            0
        } else {
            (self.current + count - 1) % count
        }
    }
}

/// The characters of `text` folded for comparing without regard to case.
fn fold(text: &str) -> Vec<char> {
    text.chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect()
}

/// Every occurrence of `query`, ignoring case, in `lines`, in reading order; none for an
/// empty query.
pub(crate) fn find(lines: &[String], query: &str) -> Vec<Match> {
    let needle = fold(query);
    if needle.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for (index, text) in lines.iter().enumerate() {
        let chars: Vec<char> = text.chars().collect();
        let folded = fold(text);
        let mut start = 0;
        while start + needle.len() <= folded.len() {
            if folded[start..start + needle.len()] == needle[..] {
                let before: String = chars[..start].iter().collect();
                let hit: String = chars[start..start + needle.len()].iter().collect();
                found.push(Match {
                    line: index,
                    column: Line::from(before).width(),
                    width: Line::from(hit).width(),
                });
                start += needle.len();
            } else {
                start += 1;
            }
        }
    }
    found
}

/// The index of the first match at or after rendered line `line`, wrapping to the first
/// match; `None` without matches.
pub(crate) fn first_from(matches: &[Match], line: usize) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    Some(matches.iter().position(|m| m.line >= line).unwrap_or(0))
}

/// Restyle the cells of `matches` in `buffer`, the document drawn in `area` scrolled by
/// `scroll` rows and `column` columns; the match `current` stands out from the others.
pub(crate) fn highlight(
    buffer: &mut Buffer,
    area: Rect,
    scroll: u16,
    column: u16,
    matches: &[Match],
    current: usize,
) {
    for (index, found) in matches.iter().enumerate() {
        let Some(row) = found.line.checked_sub(usize::from(scroll)) else {
            continue;
        };
        if row >= usize::from(area.height) {
            continue;
        }
        let style = if index == current {
            Style::new()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().add_modifier(Modifier::REVERSED)
        };
        for offset in 0..found.width {
            let Some(x) = (found.column + offset).checked_sub(usize::from(column)) else {
                continue;
            };
            if x >= usize::from(area.width) {
                break;
            }
            // Both are below the area's u16 extent, checked above.
            let (x, y) = (area.x + x as u16, area.y + row as u16);
            if let Some(cell) = buffer.cell_mut((x, y)) {
                cell.set_style(style);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &[&str]) -> Vec<String> {
        text.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn finds_every_occurrence_ignoring_case() {
        let found = find(&lines(&["Foo bar foo", "none", "FOO"]), "foo");
        assert_eq!(
            found,
            vec![
                Match {
                    line: 0,
                    column: 0,
                    width: 3
                },
                Match {
                    line: 0,
                    column: 8,
                    width: 3
                },
                Match {
                    line: 2,
                    column: 0,
                    width: 3
                },
            ]
        );
    }

    #[test]
    fn empty_query_matches_nothing() {
        assert!(find(&lines(&["abc"]), "").is_empty());
    }

    #[test]
    fn columns_count_display_width() {
        let found = find(&lines(&["\u{4e2d}\u{6587} x"]), "x");
        assert_eq!(
            found,
            vec![Match {
                line: 0,
                column: 5,
                width: 1
            }]
        );
    }

    #[test]
    fn first_from_wraps_to_the_first_match() {
        let found = find(&lines(&["a", "b", "a"]), "a");
        assert_eq!(first_from(&found, 1), Some(1));
        assert_eq!(first_from(&found, 3), Some(0));
        assert_eq!(first_from(&[], 0), None);
    }

    #[test]
    fn stepping_wraps_in_both_directions() {
        let mut search = Search::begin(0);
        search.set_current(2);
        assert_eq!(search.next_index(3), 0);
        search.set_current(0);
        assert_eq!(search.previous_index(3), 2);
        assert_eq!(search.next_index(0), 0);
    }
}

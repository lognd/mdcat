// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! The table of contents overlay of the book pager: every document in reading order, opened
//! on demand and closed again without a trace.
//!
//! The overlay only changes how the order is shown. Runs of generated pages fold into one row
//! (Right unfolds, Left folds), directories without a README get a heading, titles are shortened
//! and made distinct, and historical documents are dimmed. Every document stays selectable, so
//! reading order is untouched.

use std::collections::HashSet;
use std::path::Path;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, StatefulWidget, Widget};
use tracing::{event, Level};

use super::order::Chapter;
use super::recent::{format_age, Recent, Window};
use super::Book;

/// Columns of indent per nesting level of a document.
const INDENT: usize = 2;

/// The key hint on the bottom border of the overlay.
const HINT: &str = " Enter open  Left/Right fold  Tab/Esc close ";

/// The mark before a document that changed within the last week.
const RECENT_MARK: char = '*';

/// The heading above documents an index document left out.
const UNLISTED_HEADING: &str = "Unlisted";

/// The fewest consecutive generated documents that fold into one row.
const GROUP_MIN: usize = 3;

/// The longest title shown, in characters, before it is cut short.
const MAX_TITLE: usize = 40;

/// A row of the table of contents.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Row {
    /// The heading above a run of unlisted documents, at this depth; never selected.
    Unlisted(usize),
    /// The name of a directory without a README, at this depth; never selected.
    Directory(String, usize),
    /// The folded run of generated documents `start..end` at this depth.
    Group {
        start: usize,
        end: usize,
        depth: usize,
    },
    /// The document at this index in reading order.
    Chapter(usize),
}

impl Row {
    /// Whether the selection can rest on this row.
    fn selectable(&self) -> bool {
        matches!(self, Row::Group { .. } | Row::Chapter(_))
    }
}

/// The open table of contents: its rows and which document is selected.
#[derive(Debug)]
pub(crate) struct Contents {
    rows: Vec<Row>,
    /// For each row, the row of the group that hides it while folded.
    owner: Vec<Option<usize>>,
    /// The rows of the groups that are unfolded.
    open: HashSet<usize>,
    /// The titles to show, one per document.
    titles: Vec<String>,
    /// The row the selection rests on.
    cursor: usize,
    state: ListState,
    /// Rows of entries shown by the last render, for paging.
    view_height: u16,
}

impl Contents {
    /// Open the table of contents of `book`, selecting the `current` document.
    pub(crate) fn new(current: usize, book: &Book) -> Self {
        let base = base_directory(&book.target);
        let titles = display_titles(book, &base);
        let mut rows: Vec<Row> = Vec::new();
        let mut owner: Vec<Option<usize>> = Vec::new();
        let mut previous_directory: Option<&Path> = None;
        let mut index = 0;
        while index < book.chapters.len() {
            let chapter = &book.chapters[index];
            let starts_run = index == 0 || !book.chapters[index - 1].unlisted;
            if chapter.unlisted && starts_run {
                rows.push(Row::Unlisted(chapter.depth));
                owner.push(None);
            }
            let directory = chapter.path.parent();
            if directory != previous_directory {
                if let Some(name) = directory_heading(chapter, &base) {
                    rows.push(Row::Directory(name, chapter.depth.saturating_sub(1)));
                    owner.push(None);
                }
                previous_directory = directory;
            }
            let run = generated_run(&book.chapters, index);
            if run >= GROUP_MIN {
                let group = rows.len();
                rows.push(Row::Group {
                    start: index,
                    end: index + run,
                    depth: chapter.depth,
                });
                owner.push(None);
                for inner in index..index + run {
                    rows.push(Row::Chapter(inner));
                    owner.push(Some(group));
                }
                event!(
                    target: "mdcat::book",
                    Level::DEBUG,
                    run,
                    "Folded generated documents from {}",
                    chapter.path.display()
                );
                index += run;
            } else {
                rows.push(Row::Chapter(index));
                owner.push(None);
                index += 1;
            }
        }
        let cursor = rows
            .iter()
            .position(|row| *row == Row::Chapter(current))
            .unwrap_or(0);
        // The current document stays in view, so its group starts unfolded.
        let open: HashSet<usize> = owner[cursor].into_iter().collect();
        Contents {
            rows,
            owner,
            open,
            titles,
            cursor,
            state: ListState::default(),
            view_height: 0,
        }
    }

    /// Whether `row` shows: it is not inside a folded group.
    fn visible(&self, row: usize) -> bool {
        self.owner[row].is_none_or(|group| self.open.contains(&group))
    }

    /// The rows the selection can rest on now, in order.
    fn selectable_rows(&self) -> Vec<usize> {
        (0..self.rows.len())
            .filter(|row| self.rows[*row].selectable() && self.visible(*row))
            .collect()
    }

    /// The index of the selected document in reading order; for a folded group, its first.
    pub(crate) fn selected(&self) -> usize {
        match self.rows.get(self.cursor) {
            Some(Row::Chapter(index)) => *index,
            Some(Row::Group { start, .. }) => *start,
            Some(Row::Unlisted(_) | Row::Directory(..)) | None => 0,
        }
    }

    /// Select the row `delta` rows away, stopping at the first and last and skipping headings
    /// and the documents inside folded groups.
    pub(crate) fn move_by(&mut self, delta: isize) {
        let rows = self.selectable_rows();
        let position = rows.iter().position(|row| *row == self.cursor).unwrap_or(0);
        let position = position
            .saturating_add_signed(delta)
            .min(rows.len().saturating_sub(1));
        self.cursor = rows.get(position).copied().unwrap_or(self.cursor);
    }

    /// Unfold the group the selection is on.
    pub(crate) fn expand(&mut self) {
        if matches!(self.rows[self.cursor], Row::Group { .. }) {
            event!(target: "mdcat::book", Level::DEBUG, "Unfolding a group in the contents");
            self.open.insert(self.cursor);
        }
    }

    /// Fold the group the selection is on or in, leaving the selection on the group.
    pub(crate) fn collapse(&mut self) {
        let group = match self.rows[self.cursor] {
            Row::Group { .. } => Some(self.cursor),
            _ => self.owner[self.cursor],
        };
        if let Some(group) = group {
            event!(target: "mdcat::book", Level::DEBUG, "Folding a group in the contents");
            self.open.remove(&group);
            self.cursor = group;
        }
    }

    /// The number of entries a page up or down moves.
    pub(crate) fn page(&self) -> isize {
        isize::from(i16::try_from(self.view_height.saturating_sub(1).max(1)).unwrap_or(i16::MAX))
    }

    /// Draw the overlay centred in `area` over whatever is there, highlighting the selection and
    /// marking the `current` document. Each document shows how long ago it changed, and a `*`
    /// if that was within the last week; `recent` names the window the book is restricted to.
    pub(crate) fn render(
        &mut self,
        book: &Book,
        recent: &Recent,
        current: usize,
        area: Rect,
        buf: &mut Buffer,
    ) {
        let dim = Style::new().add_modifier(Modifier::DIM);
        let shown: Vec<usize> = (0..self.rows.len())
            .filter(|row| self.visible(*row))
            .collect();
        let entries: Vec<(String, String, Style)> = shown
            .iter()
            .map(|row| match &self.rows[*row] {
                Row::Unlisted(depth) => (
                    format!("  {}{UNLISTED_HEADING}", " ".repeat(depth * INDENT)),
                    String::new(),
                    dim.add_modifier(Modifier::ITALIC),
                ),
                Row::Directory(name, depth) => (
                    format!("  {}{name}/", " ".repeat(depth * INDENT)),
                    String::new(),
                    dim.add_modifier(Modifier::ITALIC),
                ),
                Row::Group { start, end, depth } => {
                    let chapters = &book.chapters[*start..*end];
                    let fold = if self.open.contains(row) { 'v' } else { '>' };
                    let mark = if chapters.iter().any(|c| recent.changes.is_recent(&c.path)) {
                        RECENT_MARK
                    } else {
                        ' '
                    };
                    (
                        format!(
                            "{mark} {}{fold} {} generated pages",
                            " ".repeat(depth * INDENT),
                            end - start
                        ),
                        String::new(),
                        if (*start..*end).contains(&current) {
                            Style::new().add_modifier(Modifier::BOLD)
                        } else {
                            dim
                        },
                    )
                }
                Row::Chapter(index) => {
                    let chapter = &book.chapters[*index];
                    let style = if *index == current {
                        Style::new().add_modifier(Modifier::BOLD)
                    } else if chapter.generated || chapter.historical {
                        dim
                    } else {
                        Style::new()
                    };
                    let mark = if recent.changes.is_recent(&chapter.path) {
                        RECENT_MARK
                    } else {
                        ' '
                    };
                    let age = format_age(recent.changes.age(&chapter.path));
                    (
                        format!(
                            "{mark} {}{}",
                            " ".repeat(chapter.depth * INDENT),
                            self.titles[*index]
                        ),
                        age,
                        style,
                    )
                }
            })
            .collect();
        self.state
            .select(shown.iter().position(|row| *row == self.cursor));
        let left_width = entries
            .iter()
            .map(|(left, _, _)| Line::from(left.as_str()).width())
            .max()
            .unwrap_or(0);
        let age_width = entries
            .iter()
            .map(|(_, age, _)| age.len())
            .max()
            .unwrap_or(0);
        let items: Vec<ListItem<'_>> = entries
            .iter()
            .map(|(left, age, style)| {
                let pad = left_width - Line::from(left.as_str()).width();
                let text = if age_width == 0 {
                    format!("{left}{} ", " ".repeat(pad))
                } else {
                    format!("{left}{}  {age:>age_width$} ", " ".repeat(pad))
                };
                ListItem::new(Line::styled(text, *style))
            })
            .collect();
        let widest = items.iter().map(ListItem::width).max().unwrap_or(0);
        let popup = centred(area, widest.max(HINT.len()), items.len());
        self.view_height = popup.height.saturating_sub(2);

        let block = Block::bordered()
            .title(match recent.window() {
                Window::All => format!(" Contents {}/{} ", current + 1, book.chapters.len()),
                window => format!(
                    " Contents {}/{} ({}) ",
                    current + 1,
                    book.chapters.len(),
                    window.label()
                ),
            })
            .title_bottom(HINT);
        let list = List::new(items)
            .block(block)
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
        Clear.render(popup, buf);
        StatefulWidget::render(list, popup, buf, &mut self.state);
    }
}

/// The directory the book's paths are relative to: the target, or the target file's directory.
fn base_directory(target: &Path) -> std::path::PathBuf {
    if target.is_dir() {
        target.to_path_buf()
    } else {
        target.parent().map(Path::to_path_buf).unwrap_or_default()
    }
}

/// How many documents from `start` on are generated, consecutively and in the same directory.
fn generated_run(chapters: &[Chapter], start: usize) -> usize {
    let directory = chapters[start].path.parent();
    chapters[start..]
        .iter()
        .take_while(|chapter| chapter.generated && chapter.path.parent() == directory)
        .count()
}

/// The name to head the directory of `chapter` with, if it starts a directory that has no
/// README or index of its own to head it, sits below `base`, and is laid out by path (its depth
/// is its directory level, which a summary's nesting does not follow).
fn directory_heading(chapter: &Chapter, base: &Path) -> Option<String> {
    let relative = chapter.path.strip_prefix(base).ok()?.parent()?;
    let level = relative.components().count();
    let stem = chapter.path.file_stem()?.to_string_lossy().to_lowercase();
    let introduces = stem == "readme" || stem == "index";
    (level > 0 && chapter.depth == level && !introduces)
        .then(|| relative.file_name()?.to_str().map(str::to_string))
        .flatten()
}

/// Shorten `title`: drop a trailing parenthetical, then cut it to [`MAX_TITLE`] characters.
fn shorten(title: &str) -> String {
    let mut title = title.trim();
    if let Some(open) = title.rfind(" (").filter(|_| title.ends_with(')')) {
        title = title[..open].trim_end();
    }
    if title.chars().count() <= MAX_TITLE {
        return title.to_string();
    }
    let cut: String = title.chars().take(MAX_TITLE - 3).collect();
    format!("{}...", cut.trim_end())
}

/// The title to show for each document of `book`: shortened, and where two documents still share
/// a title, followed by their directory, or directory and file name if that is no better.
fn display_titles(book: &Book, base: &Path) -> Vec<String> {
    let mut titles: Vec<String> = book
        .chapters
        .iter()
        .map(|chapter| shorten(&chapter.title))
        .collect();
    let part = |chapter: &Chapter, with_file: bool| {
        let directory = chapter
            .path
            .strip_prefix(base)
            .unwrap_or(&chapter.path)
            .parent()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned());
        let stem = chapter
            .path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        match (directory, with_file) {
            (Some(directory), true) => format!("{directory}/{stem}"),
            (Some(directory), false) => directory,
            (None, _) => stem,
        }
    };
    for with_file in [false, true] {
        let mut counts = std::collections::HashMap::new();
        for title in &titles {
            *counts.entry(title.clone()).or_insert(0_usize) += 1;
        }
        let mut changed = false;
        for (title, chapter) in titles.iter_mut().zip(&book.chapters) {
            if counts[title.as_str()] > 1 {
                *title = format!("{title} ({})", part(chapter, with_file));
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    titles
}

/// A rectangle centred in `area` fitting `columns` x `rows` of content plus a border, never
/// larger than `area` less a cell of room around it.
pub(super) fn centred(area: Rect, columns: usize, rows: usize) -> Rect {
    let fit = |content: usize, room: u16| {
        let wanted = u16::try_from(content.saturating_add(2)).unwrap_or(u16::MAX);
        wanted.min(room.saturating_sub(2).max(room.min(3)))
    };
    let width = fit(columns, area.width);
    let height = fit(rows, area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;

    use mdcat::args::BookOrder;

    use crate::book::order::{Chapter, OrderSource};
    use crate::book::recent::{Changes, Since};

    /// A book of `unlisted.len()` documents, the ones flagged true unlisted.
    fn book(unlisted: &[bool]) -> Book {
        Book {
            target: PathBuf::from("book"),
            order: BookOrder::Auto,
            chapters: unlisted
                .iter()
                .enumerate()
                .map(|(index, unlisted)| Chapter {
                    path: PathBuf::from(format!("{index}.md")),
                    title: format!("Doc {index}"),
                    depth: 0,
                    unlisted: *unlisted,
                    generated: false,
                    historical: false,
                })
                .collect(),
            sources: vec![OrderSource::Path],
        }
    }

    #[test]
    fn selection_starts_at_the_current_document_and_stops_at_the_ends() {
        let mut contents = Contents::new(2, &book(&[false; 4]));
        assert_eq!(contents.selected(), 2);
        contents.move_by(5);
        assert_eq!(contents.selected(), 3);
        contents.move_by(-10);
        assert_eq!(contents.selected(), 0);
    }

    #[test]
    fn unlisted_runs_get_a_heading_the_selection_skips() {
        let book = book(&[false, false, true, true]);
        let mut contents = Contents::new(1, &book);
        assert_eq!(
            contents.rows,
            vec![
                Row::Chapter(0),
                Row::Chapter(1),
                Row::Unlisted(0),
                Row::Chapter(2),
                Row::Chapter(3)
            ]
        );
        contents.move_by(1);
        assert_eq!(contents.selected(), 2);
        contents.move_by(-1);
        assert_eq!(contents.selected(), 1);
        contents.move_by(isize::MAX);
        assert_eq!(contents.selected(), 3);

        let mut buffer = Buffer::empty(Rect::new(0, 0, 40, 12));
        contents.render(
            &book,
            &Recent::new(Changes::default(), None),
            1,
            buffer.area,
            &mut buffer,
        );
        let screen: String = (0..12)
            .map(|y| (0..40).map(|x| buffer[(x, y)].symbol()).collect::<String>() + "\n")
            .collect();
        let doc = screen.find("Doc 1").unwrap();
        let heading = screen.find("Unlisted").unwrap();
        assert!(
            doc < heading && heading < screen.find("Doc 2").unwrap(),
            "{screen}"
        );
    }

    #[test]
    fn overlay_is_centred_and_fits_the_area() {
        assert_eq!(
            centred(Rect::new(0, 0, 80, 24), 20, 4),
            Rect::new(29, 9, 22, 6)
        );
        assert_eq!(
            centred(Rect::new(0, 0, 80, 24), 200, 100),
            Rect::new(1, 1, 78, 22)
        );
        assert_eq!(centred(Rect::new(0, 0, 2, 2), 20, 4), Rect::new(0, 0, 2, 2));
    }

    #[test]
    fn documents_show_their_change_age_and_recent_ones_are_marked() {
        let book = book(&[false; 3]);
        let changes = Changes::from_ages(
            100 * 86400,
            &[
                ("0.md", 2 * 3600),
                ("1.md", 3 * 86400),
                ("2.md", 30 * 86400),
            ],
        );
        let recent = Recent::new(changes, None);
        let mut contents = Contents::new(0, &book);
        let mut buffer = Buffer::empty(Rect::new(0, 0, 40, 10));
        contents.render(&book, &recent, 0, buffer.area, &mut buffer);
        let screen: Vec<String> = (0..10)
            .map(|y| (0..40).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect();
        let line = |title: &str| {
            screen
                .iter()
                .find(|line| line.contains(title))
                .unwrap()
                .trim()
        };
        assert!(
            line("Doc 0").contains("* Doc 0") && line("Doc 0").contains("2h"),
            "{screen:?}"
        );
        assert!(line("Doc 1").contains("* Doc 1") && line("Doc 1").contains("3d"));
        assert!(!line("Doc 2").contains('*') && line("Doc 2").contains("4w"));
    }

    #[test]
    fn the_title_names_a_window_other_than_all() {
        let book = book(&[false; 2]);
        let recent = Recent::new(Changes::default(), Some(Since::parse("3d")));
        let mut contents = Contents::new(0, &book);
        let mut buffer = Buffer::empty(Rect::new(0, 0, 40, 8));
        contents.render(&book, &recent, 0, buffer.area, &mut buffer);
        let screen: String = (0..8)
            .map(|y| (0..40).map(|x| buffer[(x, y)].symbol()).collect::<String>() + "\n")
            .collect();
        assert!(screen.contains("(since 3d)"), "{screen}");
    }

    /// A book of documents at `paths` (relative to `book/`), each with a title, in the order
    /// given; `flags` picks `(generated, historical)` per document.
    /// A real directory, so that the book's target reads as one.
    const BOOK: &str = "tests/book";

    fn laid_out(entries: &[(&str, &str, bool, bool)]) -> Book {
        let mut book = book(&[]);
        book.target = PathBuf::from(BOOK);
        book.chapters = entries
            .iter()
            .map(|(path, title, generated, historical)| {
                let path = PathBuf::from(BOOK).join(path);
                let depth = path.components().count() - 3;
                Chapter {
                    path,
                    title: (*title).to_string(),
                    depth,
                    unlisted: false,
                    generated: *generated,
                    historical: *historical,
                }
            })
            .collect();
        book
    }

    fn screen(contents: &mut Contents, book: &Book, current: usize, height: u16) -> String {
        let mut buffer = Buffer::empty(Rect::new(0, 0, 70, height));
        let recent = Recent::new(Changes::default(), None);
        contents.render(book, &recent, current, buffer.area, &mut buffer);
        (0..height)
            .map(|y| (0..70).map(|x| buffer[(x, y)].symbol()).collect::<String>() + "\n")
            .collect()
    }

    fn generated_book() -> Book {
        laid_out(&[
            ("README.md", "Home", false, false),
            ("rules/A1.md", "A1", true, false),
            ("rules/A2.md", "A2", true, false),
            ("rules/A3.md", "A3", true, false),
            ("rules/A4.md", "A4", true, false),
            ("zeta.md", "Zeta", false, false),
        ])
    }

    #[test]
    fn generated_runs_fold_into_one_row_and_stay_reachable_in_order() {
        let book = generated_book();
        let mut contents = Contents::new(0, &book);
        let folded = screen(&mut contents, &book, 0, 14);
        assert!(folded.contains("> 4 generated pages"), "{folded}");
        assert!(!folded.contains("A2"), "{folded}");
        // Down walks Home, the group, Zeta; Enter on the group opens its first page.
        contents.move_by(1);
        assert_eq!(contents.selected(), 1);
        contents.move_by(1);
        assert_eq!(contents.selected(), 5);
        contents.move_by(-1);
        contents.expand();
        let open = screen(&mut contents, &book, 0, 14);
        assert!(
            open.contains("v 4 generated pages") && open.contains("A4"),
            "{open}"
        );
        for expected in [1, 2, 3, 4, 5] {
            contents.move_by(1);
            assert_eq!(contents.selected(), expected);
        }
        // Folding from inside a group puts the selection on the group row.
        contents.move_by(-2);
        contents.collapse();
        assert_eq!(contents.selected(), 1);
        assert!(!screen(&mut contents, &book, 0, 14).contains("A2"));
    }

    #[test]
    fn the_group_holding_the_current_document_starts_unfolded() {
        let book = generated_book();
        let mut contents = Contents::new(3, &book);
        assert_eq!(contents.selected(), 3);
        assert!(screen(&mut contents, &book, 3, 14).contains("A3"));
    }

    #[test]
    fn short_generated_runs_are_not_folded() {
        let book = laid_out(&[("a.md", "A", true, false), ("b.md", "B", true, false)]);
        let mut contents = Contents::new(0, &book);
        let shown = screen(&mut contents, &book, 0, 8);
        assert!(shown.contains("A") && shown.contains("B") && !shown.contains("generated"));
    }

    #[test]
    fn directories_without_a_readme_get_a_heading() {
        let book = laid_out(&[
            ("README.md", "Home", false, false),
            ("log/one.md", "One", false, false),
            ("log/two.md", "Two", false, false),
            ("guide/README.md", "Guide", false, false),
            ("guide/x.md", "X", false, false),
        ]);
        let mut contents = Contents::new(0, &book);
        assert_eq!(
            contents
                .rows
                .iter()
                .filter(|row| matches!(row, Row::Directory(..)))
                .count(),
            1
        );
        let shown = screen(&mut contents, &book, 0, 12);
        assert!(
            shown.contains("log/") && !shown.contains("guide/"),
            "{shown}"
        );
        // The heading is never selected.
        contents.move_by(1);
        assert_eq!(contents.selected(), 1);
    }

    #[test]
    fn long_titles_are_shortened_and_duplicates_name_their_directory() {
        assert_eq!(shorten("Plan (draft, long note)"), "Plan");
        let long = "A very long title that goes on and on past the limit";
        let short = shorten(long);
        assert!(
            short.chars().count() <= MAX_TITLE && short.ends_with("..."),
            "{short}"
        );
        let book = laid_out(&[
            ("a/notes.md", "Notes", false, false),
            ("b/notes.md", "Notes (old)", false, false),
            ("b/more.md", "Other", false, false),
            ("c/x/notes.md", "Notes", false, false),
        ]);
        let titles = display_titles(&book, Path::new(BOOK));
        assert_eq!(titles[0], "Notes (a)");
        assert_eq!(titles[1], "Notes (b)");
        assert_eq!(titles[2], "Other");
        assert_eq!(titles[3], "Notes (x)");
    }

    #[test]
    fn historical_documents_are_dimmed() {
        let book = laid_out(&[("a.md", "Live", false, false), ("b.md", "Old", false, true)]);
        let mut contents = Contents::new(0, &book);
        let mut buffer = Buffer::empty(Rect::new(0, 0, 40, 6));
        let recent = Recent::new(Changes::default(), None);
        contents.render(&book, &recent, 0, buffer.area, &mut buffer);
        let modifier = |text: &str| {
            (0..6)
                .find_map(|y| {
                    let line: String = (0..40).map(|x| buffer[(x, y)].symbol()).collect();
                    line.find(text).map(|x| buffer[(x as u16, y)].modifier)
                })
                .unwrap()
        };
        assert!(modifier("Old").contains(Modifier::DIM));
        assert!(!modifier("Live").contains(Modifier::DIM));
    }
}

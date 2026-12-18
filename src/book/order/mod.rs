// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Resolve the reading order of a book, one directory at a time.
//!
//! Each directory takes its order from the most explicit source it has: an mdBook `SUMMARY.md`;
//! else an index document, a `README.md` or `index.md` whose tables and lists name most of the
//! directory, followed by what it leaves out; else its `README.md` or `index.md` first, then the
//! documents and subdirectories with a frontmatter weight by weight, then the rest in natural name
//! order. Subdirectories resolve the same way in their place.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use mdcat::args::BookOrder;
use mdcat::toc::first_heading;
use pulldown_cmark_mdcat::markdown_options;
use tracing::{event, Level};

use crate::picker::find_markdown_files;

mod frontmatter;
mod index;
mod link;
mod marker;
mod natural;
mod summary;

use index::index_references;
pub use link::LinkTarget;
use marker::{markers, Markers};
use natural::natural_cmp;
use summary::parse_summary;

/// The file name of the mdBook summary that defines a book's reading order.
pub const SUMMARY_FILE: &str = "SUMMARY.md";

/// File names that introduce their directory and come first in it, most preferred first.
const INDEX_FILES: [&str; 2] = ["README.md", "index.md"];

/// The fewest documents and subdirectories an index document must name to order its directory,
/// unless the directory has fewer.
const INDEX_MIN_ENTRIES: usize = 3;

/// Where part of a book's reading order came from, shown to the reader in the status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrderSource {
    /// The links of an mdBook summary, depth-first; the path is relative to the book.
    Summary(PathBuf),
    /// The documents an index document lists, in first-mention order; the path is relative to
    /// the book.
    Index(PathBuf),
    /// Navigation weights in the documents' frontmatter, like `nav_order` or `weight`.
    Frontmatter,
    /// No declared order: the directory's README or index first, then by name.
    Path,
}

impl fmt::Display for OrderSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OrderSource::Summary(path) | OrderSource::Index(path) => {
                write!(f, "{}", display_path(path))
            }
            OrderSource::Frontmatter => f.write_str("frontmatter"),
            OrderSource::Path => f.write_str("by path"),
        }
    }
}

/// One document of a book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chapter {
    /// The path of the document, relative to the working directory like the book target.
    pub path: PathBuf,
    /// The title to show for the document: its summary link text, else its first heading,
    /// else its file stem.
    pub title: String,
    /// How deeply the document nests: its directory level below the book, plus its list level
    /// in a summary; 0 at the top.
    pub depth: usize,
    /// Whether an index document ordered the document's directory but left the document out,
    /// so that it was appended after the listed ones.
    pub unlisted: bool,
    /// Whether a tool generated the document (see [`marker`]), so the contents folds it away.
    pub generated: bool,
    /// Whether the document says its status is historical or superseded.
    pub historical: bool,
}

/// Every order, in the order the pager offers them.
const ORDERS: [BookOrder; 5] = [
    BookOrder::Auto,
    BookOrder::Summary,
    BookOrder::Index,
    BookOrder::Frontmatter,
    BookOrder::Path,
];

/// A set of Markdown documents in reading order.
#[derive(Debug, Clone)]
pub struct Book {
    /// The directory or file the book was resolved from.
    pub target: PathBuf,
    /// The order the book was resolved with.
    pub order: BookOrder,
    /// The documents in reading order; never empty.
    pub chapters: Vec<Chapter>,
    /// Every source the order came from, in the order they were first used.
    pub sources: Vec<OrderSource>,
}

impl Book {
    /// Resolve the book at `target`: a directory, or a summary or index file.
    ///
    /// A directory resolves in `order`. A file named `SUMMARY.md` reads as a summary; any other
    /// file as the index of its directory, however few documents it names, whatever `order`.
    /// Fails if `target` is neither a directory nor a file, if a file given as `target` cannot
    /// be read, if `order` is [`BookOrder::Summary`] and there is no summary, or if the book has
    /// no documents.
    pub fn resolve(target: &Path, order: BookOrder) -> Result<Book> {
        let book = if target.is_dir() {
            let mut resolver = Resolver::new(target, order);
            resolver.directory(target);
            let book = resolver.finish(target);
            let has_summary = book
                .sources
                .iter()
                .any(|source| matches!(source, OrderSource::Summary(_)));
            if order == BookOrder::Summary && !has_summary {
                bail!("No {SUMMARY_FILE} to read in {}", target.display());
            }
            book
        } else if target.is_file() {
            let directory = target.parent().unwrap_or_else(|| Path::new(""));
            let mut resolver = Resolver::new(directory, order);
            let is_summary = target
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(SUMMARY_FILE));
            if is_summary {
                resolver.summary(directory, target)?;
            } else {
                let markdown = std::fs::read_to_string(target)
                    .with_context(|| format!("Failed to read {}", target.display()))?;
                let index = resolver.read_index(directory, target, &markdown);
                resolver.index(directory, index);
            }
            resolver.finish(target)
        } else {
            bail!(
                "{} is neither a directory nor a summary file",
                target.display()
            );
        };
        if book.chapters.is_empty() {
            bail!("No Markdown documents to read in {}", target.display());
        }
        event!(
            target: "mdcat::book",
            Level::DEBUG,
            order = book.order_label(),
            chapters = book.chapters.len(),
            "Resolved book {}",
            target.display()
        );
        Ok(book)
    }

    /// This book in every order that applies to it and gives a different sequence, this order
    /// first, then the others in the order of [`BookOrder`]'s variants after it.
    ///
    /// An order applies if the book has its source somewhere; `auto` and `path` always apply.
    pub fn alternatives(&self) -> Vec<Book> {
        let start = ORDERS
            .iter()
            .position(|order| *order == self.order)
            .unwrap_or(0);
        let mut books = vec![self.clone()];
        for order in ORDERS.iter().cycle().skip(start + 1).take(ORDERS.len() - 1) {
            let Ok(book) = Book::resolve(&self.target, *order) else {
                continue;
            };
            let applies = book.sources.iter().any(|source| {
                matches!(
                    (order, source),
                    (BookOrder::Auto | BookOrder::Path, _)
                        | (BookOrder::Summary, OrderSource::Summary(_))
                        | (BookOrder::Index, OrderSource::Index(_))
                        | (BookOrder::Frontmatter, OrderSource::Frontmatter)
                )
            });
            let new = books.iter().all(|other| other.paths() != book.paths());
            event!(
                target: "mdcat::book",
                Level::DEBUG,
                ?order,
                applies,
                new,
                "Alternative order"
            );
            if applies && new {
                books.push(book);
            }
        }
        books
    }

    fn paths(&self) -> Vec<&Path> {
        self.chapters
            .iter()
            .map(|chapter| chapter.path.as_path())
            .collect()
    }

    /// Describe where the reading order came from, and how many documents an index left out,
    /// for the status line.
    pub fn order_label(&self) -> String {
        let sources = match self.sources.as_slice() {
            [OrderSource::Path] => "README + by path".to_string(),
            sources => sources
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
        };
        match self.unlisted() {
            0 => sources,
            unlisted => format!("{sources} +{unlisted} unlisted"),
        }
    }

    /// How many documents index documents left out.
    pub fn unlisted(&self) -> usize {
        self.chapters
            .iter()
            .filter(|chapter| chapter.unlisted)
            .count()
    }

    /// The book with only the chapters `keep` accepts, in the same order; `None` if none remain.
    pub fn filtered(&self, keep: impl Fn(&Chapter) -> bool) -> Option<Book> {
        let chapters: Vec<Chapter> = self
            .chapters
            .iter()
            .filter(|chapter| keep(chapter))
            .cloned()
            .collect();
        (!chapters.is_empty()).then(|| Book {
            chapters,
            ..self.clone()
        })
    }

    /// The book's documents in reading order, as file names for [`mdcat::process_file`].
    pub fn filenames(&self) -> Vec<String> {
        self.chapters
            .iter()
            .map(|chapter| chapter.path.to_string_lossy().into_owned())
            .collect()
    }
}

/// A book under construction: every Markdown file below its root and what is placed so far.
struct Resolver {
    root: PathBuf,
    order: BookOrder,
    /// Every Markdown file below the root, honouring ignore files.
    files: Vec<PathBuf>,
    chapters: Vec<Chapter>,
    sources: Vec<OrderSource>,
    placed: HashSet<PathBuf>,
    /// How many index documents are placing what they leave out; above 0 marks documents placed
    /// as unlisted.
    unlisted: usize,
}

/// What an index document names: a document, or a subdirectory to place whole.
#[derive(Debug, Clone, PartialEq, Eq)]
enum IndexEntry {
    Document(PathBuf),
    Directory(PathBuf),
}

/// A candidate index document and the entries it names, resolved and deduplicated.
#[derive(Debug)]
struct Index {
    path: PathBuf,
    entries: Vec<IndexEntry>,
    /// How many of the directory's documents and subdirectories the entries reach.
    covered: usize,
}

impl Resolver {
    fn new(root: &Path, order: BookOrder) -> Self {
        Resolver {
            root: root.to_path_buf(),
            order,
            files: find_markdown_files(root),
            chapters: Vec::new(),
            sources: Vec::new(),
            placed: HashSet::new(),
            unlisted: 0,
        }
    }

    fn finish(self, target: &Path) -> Book {
        Book {
            target: target.to_path_buf(),
            order: self.order,
            chapters: self.chapters,
            sources: self.sources,
        }
    }

    /// Place every document of `directory` in its order, recursing into subdirectories.
    fn directory(&mut self, directory: &Path) {
        let summary = directory.join(SUMMARY_FILE);
        let summaries = matches!(self.order, BookOrder::Auto | BookOrder::Summary);
        if summaries && summary.is_file() {
            match self.summary(directory, &summary) {
                Ok(()) => return,
                Err(error) => event!(
                    target: "mdcat::book",
                    Level::WARN,
                    "Ignoring unreadable summary: {error:#}"
                ),
            }
        }
        let indexes = matches!(self.order, BookOrder::Auto | BookOrder::Index);
        match self.find_index(directory).filter(|_| indexes) {
            Some(index) => self.index(directory, index),
            None => self.by_path(directory),
        }
    }

    /// The index document of `directory`: the README or index naming the most of its documents
    /// and subdirectories, if it names at least half of them and at least
    /// [`INDEX_MIN_ENTRIES`] (or all, if there are fewer); in [`BookOrder::Index`], if it names
    /// any.
    fn find_index(&self, directory: &Path) -> Option<Index> {
        if !matches!(self.order, BookOrder::Auto | BookOrder::Index) {
            return None;
        }
        let children = self.children(directory);
        let total = children.len().saturating_sub(1);
        let index = children
            .iter()
            .filter(|(path, is_directory)| !is_directory && index_rank(&file_name(path)) < INDEX_FILES.len())
            .filter_map(|(path, _)| {
                let markdown = std::fs::read_to_string(path)
                    .inspect_err(|error| {
                        event!(target: "mdcat::book", Level::WARN, %error, "Cannot read {}", path.display());
                    })
                    .ok()?;
                Some(self.read_index(directory, path, &markdown))
            })
            .max_by(|left, right| {
                left.covered.cmp(&right.covered).then_with(|| {
                    // Prefer README.md over index.md on a tie.
                    index_rank(&file_name(&right.path)).cmp(&index_rank(&file_name(&left.path)))
                })
            })?;
        let forced = self.order == BookOrder::Index;
        let enough = index.covered > 0
            && (forced
                || (index.covered >= INDEX_MIN_ENTRIES.min(total) && index.covered * 2 >= total));
        event!(
            target: "mdcat::book",
            Level::DEBUG,
            covered = index.covered,
            total,
            enough,
            "Candidate index {}",
            index.path.display()
        );
        enough.then_some(index)
    }

    /// Resolve the references of the index document at `path` (in `directory`) to the documents
    /// and subdirectories below `directory` they name, in first-mention order, once each.
    fn read_index(&self, directory: &Path, path: &Path, markdown: &str) -> Index {
        let base = path.parent().unwrap_or(directory);
        let directory = normalise(directory);
        let own = normalise(path);
        let mut entries: Vec<IndexEntry> = Vec::new();
        let mut covered = HashSet::new();
        for reference in index_references(pulldown_cmark_mdcat::strip_frontmatter(markdown)) {
            let Some(entry) = self.resolve_reference(&directory, base, &reference) else {
                event!(
                    target: "mdcat::book",
                    Level::DEBUG,
                    reference,
                    "Skipping index reference to nothing in {}",
                    directory.display()
                );
                continue;
            };
            let target = match &entry {
                IndexEntry::Document(path) | IndexEntry::Directory(path) => path,
            };
            if *target == own || entries.contains(&entry) {
                continue;
            }
            if let Some(child) = target
                .strip_prefix(&directory)
                .ok()
                .and_then(|relative| relative.components().next())
            {
                covered.insert(directory.join(child));
            }
            entries.push(entry);
        }
        Index {
            path: own,
            entries,
            covered: covered.len(),
        }
    }

    /// The document or subdirectory below `directory` that `reference`, relative to `base`,
    /// names, if it exists: a subdirectory's README or index names the subdirectory.
    fn resolve_reference(
        &self,
        directory: &Path,
        base: &Path,
        reference: &str,
    ) -> Option<IndexEntry> {
        if reference.is_empty() || url::Url::parse(reference).is_ok() || reference.starts_with('/')
        {
            return None;
        }
        let target = normalise(base.join(reference));
        if target == directory || !target.starts_with(directory) {
            return None;
        }
        let is_file = self.files.iter().any(|file| normalise(file) == target);
        if is_file {
            let parent = target.parent().unwrap_or(directory);
            let introduces_subdirectory =
                parent != directory && index_rank(&file_name(&target)) < INDEX_FILES.len();
            return Some(if introduces_subdirectory {
                IndexEntry::Directory(parent.to_path_buf())
            } else {
                IndexEntry::Document(target)
            });
        }
        let holds_documents = self
            .files
            .iter()
            .any(|file| normalise(file).starts_with(&target));
        holds_documents.then_some(IndexEntry::Directory(target))
    }

    /// Place `index` and the entries it names, then the rest of `directory` as unlisted.
    fn index(&mut self, directory: &Path, index: Index) {
        event!(
            target: "mdcat::book",
            Level::DEBUG,
            entries = index.entries.len(),
            "Ordering {} by {}",
            directory.display(),
            index.path.display()
        );
        self.note(OrderSource::Index(self.relative(&index.path)));
        let level = self.level(directory);
        let normal = normalise(directory);
        let entries = natural_unless_signal(index.entries);
        // A README the index covers is the front page, even before an `index.md` that covers it.
        if let Some(readme) = entries.iter().find_map(|entry| match entry {
            IndexEntry::Document(path)
                if path.parent() == Some(normal.as_path()) && index_rank(&file_name(path)) == 0 =>
            {
                Some(path.clone())
            }
            _ => None,
        }) {
            if readme != index.path {
                self.place(readme, None, level);
            }
        }
        self.place(index.path, None, level);
        for entry in entries {
            match entry {
                IndexEntry::Document(path) => {
                    if let Some(subdirectory) = self.unplaced_subdirectory(&normal, &path) {
                        event!(
                            target: "mdcat::book",
                            Level::DEBUG,
                            "Placing {} first, since the index lists {} inside it",
                            subdirectory.display(),
                            path.display()
                        );
                        self.directory(&subdirectory);
                    }
                    let level = self.level(path.parent().unwrap_or(directory));
                    self.place(path, None, level);
                }
                IndexEntry::Directory(path) => self.directory(&path),
            }
        }
        self.unlisted += 1;
        self.by_path(directory);
        self.unlisted -= 1;
    }

    /// The subdirectory of `directory` holding `document` below it, if nothing of it is placed
    /// yet, so that its own README can lead it.
    fn unplaced_subdirectory(&self, directory: &Path, document: &Path) -> Option<PathBuf> {
        let first = document
            .strip_prefix(directory)
            .ok()?
            .components()
            .next()
            .filter(|_| document.parent() != Some(directory))?;
        let subdirectory = directory.join(first);
        (!self
            .placed
            .iter()
            .any(|path| path.starts_with(&subdirectory)))
        .then_some(subdirectory)
    }

    /// Place the chapters `summary` lists, resolving its links against `directory`.
    fn summary(&mut self, directory: &Path, summary: &Path) -> Result<()> {
        let markdown = std::fs::read_to_string(summary)
            .with_context(|| format!("Failed to read {}", summary.display()))?;
        event!(
            target: "mdcat::book",
            Level::DEBUG,
            "Ordering {} by {}",
            directory.display(),
            summary.display()
        );
        self.note(OrderSource::Summary(self.relative(summary)));
        let base = self.level(directory);
        for entry in parse_summary(&markdown) {
            let title = Some(entry.title.trim().to_string()).filter(|title| !title.is_empty());
            self.place(directory.join(&entry.target), title, base + entry.depth);
        }
        Ok(())
    }

    /// Place `directory`'s README or index first, then its documents and subdirectories with a
    /// frontmatter weight by weight, then the rest by name.
    fn by_path(&mut self, directory: &Path) {
        let mut children: Vec<_> = self
            .children(directory)
            .into_iter()
            .map(|(child, is_directory)| {
                let weight = self.weight(&child, is_directory);
                let name = file_name(&child);
                let rank = if is_directory {
                    INDEX_FILES.len()
                } else {
                    index_rank(&name)
                };
                let historical = !is_directory && self.is_historical(&child);
                (child, is_directory, rank, weight, name, historical)
            })
            .collect();
        if self.unlisted == 0
            && children
                .iter()
                .any(|(_, _, rank, weight, ..)| *rank == INDEX_FILES.len() && weight.is_some())
        {
            self.note(OrderSource::Frontmatter);
        }
        children.sort_by(|left, right| {
            let (_, _, left_rank, left_weight, left_name, left_historical) = left;
            let (_, _, right_rank, right_weight, right_name, right_historical) = right;
            // Historical documents come after the live ones, whatever their weight or name.
            left_rank
                .cmp(right_rank)
                .then_with(|| left_historical.cmp(right_historical))
                .then_with(|| match (left_weight, right_weight) {
                    (Some(left), Some(right)) => left.total_cmp(right),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => Ordering::Equal,
                })
                .then_with(|| natural_cmp(left_name, right_name))
        });
        let children: Vec<_> = children
            .into_iter()
            .map(|(child, is_directory, ..)| (child, is_directory))
            .collect();
        let level = self.level(directory);
        for (child, is_directory) in children {
            if is_directory {
                self.directory(&child);
            } else {
                if self.unlisted == 0 {
                    self.note(OrderSource::Path);
                }
                self.place(child, None, level);
            }
        }
    }

    /// Whether the document at `path` marks itself historical or superseded.
    fn is_historical(&self, path: &Path) -> bool {
        std::fs::read_to_string(path).is_ok_and(|markdown| markers(&markdown).historical)
    }

    /// The frontmatter weight of a document, or of a subdirectory's README or index, if this
    /// order uses weights.
    fn weight(&self, child: &Path, is_directory: bool) -> Option<f64> {
        if !matches!(self.order, BookOrder::Auto | BookOrder::Frontmatter) {
            return None;
        }
        let document = if is_directory {
            self.files
                .iter()
                .filter(|file| file.parent() == Some(child))
                .min_by_key(|file| index_rank(&file_name(file)))
                .filter(|file| index_rank(&file_name(file)) < INDEX_FILES.len())?
                .clone()
        } else {
            child.to_path_buf()
        };
        let markdown = std::fs::read_to_string(&document).ok()?;
        frontmatter::weight(&markdown)
    }

    /// The documents and the subdirectories holding documents directly inside `directory`;
    /// the flag is true for subdirectories.
    fn children(&self, directory: &Path) -> Vec<(PathBuf, bool)> {
        let mut seen = HashSet::new();
        self.files
            .iter()
            .filter_map(|file| {
                let mut components = file.strip_prefix(directory).ok()?.components();
                let first = components.next()?;
                let child = directory.join(first);
                seen.insert(child.clone())
                    .then_some((child, components.next().is_some()))
            })
            .collect()
    }

    /// Append the document at `path` unless it is placed already.
    fn place(&mut self, path: PathBuf, title: Option<String>, depth: usize) {
        // One spelling per document, so that every order of a book names it the same way.
        let path = normalise(&path);
        if !self.placed.insert(path.clone()) {
            event!(
                target: "mdcat::book",
                Level::DEBUG,
                "Skipping {}, placed already",
                path.display()
            );
            return;
        }
        let markdown = std::fs::read_to_string(&path).ok();
        let Markers {
            generated,
            historical,
        } = markdown.as_deref().map(markers).unwrap_or_default();
        let title = title.unwrap_or_else(|| title_from(&path, markdown.as_deref()));
        event!(
            target: "mdcat::book",
            Level::TRACE,
            depth,
            unlisted = self.unlisted > 0,
            generated,
            historical,
            "Placed {}",
            path.display()
        );
        self.chapters.push(Chapter {
            path,
            title,
            depth,
            unlisted: self.unlisted > 0,
            generated,
            historical,
        });
    }

    /// Record that part of the order came from `source`.
    fn note(&mut self, source: OrderSource) {
        if !self.sources.contains(&source) {
            self.sources.push(source);
        }
    }

    /// How many directories `directory` is below the root.
    fn level(&self, directory: &Path) -> usize {
        normalise(directory)
            .strip_prefix(normalise(&self.root))
            .map_or(0, |relative| relative.components().count())
    }

    /// `path` relative to the root, for display.
    fn relative(&self, path: &Path) -> PathBuf {
        let path = normalise(path);
        path.strip_prefix(normalise(&self.root))
            .map(Path::to_path_buf)
            .unwrap_or(path)
    }
}

/// Compare two paths component by component in natural order.
fn natural_path_cmp(left: &Path, right: &Path) -> Ordering {
    let mut right_components = right.components();
    for left_component in left.components() {
        let Some(right_component) = right_components.next() else {
            return Ordering::Greater;
        };
        let ordering = natural_cmp(
            &left_component.as_os_str().to_string_lossy(),
            &right_component.as_os_str().to_string_lossy(),
        );
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    if right_components.next().is_some() {
        Ordering::Less
    } else {
        Ordering::Equal
    }
}

/// The entries in natural order if the index lists them in plain string order, which carries no
/// signal (`cycle-1`, `cycle-10`, `cycle-2`); else as listed.
fn natural_unless_signal(mut entries: Vec<IndexEntry>) -> Vec<IndexEntry> {
    let path = |entry: &IndexEntry| match entry {
        IndexEntry::Document(path) | IndexEntry::Directory(path) => path.clone(),
    };
    let plain = entries
        .windows(2)
        .all(|pair| path(&pair[0]).to_string_lossy() <= path(&pair[1]).to_string_lossy());
    if plain
        && entries
            .windows(2)
            .any(|pair| natural_path_cmp(&path(&pair[0]), &path(&pair[1])) == Ordering::Greater)
    {
        event!(
            target: "mdcat::book",
            Level::DEBUG,
            "Index lists its entries in plain string order, using natural order"
        );
        entries.sort_by(|left, right| natural_path_cmp(&path(left), &path(right)));
    }
    entries
}

/// Where a file name sorts among the files introducing a directory, after every one if it is
/// none of them.
fn index_rank(name: &str) -> usize {
    INDEX_FILES
        .iter()
        .position(|index| index.eq_ignore_ascii_case(name))
        .unwrap_or(INDEX_FILES.len())
}

/// The file name of `path` as a string, empty for none.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Title the document at `path` with source `markdown` by its first heading, falling back to
/// its file stem.
fn title_from(path: &Path, markdown: Option<&str>) -> String {
    let heading = markdown.and_then(|markdown| {
        first_heading(
            pulldown_cmark_mdcat::strip_frontmatter(markdown),
            markdown_options(false),
        )
    });
    heading.unwrap_or_else(|| {
        event!(
            target: "mdcat::book",
            Level::TRACE,
            "No heading in {}, titling it by file name",
            path.display()
        );
        path.file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string())
    })
}

/// Whether a link target names a local Markdown file, not a URL, a fragment or a draft.
fn is_local_markdown(target: &str) -> bool {
    !target.is_empty()
        && url::Url::parse(target).is_err()
        && Path::new(target)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
}

/// Normalise a path so that `./a.md`, `a.md` and `b/../a.md` count as the same document.
fn normalise(path: impl AsRef<Path>) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.as_ref().components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if normal.file_name().is_some() => {
                normal.pop();
            }
            component => normal.push(component),
        }
    }
    normal
}

/// Show a relative path with forward slashes on every platform.
fn display_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("book")
            .join(name)
    }

    fn relative_paths(book: &Book, root: &Path) -> Vec<String> {
        book.chapters
            .iter()
            .map(|chapter| display_path(chapter.path.strip_prefix(root).unwrap()))
            .collect()
    }

    fn depths(book: &Book) -> Vec<usize> {
        book.chapters.iter().map(|chapter| chapter.depth).collect()
    }

    #[test]
    fn directory_with_summary_uses_summary_order() {
        let root = fixture("with-summary");
        let book = Book::resolve(&root, BookOrder::Auto).unwrap();
        assert_eq!(book.order_label(), "SUMMARY.md");
        assert_eq!(
            relative_paths(&book, &root),
            vec![
                "intro.md",
                "guide/setup.md",
                "guide/usage.md",
                "appendix.md"
            ]
        );
        assert_eq!(book.chapters[0].title, "Introduction");
        assert_eq!(
            book.filenames(),
            book.chapters
                .iter()
                .map(|chapter| chapter.path.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn summary_file_target_uses_summary_order() {
        let root = fixture("with-summary");
        let book = Book::resolve(&root.join(SUMMARY_FILE), BookOrder::Auto).unwrap();
        assert_eq!(
            book.sources,
            vec![OrderSource::Summary(SUMMARY_FILE.into())]
        );
        assert_eq!(book.chapters.len(), 4);
    }

    #[test]
    fn directory_without_summary_reads_readme_then_by_path() {
        let root = fixture("without-summary");
        let book = Book::resolve(&root, BookOrder::Auto).unwrap();
        assert_eq!(book.sources, vec![OrderSource::Path]);
        assert_eq!(book.order_label(), "README + by path");
        assert_eq!(
            relative_paths(&book, &root),
            vec!["README.md", "alpha.md", "nested/README.md", "zeta.md"]
        );
        assert_eq!(depths(&book), vec![0, 0, 1, 0]);
        // Titled by first heading, or by file stem without one.
        assert_eq!(book.chapters[0].title, "Plain book");
        assert_eq!(book.chapters[3].title, "zeta");
    }

    #[test]
    fn every_directory_puts_its_index_first_and_sorts_naturally() {
        let root = fixture("nested");
        let book = Book::resolve(&root, BookOrder::Auto).unwrap();
        assert_eq!(
            relative_paths(&book, &root),
            vec![
                "README.md",
                "Appendix.md",
                "ch2.md",
                "ch10.md",
                "part/index.md",
                "part/x.md",
                "summarised/two.md",
                "summarised/one.md",
            ]
        );
        assert_eq!(depths(&book), vec![0, 0, 0, 0, 1, 1, 1, 2]);
        assert_eq!(
            book.sources,
            vec![
                OrderSource::Path,
                OrderSource::Summary("summarised/SUMMARY.md".into())
            ]
        );
        assert_eq!(book.order_label(), "by path, summarised/SUMMARY.md");
    }

    fn unlisted(book: &Book) -> Vec<bool> {
        book.chapters
            .iter()
            .map(|chapter| chapter.unlisted)
            .collect()
    }

    #[test]
    fn index_table_orders_its_directory_and_appends_the_rest() {
        let root = fixture("index-table");
        let book = Book::resolve(&root, BookOrder::Auto).unwrap();
        assert_eq!(
            relative_paths(&book, &root),
            vec![
                "README.md",
                "goals.md",
                "cli.md",
                "architecture.md",
                "sub/README.md",
                "sub/a.md",
                "sub/b.md",
                "alpha.md",
                "other/o.md",
                "zeta.md",
            ]
        );
        assert_eq!(
            unlisted(&book),
            vec![false, false, false, false, false, false, false, true, true, true]
        );
        assert_eq!(depths(&book), vec![0, 0, 0, 0, 1, 1, 1, 0, 1, 0]);
        assert_eq!(book.unlisted(), 3);
        assert_eq!(book.order_label(), "README.md, by path +3 unlisted");
    }

    #[test]
    fn index_file_target_is_read_as_the_index_of_its_directory() {
        let root = fixture("weak-index");
        let book = Book::resolve(&root.join("README.md"), BookOrder::Auto).unwrap();
        assert_eq!(
            relative_paths(&book, &root),
            vec!["README.md", "a.md", "b.md", "c.md", "d.md", "e.md", "f.md"]
        );
        assert_eq!(book.unlisted(), 4);
        assert_eq!(book.sources, vec![OrderSource::Index("README.md".into())]);
    }

    #[test]
    fn a_readme_naming_too_little_is_not_an_index() {
        let root = fixture("weak-index");
        let book = Book::resolve(&root, BookOrder::Auto).unwrap();
        assert_eq!(book.sources, vec![OrderSource::Path]);
        assert_eq!(book.unlisted(), 0);
    }

    #[test]
    fn index_references_resolve_inside_the_directory_only() {
        let root = fixture("index-table");
        let resolver = Resolver::new(&root, BookOrder::Auto);
        let directory = normalise(&root);
        let resolve = |reference: &str| resolver.resolve_reference(&directory, &root, reference);
        assert_eq!(
            resolve("sub/README.md"),
            Some(IndexEntry::Directory(directory.join("sub")))
        );
        assert_eq!(
            resolve("./sub/a.md"),
            Some(IndexEntry::Document(directory.join("sub/a.md")))
        );
        for nothing in [
            "../outside.md",
            "missing.md",
            "https://example.com/a.md",
            "/goals.md",
            ".",
            "",
        ] {
            assert_eq!(resolve(nothing), None, "{nothing}");
        }
    }

    #[test]
    fn prose_and_banner_links_do_not_reorder_an_index_table() {
        let root = fixture("intro-links");
        let book = Book::resolve(&root, BookOrder::Auto).unwrap();
        assert_eq!(
            relative_paths(&book, &root),
            vec!["README.md", "01-one.md", "02-two.md", "03-last.md"]
        );
    }

    #[test]
    fn an_index_in_plain_string_order_reads_naturally() {
        let root = fixture("string-index");
        let book = Book::resolve(&root, BookOrder::Auto).unwrap();
        assert_eq!(
            relative_paths(&book, &root),
            vec!["README.md", "cycle-1.md", "cycle-2.md", "cycle-10.md"]
        );
    }

    #[test]
    fn a_listed_document_places_its_subdirectory_readme_first() {
        let root = fixture("subdirectory-first");
        let book = Book::resolve(&root, BookOrder::Auto).unwrap();
        assert_eq!(
            relative_paths(&book, &root),
            vec![
                "README.md",
                "alpha.md",
                "decisions/README.md",
                "decisions/2026-10-03-dated.md",
                "beta.md",
            ]
        );
    }

    #[test]
    fn readme_comes_before_an_index_that_covers_it() {
        let root = fixture("readme-and-index");
        let book = Book::resolve(&root, BookOrder::Auto).unwrap();
        assert_eq!(
            relative_paths(&book, &root),
            vec!["README.md", "index.md", "alpha.md", "beta.md"]
        );
    }

    #[test]
    fn frontmatter_weights_order_after_the_readme_and_before_the_rest() {
        let root = fixture("weighted");
        let book = Book::resolve(&root, BookOrder::Auto).unwrap();
        assert_eq!(
            relative_paths(&book, &root),
            vec![
                "README.md",
                "guide/README.md",
                "guide/x.md",
                "b.md",
                "a.md",
                "c.md",
                "d.md",
            ]
        );
        assert_eq!(book.order_label(), "frontmatter, by path");
    }

    #[test]
    fn path_order_ignores_summaries_indexes_and_weights() {
        let root = fixture("with-summary");
        let book = Book::resolve(&root, BookOrder::Path).unwrap();
        assert_eq!(
            relative_paths(&book, &root),
            vec![
                "appendix.md",
                "guide/setup.md",
                "guide/usage.md",
                "intro.md",
                "SUMMARY.md",
                "unlisted.md"
            ]
        );
        let root = fixture("weighted");
        let book = Book::resolve(&root, BookOrder::Path).unwrap();
        assert_eq!(book.sources, vec![OrderSource::Path]);
        let root = fixture("index-table");
        let book = Book::resolve(&root, BookOrder::Path).unwrap();
        assert_eq!(book.unlisted(), 0);
    }

    #[test]
    fn summary_order_needs_a_summary() {
        let error = Book::resolve(&fixture("without-summary"), BookOrder::Summary).unwrap_err();
        assert!(error.to_string().contains("No SUMMARY.md"), "{error}");
        let book = Book::resolve(&fixture("nested"), BookOrder::Summary).unwrap();
        assert_eq!(book.order_label(), "by path, summarised/SUMMARY.md");
    }

    #[test]
    fn index_order_takes_any_index_and_frontmatter_order_only_weights() {
        let root = fixture("weak-index");
        let book = Book::resolve(&root, BookOrder::Index).unwrap();
        assert_eq!(book.sources, vec![OrderSource::Index("README.md".into())]);
        assert_eq!(book.unlisted(), 4);
        let book = Book::resolve(&fixture("with-summary"), BookOrder::Frontmatter).unwrap();
        assert_eq!(book.sources, vec![OrderSource::Path]);
        let book = Book::resolve(&fixture("weighted"), BookOrder::Frontmatter).unwrap();
        assert_eq!(book.order_label(), "frontmatter, by path");
    }

    #[test]
    fn alternatives_are_the_orders_that_apply_and_differ() {
        let book = Book::resolve(&fixture("index-table"), BookOrder::Auto).unwrap();
        let orders: Vec<_> = book.alternatives().iter().map(|book| book.order).collect();
        assert_eq!(orders, vec![BookOrder::Auto, BookOrder::Path]);
        let book = Book::resolve(&fixture("index-table"), BookOrder::Path).unwrap();
        let orders: Vec<_> = book.alternatives().iter().map(|book| book.order).collect();
        assert_eq!(orders, vec![BookOrder::Path, BookOrder::Auto]);
        let book = Book::resolve(&fixture("with-summary"), BookOrder::Auto).unwrap();
        let orders: Vec<_> = book.alternatives().iter().map(|book| book.order).collect();
        assert_eq!(orders, vec![BookOrder::Auto, BookOrder::Path]);
    }

    #[test]
    fn missing_target_is_an_error() {
        let error = Book::resolve(&fixture("does-not-exist"), BookOrder::Auto).unwrap_err();
        assert!(error.to_string().contains("neither a directory"));
    }

    #[test]
    fn readme_comes_before_index() {
        assert_eq!(index_rank("readme.MD"), 0);
        assert_eq!(index_rank("Index.md"), 1);
        assert_eq!(index_rank("intro.md"), 2);
    }

    #[test]
    fn normalise_folds_current_and_parent_directories() {
        assert_eq!(normalise("./a/../b/./c.md"), PathBuf::from("b/c.md"));
        assert_eq!(normalise("../c.md"), PathBuf::from("../c.md"));
    }

    #[test]
    fn historical_documents_come_after_live_ones_in_their_directory() {
        let root = std::env::temp_dir().join(format!("mdcat-historical-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a-old.md"), "# Old\n\nStatus: historical\n").unwrap();
        std::fs::write(root.join("b-live.md"), "# Live\n").unwrap();
        std::fs::write(root.join("c-gone.md"), "# Gone\n\nStatus: superseded\n").unwrap();
        std::fs::write(root.join("d-gen.md"), "<!-- GENERATED: x -->\n# Gen\n").unwrap();
        let book = Book::resolve(&root, BookOrder::Path).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let names: Vec<_> = book
            .chapters
            .iter()
            .map(|chapter| {
                (
                    file_name(&chapter.path),
                    chapter.historical,
                    chapter.generated,
                )
            })
            .collect();
        assert_eq!(
            names,
            vec![
                ("b-live.md".into(), false, false),
                ("d-gen.md".into(), false, true),
                ("a-old.md".into(), true, false),
                ("c-gone.md".into(), true, false),
            ]
        );
    }
}

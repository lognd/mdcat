// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Where a link inside a document of a book leads: another document of the book, or elsewhere.

use std::path::Path;

use tracing::{event, Level};

use super::{normalise, Book, INDEX_FILES};

/// Where a link leads, as far as the book is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// A document of the book: its index in reading order and the `#anchor` if the link had one.
    Document {
        index: usize,
        anchor: Option<String>,
    },
    /// An address with a scheme, like `https://` or `mailto:`, which the book cannot follow.
    External(String),
    /// A fragment naming a place in the document the link is in.
    SameDocument(String),
    /// A relative path that is no document of the book.
    Unresolved(String),
}

impl Book {
    /// Where the link `target`, written in the document at `from`, leads.
    ///
    /// A relative path is joined to the directory of `from` and normalised, so `./a.md`,
    /// `sub/../a.md` and `a.md#part` name the same document. A path naming a directory leads to
    /// that directory's README or index document, and one without extension to `path.md`.
    pub fn resolve_link(&self, from: &Path, target: &str) -> LinkTarget {
        let target = target.trim();
        if url::Url::parse(target).is_ok() {
            return LinkTarget::External(target.to_string());
        }
        let (path, anchor) = match target.split_once('#') {
            Some((path, anchor)) => (path, Some(anchor.to_string()).filter(|a| !a.is_empty())),
            None => (target, None),
        };
        if path.is_empty() {
            return match anchor {
                Some(anchor) => LinkTarget::SameDocument(anchor),
                None => LinkTarget::Unresolved(target.to_string()),
            };
        }
        let path = path.split_once('?').map_or(path, |(path, _)| path);
        let joined = normalise(from.parent().unwrap_or(Path::new("")).join(path));
        let index = self
            .position_of(&joined)
            .or_else(|| self.position_of(&joined.with_extension("md")))
            .or_else(|| {
                INDEX_FILES
                    .iter()
                    .find_map(|name| self.position_of(&joined.join(name)))
            });
        event!(
            target: "mdcat::book",
            Level::DEBUG,
            ?index,
            "Resolved link {target} from {} to {}",
            from.display(),
            joined.display()
        );
        match index {
            Some(index) => LinkTarget::Document { index, anchor },
            None => LinkTarget::Unresolved(target.to_string()),
        }
    }

    /// The index in reading order of the document at the normalised `path`, if the book has it.
    fn position_of(&self, path: &Path) -> Option<usize> {
        self.chapters
            .iter()
            .position(|chapter| normalise(&chapter.path) == path)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use mdcat::args::BookOrder;

    use super::*;

    fn book() -> (Book, PathBuf) {
        let root = PathBuf::from("tests/book/cross-links");
        let book = Book::resolve(&root, BookOrder::Auto).unwrap();
        (book, root)
    }

    #[test]
    fn relative_paths_anchors_and_detours_name_the_same_document() {
        let (book, root) = book();
        let from = root.join("01-one.md");
        let plain = book.resolve_link(&from, "02-two.md");
        assert!(matches!(
            plain,
            LinkTarget::Document {
                index: 1,
                anchor: None
            }
        ));
        for target in [
            "./02-two.md",
            "sub/../02-two.md",
            "02-two",
            "sub/../02-two.md?x=1",
        ] {
            let LinkTarget::Document { index, .. } = book.resolve_link(&from, target) else {
                panic!("{target} should resolve");
            };
            assert_eq!(index, 1, "{target}");
        }
        assert_eq!(
            book.resolve_link(&from, "02-two.md#part"),
            LinkTarget::Document {
                index: 1,
                anchor: Some("part".to_string())
            }
        );
    }

    #[test]
    fn links_resolve_from_the_directory_of_the_document_they_are_in() {
        let (book, root) = book();
        let from = root.join("sub").join("deep.md");
        let LinkTarget::Document { index, .. } = book.resolve_link(&from, "../01-one.md") else {
            panic!("parent link should resolve");
        };
        assert_eq!(index, 0);
        let LinkTarget::Document { index, .. } = book.resolve_link(&root.join("01-one.md"), "sub")
        else {
            panic!("a directory leads to its README");
        };
        assert_eq!(
            book.chapters[index].path,
            root.join("sub").join("README.md")
        );
    }

    #[test]
    fn external_same_document_and_missing_links_do_not_resolve() {
        let (book, root) = book();
        let from = root.join("01-one.md");
        assert_eq!(
            book.resolve_link(&from, "https://example.com/a.md"),
            LinkTarget::External("https://example.com/a.md".to_string())
        );
        assert_eq!(
            book.resolve_link(&from, "mailto:me@example.com"),
            LinkTarget::External("mailto:me@example.com".to_string())
        );
        assert_eq!(
            book.resolve_link(&from, "#top"),
            LinkTarget::SameDocument("top".to_string())
        );
        assert_eq!(
            book.resolve_link(&from, "../../../README.md"),
            LinkTarget::Unresolved("../../../README.md".to_string())
        );
    }
}

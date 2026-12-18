+++
id = "01M40TVFCZEYX285E4WWM6PAX1"
title = "Honour --emoji, --smart-punctuation, --toc and --no-colour in the book pager"
type = "story"
category = "done"
outcome = "done"
priority = "low"
points = 3
parent = "01M40SN4N73X0X52REQ2V7JZCX"
reporter = "lognd"
created = "2026-10-03T12:12:05Z"
updated = "2026-12-18T18:40:46Z"
persona = "a reader of long documentation sets"
capability = "get the same rendering options in the book pager as in plain mdcat"
outcome_text = "my config defaults apply whether I page a book or pipe it"
idempotency_key = "mdcat-book-pager-render-options"
scope = ["pulldown-cmark-mdcat/src/ratatui.rs", "src/book/pager.rs", "src/main.rs", "FORK.md", "mdcat.1.adoc", "tests/book.rs", "tests/book/**", "changelog.d/**"]

[[acceptance]]
text = "Given the book pager is opened with --smart-punctuation, when a document holds straight quotes or dashes, then they render as typographic punctuation, as in a single-file render"
bound = true

[[acceptance]]
text = "Given the book pager is opened with --emoji, when a document holds :shortcode: text outside code, then it renders as the Unicode emoji and code is untouched"
bound = true

[[acceptance]]
text = "Given the book pager is opened with --toc, when a document has headings, then a table of contents of them precedes the document"
bound = true

[[acceptance]]
text = "Given the book pager is opened with --no-colour, when a document is rendered, then the document text carries no colour or text styling"
bound = true
+++

The pager renders through pulldown_cmark_mdcat::ratatui::Renderer, which parses with markdown_options(false) and takes neither event transforms (emoji, TOC) nor a dumb-terminal style. Piped book output already honours all of these since it goes through process_file. Found while building the pager (~EPP5C3X).

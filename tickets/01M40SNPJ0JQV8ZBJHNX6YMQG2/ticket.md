+++
id = "01M40SNPJ0JQV8ZBJHNX6YMQG2"
title = "Search within the book pager"
type = "story"
category = "done"
outcome = "done"
priority = "low"
points = 3
parent = "01M40SN4N73X0X52REQ2V7JZCX"
reporter = "lognd"
created = "2026-10-03T11:51:28Z"
updated = "2026-12-18T19:04:24Z"
persona = "a reader of long documentation sets"
capability = "search the current document and the whole book for text"
outcome_text = "I can find a passage in a long doc set"
idempotency_key = "mdcat-book-search"
scope = ["src/book/**", "pulldown-cmark-mdcat/src/ratatui.rs", "mdcat.1.adoc", "FORK.md", "README.md", "changelog.d/**", "tests/book/**"]

[[acceptance]]
text = "Given an open document, When the reader presses / and types text, Then matches highlight as they type and the status line shows the match count"
bound = true

[[acceptance]]
text = "Given an active search, When the reader presses Enter, Then the search is kept and the match keys jump to the next and previous match"
bound = true

[[acceptance]]
text = "Given an active search being typed, When the reader presses Esc, Then the search is cancelled and the highlights go away"
bound = true

[[acceptance]]
text = "Given a document with no match, When the reader searches, Then the status line says no matches and nothing crashes"
bound = true
+++

Deferred by the owner: not part of the first pass of book mode.

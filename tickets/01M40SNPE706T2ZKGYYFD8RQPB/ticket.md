+++
id = "01M40SNPE706T2ZKGYYFD8RQPB"
title = "Follow relative links between documents inside the book"
type = "story"
category = "done"
outcome = "done"
priority = "low"
points = 3
parent = "01M40SN4N73X0X52REQ2V7JZCX"
reporter = "lognd"
created = "2026-10-03T11:51:27Z"
updated = "2026-12-18T18:53:17Z"
persona = "a reader of long documentation sets"
capability = "follow a relative link from one book document to another without leaving the pager"
outcome_text = "cross references in design docs keep me in the book"
idempotency_key = "mdcat-book-links"
scope = ["src/book/**", "mdcat.1.adoc", "FORK.md", "README.md", "changelog.d/**", "tests/book/**"]

[[acceptance]]
text = "Given a document linking to another document of the book by a relative path, When the reader opens the link list with f and presses Enter on it, Then the pager shows that document"
bound = true

[[acceptance]]
text = "Given a link with an #anchor or an unnormalised path like ./sub/../b.md, When it is followed, Then it resolves to the same document as the plain path"
bound = true

[[acceptance]]
text = "Given a followed link, When the reader presses Backspace or b, Then the pager returns to the previous document at its remembered scroll position"
bound = true

[[acceptance]]
text = "Given an external or unresolvable link, When it is followed, Then the status line says so and the pager neither crashes nor changes document"
bound = true
+++

Deferred by the owner: not part of the first pass of book mode.

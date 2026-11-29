+++
id = "01M8MHQKWBN5XN4GVVQ9ATPGBX"
title = "Fill the terminal width in the book pager"
type = "story"
category = "done"
outcome = "done"
priority = "high"
points = 1
parent = "01M40SN4N73X0X52REQ2V7JZCX"
reporter = "lognd"
created = "2026-11-29T21:00:18Z"
updated = "2026-11-29T21:03:37Z"
persona = "reader"
capability = "documents using the whole pager width"
outcome_text = "text does not stop halfway across the screen"
scope = ["src/book/**", "tests/**", "mdcat.1.adoc", "FORK.md", "changelog.d/**", "src/main.rs", "src/args.rs"]

[[acceptance]]
text = "Given neither --columns nor --full-width, When the book pager draws on a wide terminal, Then the document is rendered at the full panel width"
bound = true

[[acceptance]]
text = "Given --columns N or defaults.columns, When the book pager draws, Then the document is rendered at most N columns wide"
bound = true
+++

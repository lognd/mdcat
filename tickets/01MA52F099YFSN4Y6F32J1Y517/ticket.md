+++
id = "01MA52F099YFSN4Y6F32J1Y517"
title = "Read only recently changed documents: --since, N key, change times in contents"
type = "story"
category = "done"
outcome = "done"
priority = "high"
points = 5
parent = "01M40SN4N73X0X52REQ2V7JZCX"
reporter = "lognd"
created = "2026-12-18T17:16:14Z"
updated = "2026-12-18T17:51:34Z"
scope = ["src/**", "tests/**", "mdcat.1.adoc", "FORK.md", "changelog.d/**"]

[[acceptance]]
text = "Given a book in a git repository, When mdcat --book DIR --since 1w is run, Then only documents changed in the last week are in the book, in reading order, and nothing is written to disk"
bound = true

[[acceptance]]
text = "Given --since takes a duration (3d, 2w), a date, or a git revision, When it is a git revision, Then documents changed after that revision are kept; outside git, file modified time is used"
bound = true

[[acceptance]]
text = "Given the pager, When N is pressed, Then the view cycles through all documents and recent windows, and the status line names the window and its count"
bound = true

[[acceptance]]
text = "Given the table of contents, When it is open, Then every document shows how long ago it changed, and recently changed ones are marked even when not filtered"
bound = true

[[acceptance]]
text = "Given uncommitted edits in a git repository, When the recent view is built, Then those documents count as changed now"
bound = true
+++

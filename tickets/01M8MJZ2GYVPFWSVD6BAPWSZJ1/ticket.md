+++
id = "01M8MJZ2GYVPFWSVD6BAPWSZJ1"
title = "Book pager drops the first key press after the image protocol probe"
type = "bug"
category = "in-progress"
priority = "medium"
points = 3
reporter = "lognd"
created = "2026-11-29T21:21:51Z"
updated = "2026-12-18T18:05:29Z"
scope = ["src/book/**"]

[[acceptance]]
text = "Given a terminal that answers the image query late or not at all, when the pager has started and a key is pressed once, then the pager acts on it"
bound = false
+++

In a detached tmux 3.x session the first key sent to the book pager is ignored (seen with n and with Ctrl-b, also after waiting 8 s); the second one works. Likely cause, unverified: the stdin reader of ratatui-image's terminal query (detect_image_picker in src/book/pager.rs) outlives its timeout and consumes the next input. Not checked in other terminals.

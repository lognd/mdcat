+++
id = "01M8MHQM7NHC9M83GKMCWJMWK9"
title = "Split the book pager into panes with Ctrl-b keys"
type = "story"
category = "done"
outcome = "done"
priority = "high"
points = 8
parent = "01M40SN4N73X0X52REQ2V7JZCX"
reporter = "lognd"
created = "2026-11-29T21:00:18Z"
updated = "2026-11-29T21:21:30Z"
persona = "reader"
capability = "several documents side by side"
outcome_text = "I can compare them without leaving the pager"
scope = ["src/book/**", "tests/**", "mdcat.1.adoc", "FORK.md", "changelog.d/**"]

[[acceptance]]
text = "Given the pager, When Ctrl-b then % or a double quote is pressed, Then the focused pane splits side by side or top and bottom, and each pane keeps its own document and scroll positions"
bound = true

[[acceptance]]
text = "Given several panes, When Ctrl-b then an arrow or o is pressed, or a pane is clicked, Then focus moves and the focused pane is marked by a highlighted border and title"
bound = true

[[acceptance]]
text = "Given several panes, When Ctrl-b then x or z is pressed, Then the focused pane closes or toggles zoom, and the last pane cannot be closed"
bound = true

[[acceptance]]
text = "Given several panes, When the wheel scrolls over a pane, Then that pane scrolls, and keys apply to the focused pane"
bound = true
+++

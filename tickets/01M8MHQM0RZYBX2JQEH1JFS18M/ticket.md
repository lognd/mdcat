+++
id = "01M8MHQM0RZYBX2JQEH1JFS18M"
title = "Pan clipped lines sideways and change document with n and p"
type = "story"
category = "done"
outcome = "done"
priority = "high"
points = 3
parent = "01M40SN4N73X0X52REQ2V7JZCX"
reporter = "lognd"
created = "2026-11-29T21:00:18Z"
updated = "2026-11-29T21:08:26Z"
persona = "reader"
capability = "sideways scrolling over clipped code and tables"
outcome_text = "I can read all of it without changing document by accident"
scope = ["src/book/**", "tests/**", "mdcat.1.adoc", "FORK.md", "changelog.d/**", "pulldown-cmark-mdcat/src/ratatui.rs"]

[[acceptance]]
text = "Given a document with lines wider than the view, When Right/l or Left/h is pressed, Then the view pans sideways, clamped to the longest line, and never changes document"
bound = true

[[acceptance]]
text = "Given an open book, When n or ] and p or [ are pressed, Then the next or previous document is shown, staying put at either end"
bound = true

[[acceptance]]
text = "Given a panned document, When the reader moves away and back, Then the sideways position is restored and the status line shows the panned column"
bound = true
+++

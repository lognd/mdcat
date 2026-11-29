+++
id = "01M8MHQM49YTHDVV49TWV83ZXX"
title = "Capture the mouse so swipes scroll and never change document"
type = "story"
category = "done"
outcome = "done"
priority = "high"
points = 3
parent = "01M40SN4N73X0X52REQ2V7JZCX"
reporter = "lognd"
created = "2026-11-29T21:00:18Z"
updated = "2026-11-29T21:13:32Z"
persona = "reader"
capability = "touchpad and wheel scrolling in the pager"
outcome_text = "an imperfect swipe only scrolls"
scope = ["src/book/**", "tests/**", "mdcat.1.adoc", "FORK.md", "changelog.d/**"]

[[acceptance]]
text = "Given mouse capture, When the wheel or touchpad scrolls vertically or horizontally, Then the view scrolls or pans and the document does not change"
bound = true

[[acceptance]]
text = "Given the pager, When m is pressed, Then mouse capture toggles off or on and the status line says when it is off"
bound = true

[[acceptance]]
text = "Given the pager exits or panics, When the terminal is restored, Then mouse capture is disabled"
bound = true
+++

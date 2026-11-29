+++
id = "01M8MP0WCHTXWW231YADD56X19"
title = "Update url to 2.5.9 for RUSTSEC-2026-0592"
type = "security"
category = "in-progress"
priority = "medium"
points = 1
reporter = "lognd"
created = "2026-11-29T22:15:16Z"
updated = "2026-11-29T22:15:16Z"
scope = ["Cargo.lock", "changelog.d/**"]

[[acceptance]]
text = "Given the workspace with url 2.5.9, when the tests and cargo deny check advisories run, then both pass"
bound = false
+++

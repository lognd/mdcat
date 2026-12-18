+++
id = "01MA52EYM7QDKT9KHVK47DY6K4"
title = "Fix book reading order on real doc sets (stray links, string-sorted indexes, README first)"
type = "story"
category = "done"
outcome = "done"
priority = "high"
points = 3
parent = "01M40SN4N73X0X52REQ2V7JZCX"
reporter = "lognd"
created = "2026-12-18T17:16:12Z"
updated = "2026-12-18T17:27:24Z"
scope = ["src/book/**", "tests/**", "FORK.md", "changelog.d/**"]

[[acceptance]]
text = "Given a track README whose intro prose links a later chapter, When the book order is resolved, Then only table and list links order the chapters (lithos docs/spec/regolith reads 01 to 13)"
bound = true

[[acceptance]]
text = "Given an index that lists a document inside a subdirectory not yet placed, When the order is resolved, Then that subdirectory's README comes first (frob docs/decisions starts with its README)"
bound = true

[[acceptance]]
text = "Given an index whose entries are merely in plain string order, When the order is resolved, Then natural order is used (lithos design-log cycle-2 before cycle-10)"
bound = true

[[acceptance]]
text = "Given both README.md and index.md that cover the directory, When the order is resolved, Then README.md comes first"
bound = true
+++

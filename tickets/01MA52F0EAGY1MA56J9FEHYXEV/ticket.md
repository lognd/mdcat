+++
id = "01MA52F0EAGY1MA56J9FEHYXEV"
title = "Contents polish: fold generated pages, group rows, shorter titles, demote historical docs"
type = "story"
category = "done"
outcome = "done"
priority = "medium"
points = 5
parent = "01M40SN4N73X0X52REQ2V7JZCX"
reporter = "lognd"
created = "2026-12-18T17:16:14Z"
updated = "2026-12-18T18:04:46Z"
scope = ["src/book/**", "tests/**", "FORK.md", "changelog.d/**"]

[[acceptance]]
text = "Given pages whose first line is a GENERATED marker, When the contents is shown, Then they are grouped, dimmed and folded by default but still reachable in order"
bound = true

[[acceptance]]
text = "Given a directory with no README, When the contents is shown, Then a dim group row names the directory"
bound = true

[[acceptance]]
text = "Given a very long or parenthetical title, When the contents is shown, Then it is shortened and duplicate titles gain their directory name"
bound = true

[[acceptance]]
text = "Given a Status header or Status column of historical or superseded, When documents are ordered inside a directory, Then those come after live ones and are dimmed"
bound = true
+++

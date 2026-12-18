+++
id = "01M40T35HH9QCH2V0YJ8198QGZ"
title = "Report resource handler creation failure instead of unwrapping"
type = "chore"
category = "done"
outcome = "done"
priority = "low"
points = 1
reporter = "lognd"
created = "2026-10-03T11:58:49Z"
updated = "2026-12-18T18:26:23Z"
idempotency_key = "mdcat-upstream-todo-resource-handler"
scope = ["src/main.rs"]

[[acceptance]]
text = "Given the HTTP client cannot be built, when mdcat starts rendering, then it prints 'Error: Failed to build HTTP client: <cause>' on stderr and exits with status 1 without panicking"
bound = true

[[acceptance]]
text = "Given the HTTP client builds, when mdcat renders a file, then behaviour is unchanged"
bound = true
+++

Upstream's main.rs unwraps create_resource_handler with a bare TODO ("Handle this error properly"); a curl client build failure panics instead of exiting with an error message. Owned here so the TODO is tracked.

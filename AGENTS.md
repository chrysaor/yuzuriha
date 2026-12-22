# Working on Yuzuriha

Use OpenAI Codex as the sole AI coding assistant. Follow [CONTRIBUTING.md](CONTRIBUTING.md).
When model selection is available, choose the highest reasoning effort for
scheduler invariants, cancellation races and public API design. Use medium
effort for routine changes and a lighter setting for mechanical edits.

- Follow the [issue workflow](CONTRIBUTING.md#issue-workflow) one issue at
  a time. Assign chrysaor and set the issue's native Status to In progress
  before editing. Read back Issue.status and assignees. Keep any linked
  project in sync. Set Done only after acceptance and default-branch CI.
- Reproduce regressions first. Prefer paused time and explicit signals to sleeps.
- Preserve synchronous admission and release on drop, including unpolled work.
  Keep user operations, wakeups and awaits outside the scheduler lock.
- Keep HTTP clients and servers in the separate bench package. Justify any
  new runtime dependency and check compatibility with the minimum Rust version.
- Run `make verify`. Report any gaps. Document the fixture, workload and
  environment with performance results.

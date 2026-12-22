# Contributing to Yuzuriha

Describe the use case and the smallest example that demonstrates it.
For a bug, add a regression test. For changes to scheduling, explain what
happens on overload, cancellation, timeout and completion.

## Issue workflow

Use the native **Status** on each [GitHub issue](https://github.com/chrysaor/yuzuriha/issues).
Keep one issue **In progress** at a time.

1. Leave unstarted work in **Backlog**. Check dependencies and acceptance
   criteria before selecting an issue.
2. Assign the active issue to `chrysaor` and set **In progress** before
   editing. Verify the issue's status and assignee directly. Keep it active
   through implementation and CI. If work must pause, record the blocker
   and return the issue to **Backlog** before switching.
3. Run `make verify` and the relevant checks. Use `Refs #N` in commits
   to keep the issue open through CI.
4. Once the default branch contains the change, check CI for that commit
   and review the acceptance criteria. Set **Done** and confirm that the
   issue is closed as completed. Leave incomplete work open.

For API updates, resolve the repository's `planningStatuses`, use
`setIssueStatus` and read back `Issue.status`, `state` and `assignees`.
Mirror active and completed states on any linked Yuzuriha project.
A label or board update alone does not update the issue reliably.
Report any mismatch or missing permission.

## AI assistance

OpenAI Codex is the only AI coding assistant accepted for contributions.
Human-only work is welcome. Disclose Codex assistance and its scope in the
pull request, review every change yourself and include verification results.
You are responsible for the contribution and must have the right to submit it.
This policy governs contributions here. Downstream users choose their own tools.

## Checks

Install Rust with rustup and Node.js 24 for the trusted TypeScript fixture. Run `make verify` at the repository root.
The toolchain file pins development tools. Run `cargo +1.85.0 test --locked`
with Rust 1.85.0 installed to check the minimum supported version.
Keep public examples executable and English documentation in sync with the API.
Use only local or explicitly authorized endpoints for load tests.

Unless explicitly stated otherwise, contributions are dual licensed under
MIT or Apache-2.0 at the recipient's option.

## Packaged consumer

With Rust 1.85.0 installed, run `make consumer` from a clean checkout.
This extracts the Cargo archive to a fresh directory under `target`, checks
the packaged examples, replay and doctests, and builds an external consumer.
Its two lockfiles select the minimum Tokio 1.47.0 and a current 1.55.0
resolution. The consumer enables no Tokio features itself. Only Tokio
`sync` and `time` and its pin-project-lite dependency belong in the normal
graph. Review any new features or packages before updating that check.
Refresh both consumer lockfiles when changing the Yuzuriha version.

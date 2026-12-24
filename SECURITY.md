# Security policy

## Reporting

Keep suspected vulnerabilities out of public issues, discussions and pull
requests. [Report a vulnerability privately](https://github.com/chrysaor/yuzuriha/security/advisories/new)
through GitHub. If the form is unavailable, ask the maintainer for a
private contact without disclosing details.
Do not include credentials, personal data or production traffic in a report.

For private reports, include the affected revision, Rust and Tokio versions,
configuration, expected boundary, impact and a minimal local reproducer using
synthetic inputs. Report a cap bypass, disclosure across tenants or persistent
loss of availability even if it requires unusual timing.

## Support and response

The maintainer (`@chrysaor`) triages reports against main and the latest
patch of the most recently published minor series. Update to the latest patch for security fixes.
For each report, the maintainer assesses severity, identifies
affected versions, coordinates a private fix and regression test, and agrees
on disclosure timing with the reporter. Publish a security advisory and
migration guidance with the fix for a released version. Coordinate with
RustSec when applicable.

## Scope

The library controls concurrent calls inside a process. Hosts authenticate
tenants and enforce byte budgets. The current crate embeds no JavaScript
engine. The separate [engine experiment](engine/README.md) accepts reviewed
local fixtures only and has a dedicated `make engine-security` check with
a time-limited maintenance advisory exception. See [security boundaries](docs/security.md) for the full model.

## Release checks

- Run `make security` with cargo-deny 0.20.2 against the exact candidate.
  Review the core, benchmark and TypeScript results independently. An unavailable
  database, failed download or interrupted scanner leaves the check incomplete.
- Record the candidate SHA, tool versions, advisory database revision,
  scan output, archive file list and checksum in the release evidence.
  Review new sources, licenses and graph changes. Block unresolved high
  and critical findings. Any exception needs a named owner, precise scope,
  written rationale, compensating controls and an expiry date.
- CI runs with read-only repository access. Pin external actions to immutable
  commits. Never expose publishing credentials to pull requests. Inspect
  the final archive for unintended files and secrets. Require maintainer
  authorization for publication and verify the registry artifact afterward.

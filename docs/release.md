# Release checklist

A successful dry run does not authorize a release. Record the evidence on
the issue for each release. See [0.1.0](https://github.com/chrysaor/yuzuriha/issues/13)
and [0.2.0](https://github.com/chrysaor/yuzuriha/issues/32).
Repeat candidate checks when the revision changes.

## Candidate

- [ ] Confirm the crate name is available or the publisher has registry
  permission. Check the intended repository, package version and tag.
- [ ] Confirm the private intake channel works and review [SECURITY.md](../SECURITY.md).
  Resolve critical and high findings. Document residual limitations and
  any approved exceptions. Check deadlines, cancellation and overload tests.
- [ ] Verify the exact SHA has green CI on Linux, macOS and Windows.
  Match the Rust 1.85.0 and Tokio 1.47.0 checks to the candidate.
- [ ] Finalize the changelog, compatibility notes and README installation
  instructions. Keep the [benchmark scope](../bench/README.md) visible.
  Check links from the archive. Verify external artwork is available.
- [ ] From a clean checkout, run the following in order. Record the commit,
  compiler, scanner and advisory database revisions, results and checksum.
  Inspect both licenses, examples, test data and all archive files.
  Exclude local credentials, artwork binaries and the benchmark package.

```sh
git status --short
git rev-parse HEAD
rustc -Vv
cargo deny --version
make verify
make security
cargo package --list --locked
cargo package --locked
make consumer
cargo publish --dry-run --locked
shasum -a 256 target/package/yuzuriha-0.2.0.crate
```

## Maintainer approval and publication

- [ ] Obtain explicit approval for the exact revision and version. Use
  least-privileged credentials in a trusted environment. Publish once.
  On a lost response, verify registry state and checksum before retrying.
- [ ] Confirm the registry checksum matches the approved archive, create the
  corresponding tag from the approved SHA and link release notes.
- [ ] Use a fresh project with the registry dependency pinned to the released
  version. Run the README examples and inspect hosted rustdoc and image links.
- [ ] If a serious defect is found, assess exposure, contact affected users
  through the coordinated disclosure process when appropriate, and decide
  whether to yank. Publish a corrected patch version. Existing lockfiles
  may still reference a yanked release.

See the [1.0 readiness review](compatibility.md) before proposing a stable release.

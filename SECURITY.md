# Security Policy

## Supported versions

Main branch only while the crate is unpublished (v0.1.0 skeleton);
releases get pinned support at M4 (crates.io publish gates).

## Reporting

Estate-internal: open a private advisory via GitHub Security Advisories
on this repo, or ping the estate owner. Do not open public issues for
unpatched vulnerabilities.

## Threat model

executor-kit parses no untrusted input itself. The security-relevant
surfaces it owns:

- **Kernel interaction** is delegated to `uring-kit` (FFI substrate with
  its own SECURITY.md threat model: SQE construction, registered buffer
  lifetimes, sockaddr boxing). executor-kit adds no unsafe.
- **Buffer lifetime invariant**: releasing a registered-buffer slot
  before the op's CQE is a use-after-free at kernel scope. The invariant
  is enforced by review + the echo regression test; M1 adds cancellation
  machinery, which re-audits every release site.
- **fd lifecycle**: exactly one retire path per connection (close() XOR
  Drop) — the double-close regression is caught by R-M0-4 (EBADF on the
  second CQE fails the echo test).

Full estate policy: `WyattAu/engineering-standards` SECURITY.md.

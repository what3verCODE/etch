# Etch

Read any applicable crate instructions. Open the guides relevant to the change.

| Change | Guide |
|---|---|
| Rust implementation or lint exceptions | [Rust](docs/development/rust.md) |
| State ownership, dependencies, IPC | [Architecture](docs/development/crate-boundaries.md) |
| Rendering and foreground work | [GPUI](docs/development/gpui.md) |
| Fallible operations and cancellation | [Errors](docs/development/error-handling.md) |
| Test placement, tool setup and checks | [Testing](docs/development/testing.md) |
| Review or cleanup | [Review](docs/development/code-review.md) and [anti-patterns](docs/development/anti-patterns.md) |

Use the [product scenarios](docs/parity.md) and [glossary](GLOSSARY.md).

Keep unit tests at the end of the implementation file. Run affected tests, then `task check`.
When writing or reviewing tests, apply the [platform criteria](docs/development/testing.md#платформенные-тесты).
Require a concrete OS failure mode and an observable Etch assertion before adding a
platform-only test. There is no per-OS test quota.

Clippy is strict by default across all crates. Declare dependency versions and local
crate paths in the workspace manifest. In member manifests inherit them with
`workspace = true`. Run [mutation testing](docs/development/testing.md#мутации) separately
for a selected package or module. Fix confirmed gaps in coverage.
Report failures, including existing findings. Never silence checks to green a build.

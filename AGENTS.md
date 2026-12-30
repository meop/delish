# AGENTS.md

## After every code change

```sh
cargo build --release
cargo test
cargo fmt --all
dprint fmt
cargo clippy --all-targets -- -D warnings
```

A change to the GUI (`gui/`), or to anything it uses, also runs:

```sh
cargo test -p delish-gui
cargo clippy -p delish-gui --all-targets -- -D warnings
```

The repo is a workspace: the root package is delish (`delish`, `delishd` and the library), and `gui/` is delish-gui, the
GUI, a client like the CLI with a window of its own. A command at the root without `-p` or `--workspace` builds delish
alone, so CI lints, tests and builds the GUI by `-p delish-gui`, for the gnu target on Linux. Both take the one version
in `[workspace.package]`.

Each OS is checked on its own CI runner, where its clippy and its tests run. Locally, clippy and the tests cover this
machine's target only: `ring` compiles C, which a Windows target cannot do from Linux without Microsoft's SDK, so the
Windows code is checked only by CI.

## Cross-compile

The musl targets link with `musl-gcc` (`.cargo/config.toml`); the Windows targets link the C runtime statically. `ring`
compiles C, so a target needs a C compiler for it: the others are built on their own runners, as CI does.

```sh
cargo build --release --target aarch64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
cargo build --release --target aarch64-apple-darwin
cargo build --release --target aarch64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
```

Add a target with `rustup target add <target>` before building for it.

CI uses `ubuntu-latest`, `macos-latest` and `windows-latest` for the native x64/Apple Silicon jobs. Linux ARM64 uses
`ubuntu-26.04-arm`, and Windows ARM64 uses `windows-11-arm`, because these architectures have no standard floating
latest label. Linux releases remain statically linked against musl, so the runner does not establish a glibc runtime
requirement.

## Publishing

Releases follow the `git` skill: the version bump goes in the commit with the change, CI tags and publishes a version
that has no tag yet, a stable version from `main` and a pre-release version only from its `rc-<version>` branch. Here
the version is `[workspace.package]`'s `version` in `Cargo.toml`, and a release is signed archives of `delish`,
`delishd` and `delish-gui` for macOS arm64, Linux x86_64 and arm64 (musl, the GUI glibc), and Windows x86_64 and arm64,
each built and tested on a runner of its own.

## Where things are

- `src/`: the library, and `src/bin/` the two binaries (`delish`, `delishd`). `server.rs` is `delishd`'s requests,
  `hub.rs` its sessions, `draw.rs` what each client is drawn, `net.rs` the network, `client.rs` the CLI's session loop.
- `gui/`: delish-gui, a workspace member of its own.
- `tests/`: end to end against real `delishd`s on this machine (`graph.rs` for several hosts, `unix.rs` for one).

Read [docs/DESIGN.md](docs/DESIGN.md) before changing the wire format, how sessions take input or answer programs,
resume, logging, the GUI's threads, or anything toward layouts: it holds the rules and decisions the code does not show,
and changes in the commit that changes them.

## Rules the code does not show

- `PROTOCOL` in `src/msg.rs` goes up with any change to a message; it is in the QUIC ALPN, so hosts on different
  protocols never connect, and every host must upgrade together.
- `build.rs` hashes what `delishd` is built from into its build id, leaving out the client's own sources (its `CLIENT`
  list). A module `delishd` starts to use leaves that list; `tests/daemon_build.rs` fails until it does.
- Never call a connection's method while holding the map of connections in `net.rs`: a routed connection's sender locks
  the map from inside that connection's own lock, and the other order deadlocked. Take a clone out, let go, then call.
- Async exists only in `net.rs` (tokio, for iroh); everything else is threads and blocking I/O.
- Never hang: what cannot work refuses at once with why; a request to another host times out after 15 seconds.
- A command is never killed once it has been waited on: its pid may be another process's by then.
- The command goes in the open request, never as a command line for any shell but the host's login shell.
- Dependencies stay few; iroh is pinned to an exact version, as its custom-transport API is unstable. See DESIGN.md.

## Tests

- A test that needs a port asks for port 0 and reads the one it got.
- A test that runs several `delishd`s on one machine turns mDNS off in each one's config and gives the hosts it should
  reach directly as anchors (`delish host add <name> <key> <address>`, the address read from the log once the host is
  up). A host given no anchor for another is reached only through the hosts between.
- A test that reads a pty reads it while the command runs: macOS drops what a pty holds once its last user closes it.
- CI runs the tests for every release target on its own platform and architecture.
- The GUI's `e2e.rs` drives a headless window against a `delishd` run in the test process, with a temporary home. Each
  test holds `link::SOCKET` while it runs, since `DELISH_SOCKET` is one per process, and opens a layout of its own name.
  An element a test clicks needs `.test_support()`, which does nothing outside tests. Unix only: the shell is `/bin/sh`.
  What they cannot see is checked by hand: `docs/GUI-CHECKS.md`, kept in step with the tests.

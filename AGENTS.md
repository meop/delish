# AGENTS.md

## After every code change

Run all five — do not skip any:

```sh
cargo build --release
cargo test
cargo fmt
dprint fmt
cargo clippy --all-targets -- -D warnings
```

`dprint fmt` formats the markdown, with the settings in `dprint.json`; CI runs `dprint check`.

Each OS is checked on its own CI runner, where its clippy and its tests run. Locally, clippy and the tests cover this
machine's target only: `ring` compiles C, which a Windows target cannot do from Linux without Microsoft's SDK, so the
Windows code is checked only by CI.

## Comments

No comment explains why code does what it does where a unit test can show it: the test is the explanation, and it fails
when the reasoning stops holding. A comment is only for what no test can show.

## Keeping this file current

Update this file whenever a binary or source file is added, removed or renamed, the wire format changes, or a convention
changes — do not wait to be asked. If you notice a discrepancy between this file and the code, fix the file immediately.

Update `README.md` when user-visible behavior changes: a command's arguments or output, the files in `~/.delish`, the
ports, how hosts find and reach each other, where the socket or log is, or how the server is started.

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

To cut a release: bump `version` in `Cargo.toml`, in the commit with the change it releases, and push to `main`. A
version with a pre-release part (`0.1.0-rc.1`) is published as a GitHub prerelease; one without, as a release.

The CI pipeline (`.github/workflows/pipeline.yaml`) runs: Version check (skips the release steps if `v<version>` already
exists), Validate (`cargo fmt --check`, `dprint check` and clippy, on Linux), and for every release target a Target job
on a runner of its own platform and architecture (macOS arm64, Linux x86_64 and arm64 on musl, Windows x86_64 and
arm64): clippy, test, and, for a release, build and package. Then Publish, which signs `SHA256SUMS`, creates a
GPG-signed tag `v<version>` and publishes the archives to a public GitHub release. Requires the `GPG_PRIVATE_KEY` and
`GPG_PASSPHRASE` repository secrets. Never create the tag by hand.

## Wire format

`src/msg.rs` is the wire format, the same on the socket between a client and its own `delishd` and on a QUIC stream
between two `delishd`s: each message a u32 LE length and the message in postcard (`Msg`). The server's first message is
`Hello` (protocol, version); the client's first is its request, and a request that opens or attaches a session is
followed by the session's messages both ways until either side ends it. On a QUIC stream the opener writes its request
first, because a stream reaches the other end with its first bytes: the server's `Hello` comes back after it, not
before. `PROTOCOL` goes up with any change to a message, and is in the QUIC ALPN (`delish/10`), so `delishd`s on
different protocols do not connect.

## Layout

| file                 | what it is                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| -------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `src/msg.rs`         | the wire format (above): `Msg` and the types in it (`Spawn`, `Entry`, `Size`, `Resume`), `read` and `write`, `check_hello`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `src/net.rs`         | this `delishd`'s place in the graph, on a tokio runtime of its own: one iroh endpoint, a QUIC connection to each host (keepalive 10 s, idle 30 s, every host dialed every 5 s), mDNS, sleep detection, the routing transport (datagrams through hops, at most 8), announcements as unidirectional streams, requests as bidirectional ones; blocking `Stream` for the threads                                                                                                                                                                                                                                                                                                                                               |
| `src/route.rs`       | a routed packet on the wire: to, from, hops left, the packet's id, the piece's offset and the packet's length; cut into pieces for a hop with smaller datagrams, by any hop, and put back together only at the far end                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `src/server.rs`      | `delishd`: its socket, and the one `request` for a client here or another host (trust check, open, attach, close, close --detached or --all, detach, rename, list, route, ping); a client's request for a session elsewhere passed on over a stream; claims; signed announcements; the log; stop signals; refuses to start elevated, as root, or in session 0                                                                                                                                                                                                                                                                                                                                                              |
| `src/hub.rs`         | the sessions of one `delishd`: each a command on a pty or pipes with its clients, a 4 MB log of output, an alacritty_terminal screen drawn for each client, what the program's output asks of it answered or told to the clients, the page keys, the smallest size, input by offset, pipes' 600 s grace                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `src/directory.rs`   | every host's sessions, neighbors and claims from the announcements; the shortest route; claims settled, the older session keeping a name. Pure: time is passed in                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `src/draw.rs`        | a session's screen (`Screen`: the alacritty_terminal `Term`, its event queue, the answers to the program's queries, the title, the bell, OSC 52, 9, 9;4, 777 for clients, synchronized updates) and what each client's terminal is drawn of it: frames of rows placed where they belong (cells with SGR and OSC 8, full, then the rows that changed), the scrollback view and its marker, the selection (`Pointer`: drag, double and triple click, scroll at the edge) reversed and copied with OSC 52, the program's modes (keypad, cursor keys, paste, focus, kitty keys, cursor shape) without its mouse or alternate screen, and the mouse: SGR reports read, given to the program as it asked, else the wheel scrolls |
| `src/names.rs`       | what a session may be called, and the dishes for one opened without a name                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `src/cli.rs`         | `delish`'s arguments as a `Command`, and its help: every command and `host` op as a `Cmd` (aliases, usage, flags), listed in groups by `delish --help` and each in full by `<command> --help` or `help <command>`, as gitbin's cobra does                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `src/client.rs`      | every `delish` command but the key files', as a request to this machine's `delishd` on its socket, and the session loop that is an attached session's terminal here: the terminal asked first whether it has the kitty keyboard, `` Ctrl+` `` caught for delish's pane (from `keyboard.rs`), the pane and notes drawn over a drawn session (from `menu.rs`), switching to another session, resizes, output deduplicated by offset and acknowledged, input kept for a resend, reconnecting and resuming; `list`, `route` and `status` output; exit codes                                                                                                                                                                    |
| `src/keys.rs`        | `~/.delish`'s `key`, `hosts` and `config` (`listen`, `mdns`, `name`): whitespace-separated lines, written whole through a temporary file; keys in iroh's text form, 64 hex characters; an anchor's address on a `hosts` line                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `src/lan.rs`         | hosts on the same network by mDNS (`_delish._udp`, the key in z-base-32 as the name): advertised and heard on every IPv4 interface that is up, looked at again every 5 s, so a host on two networks finds the hosts on both                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `src/menu.rs`        | what the client draws over a session on a terminal: notes, and delish's pane, drawn with ratatui into a buffer written out as escapes, with its keys, the filter typed after `/` and the new name typed after `r`, as pure functions over bytes, tested on a parsed screen                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `src/keyboard.rs`    | the keyboard: `` Ctrl+` `` caught in what the terminal sends, kitty keys and answers told apart from other keys even when cut short, and the kitty keys turned back into what a terminal without the protocol sends, for a program that did not ask for them                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `src/manage.rs`      | `delish host key`, `host add <name> <key> [address]`, `host remove`, `host list`: pure functions over the list, tested, and thin commands around them (`host ping` and `host route` are requests to `delishd`, in `client.rs`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `src/session.rs`     | one command on its pty or pipes: its output and exit to the hub's sink as a `session::Event`, input, resize, hangup                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `src/pty/unix.rs`    | `openpty` for the streams the client has a terminal for and none without, `TERM` and `COLORTERM` set to delish's own screen's, the child in its own session with the pty as its controlling terminal; a pipe for each other stream; readers that a stop ends; every command not yet waited on, for the server's stop to hang up                                                                                                                                                                                                                                                                                                                                                                                            |
| `src/pty/windows.rs` | ConPTY from kernel32 (the console's own; nothing side-loaded) for the streams the client has a terminal for, a hidden console without; a pipe for each other stream                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `src/shell.rs`       | the login shell: the account's with `-l` on unix, OpenSSH's `DefaultShell` on Windows                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `src/term.rs`        | the client's terminal: size, and raw mode while a command runs                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `src/sock.rs`        | the socket path and its permissions; `std` unix sockets, `uds_windows` on Windows                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `src/cmdline.rs`     | a Windows command line from argv: the C runtime's quoting, or std's for a batch file through `cmd.exe`; plain strings, tested everywhere                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `src/upgrade.rs`     | `delishd` noticing its upgrades: the path it was started from asked for `--version` every five minutes, and another version logged once, with what moves it; it keeps running, on every platform                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `src/bin/*`          | `delish` and `delishd`: `main`s that parse the arguments and call `client`, `manage` or `server`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `tests/graph.rs`     | real `delishd`s on this machine, each in a home of its own, hosts of each other through the CLI, anchored on each other where they reach directly: sessions on another host, names across the graph, a session renamed from another host and refused a name a third has, a route through a host between, a host that does not list another refusing its connection, a host taken out of `hosts` refused its sessions, a delish client inside a session opening another on a second host (the mouse down, the copy up), a stopped `delishd` closing its links so its hosts drop them at once, hosts known only through another going direct and again after either is killed and restarted                                  |
| `tests/net.rs`       | three endpoints on this machine: a reaches c only through b, a stranger reaches nobody, announcements go to every neighbor but the one they came from                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `tests/upgrade.rs`   | two hosts reaching each other only through a third become direct neighbors both ways, and again after each restarts in turn                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `tests/pieces.rs`    | a host reached through another with every routed datagram held to 500 bytes (`DELISH_ROUTE_PIECE`), so every packet goes in pieces                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `tests/client.rs`    | the client against a scripted server of the test's own, over a socket and, for `` Ctrl+` ``, Ctrl-C and the terminal's answers, a pty: what it asks, how each answer ends it, a resume with the output and input it lacks                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `tests/unix.rs`      | end to end against one real `delishd` on unix, through `delish run`, `shell`, `open`, `list` and `close`: piped stdin's end, byte-exact output, stderr apart, no pty without a terminal, the exit code, a background job hung up, a stopped server hanging up commands on pipes and killing one that ignores it, a session listed and closed, a taken name refused, `rename` refused a name in use and renaming to a free one, the sessions box renaming the session its client is on, `host add` and `host remove`, the escapes' help kept up under mouse and focus reports                                                                                                                                               |

## Testing on a real host

CI runs the tests for every release target, on its own platform and architecture. On a Windows machine of your own, run
`cargo test` in its desktop session, not an ssh login: rustup's `cargo` and `rustc` proxies cannot start in an ssh login
(os error 448), which `delish shell -c` gets around. A test that reads a pty reads it while the command runs: macOS
drops what a pty holds once its last user closes it.

## Conventions

- Two binaries in one crate, both released on every platform: `delish` and `delishd`
- Version is in `Cargo.toml`; CI creates a signed tag on version bump
- An async runtime exists in `delishd`'s network only (`net.rs`: tokio, because iroh is async); the rest is threads and
  blocking I/O, and reaches the network through `Net`'s blocking calls and `Stream`'s `Read` and `Write`. `delish`, the
  client, is all threads.
- One `delishd` process holds every session: a thread per connection, a pty and one child per session, never a fork of
  the server. Its exit ends them all; a helper process per session was judged not worth it. Nothing is written to disk
  but the log.
- delish stands beside ssh, not as a layer on it: `delishd`s reach each other over their own QUIC port, with their own
  keys, and never run another program to get there. No relay, discovery service or other server of anyone else's.
- Never hang: whatever cannot work (no server, an unknown host, a refused key) refuses at once with why, and a request
  to another host times out after 15 seconds.
- Never call a connection's method while holding the map of connections in `net.rs`: a routed connection's sender locks
  the map from inside that connection's own lock, and the other order deadlocked. Take a clone out of the map, let go,
  then call.
- Trust is one list, `hosts`, as WireGuard's hosts are, and works both ways: a connection from a key not in it is closed
  as soon as its key is proved, a request from one that is not in it is refused, and a host forwards only between keys
  it knows (its own and its hosts'). Two machines work together only when each lists the other.
- Dependencies stay few: `iroh`, pinned to an exact version because its custom-transport API is unstable (default
  features off: ring for TLS, no relays), with `iroh-base`, `swarm-discovery` and `netdev` (mDNS on every interface),
  `noq-udp`, `n0-watcher` and `n0-future` (the types that API is written in), `bytes`, `postcard` and `serde` (the wire
  format), `tokio` (iroh's runtime, with only the features used), `alacritty_terminal` (a session's screen: grid,
  scrollback, selection, the emulator's answers; default features off; `vt100` is a dev-dependency, to read what a
  terminal would show of a frame), `ratatui-core` and `ratatui-widgets` (the pane, drawn into a buffer of its own; no
  backend, default features off) with `unicode-width`, `libc` on unix, `windows-sys` and `uds_windows` on Windows.
- The command goes in the open request, never as a command line for any shell but the host's login shell.
- A test that needs a port asks for port 0 and reads the one it got: a free port found and let go can be another
  parallel test's by the time it is bound.
- A command is never killed once it has been waited on: its pid may be another process's by then.
- Hosts are found two ways, for two kinds of node, that work together: mDNS finds the hosts on the same network, and an
  address on a `hosts` line makes that host an anchor, which lets a node off that network (a laptop over a VPN) reach
  one host on it, the graph's announcements and routes then reaching every other host through it. It is not a fallback:
  a node on the home network gives none.
- A test that runs several `delishd`s on one machine turns mDNS off in each one's config, as on one machine mDNS would
  have every host find every other directly, and gives the hosts it should reach directly as anchors (`delish host add
  <name> <key> <address>`, the address read from the log once the host is up). A host given no anchor for another is
  reached only through the hosts between.
- Input that delish takes for itself (Shift+PageUp and Shift+PageDown, the wheel, selecting) is decided in `delishd`'s
  hub, where the program's state is known, never in the client: the program that asked for the mouse or the alternate
  screen gets the input, so delish nests inside delish, zellij, tmux or nvim at any depth. The client only separates
  mouse reports from keys.
- What the program asks its terminal is answered by the session's own emulator and never passed to a client's terminal;
  what the program tells it (title, bell, clipboard, hyperlinks, cursor shape) is passed to every client. A pty
  session's command gets `TERM=xterm-256color` and `COLORTERM=truecolor`, whatever the client sent.

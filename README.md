# delish

DEsktop LogIn SHell. Every machine you own runs `delishd` in its logged-in desktop session. Together they are a private
graph of your machines, joined by keys, with no ssh, no login and no password. Each `delishd` serves sessions: a login
shell or a command on a terminal of its own, in the desktop session. Any `delish` on any machine in the graph can join a
session, opening it when it is missing, list them, leave them running and close them.

delish serves the dishes; it does not cook them. What has to outlive a closed session (panes, layouts, saved
conversations) belongs to the tool run in it: zellij, tmux, claude. A session lives in its `delishd`'s memory until it
is closed or its command exits, and a `delishd` that stops ends every session it serves.

An ssh login is its own session: on Windows it cannot start rustup's symlinked proxies (os error 448), on macOS `utmctl`
and other Apple Events tools refuse to run, and on Linux the desktop's env (`WAYLAND_DISPLAY`, `XDG_CURRENT_DESKTOP`) is
missing. `delishd` runs inside the desktop session, and runs what `delish` sends it there, from this machine or any
other.

## Binaries

| Binary    | Purpose                                                                                             |
| --------- | --------------------------------------------------------------------------------------------------- |
| `delishd` | the server: started in the desktop session, serves sessions, each on a pty of its own, to the graph |
| `delish`  | the client: asks this machine's `delishd`, which reaches the others                                 |

`delish` never dials anything but its own `delishd`, over a socket, from a desktop terminal or from inside an ssh login.
`delishd` passes what it asks on to the host that has the session.

`delish status` says whether a server is listening, and which version it is: it exits 0 when it is this delish's
`delishd`, 1 with no server, and 3 with another, the case after an upgrade that changed `delishd` until the server is
restarted. A release that changes only the client leaves `delishd` as it was, and status exits 0 for it: `delishd
--version` gives its version and a build id (`0.20.0+4983462dde56cb2b`), a hash of what `delishd` is built from, which
stays the same across such releases. `delish --version` prints the client's.

A client and its server speak a numbered protocol, and the server says its own and its version first: a pair that do not
match stops at once and says which side to update, rather than misreading each other. This version is protocol 12.

## Commands

```sh
delish join [name][@host]                # a name is joined wherever it is, else opened there (or here);
                                         #   @host alone opens a new one there; none, here
       -- <command...>                   #   a new session running it, by the login shell; a name in use refused
       -s, --solo                        #   detach the other clients first
delish <host> [command...]               # `join @host -- [command...]`, as ssh reads
delish list [sessions|layouts] [@host...] [--json]
                                         # every session (name, host, command, cwd, age, clients, layouts)
                                         #   and every layout (host, apps joined, tab groups, panes, sessions)
delish leave name...                     # leave it running
delish rename name[@host] new-name       # a new name, refused when a session on any host has it
delish rename --layout name[@host] new   # a layout's, unique on its host
delish close name...                     # end it: the command gets a hangup, every client exits
delish close --detached [@host...]       # end every session with no client attached
delish close --all [@host...]            # end every session
delish close --layout name[@host]...     # a layout gone, its sessions kept

delish run [--] <cmd> [args...]          # here without a shell
delish status | --version
delish host [list | add | remove | key]  # the hosts this one trusts: see Keys and hosts
delish host ping <host>                  # time a verified connection to a host
delish host route <host>                 # the path to a host and each hop's time
```

`delish --help` lists the commands; `delish <command> --help` (or `delish help <command>`, and `delish host <op>
--help`) shows one in full: its usage, its aliases and its flags, as gitbin's do. An error is followed by its command's
help. The session commands have a letter, two or three (`j`, `jo` for `join`; `l`, `li`, `ls` for `list`; `le`, `lv` for
`leave`; `rn`, `ren`, `mv` for `rename`; `c`, `kill` for `close`); the others a short one (`ru`, `st`, `ho`). The
commands and the pane's keys use the same words, in the same order: join, list, leave, solo, rename, close. `host`'s ops
have theirs: `l`, `li`, `ls` for `list`, `a`, `ad` for `add`, `r`, `rm`, `rem` for `remove`, `k` for `key`, `pi` for
`ping`, `ro` for `route`. They are wut's and gitbin's where the op is theirs too (`list`, `add`, `remove`, `run`); wut's
`in`/`install` and `un`/`uninstall` are left out, as trusting a machine installs nothing, and `cl` stays wut's `clean`.
A host named like a command or an alias is reached as `join @host`.

A host of `.` is this machine.

- A bare word is always a session's name (`gumbo`), and `@host` is always a host: `gumbo@stone` is the session on stone,
  and `@stone` is stone, for opening a session without a name. The word after `join` is a name or a host, and a command
  comes after `--`.
- `join gumbo` finds gumbo wherever it is, and opens it on this machine when no host has it; `join gumbo@stone` looks on
  stone, and opens it there. While a listed host cannot be reached, it may have gumbo: `join gumbo` then refuses to open
  one here (`no host reached has gumbo, and glass cannot be reached: join gumbo@. opens it here`). Two sessions with one
  name (see Names) make `join` stop and list them as `gumbo@stone, gumbo@glass`, to be told apart by host. A command
  after `--` always opens a new session: `join build@stone -- make` refuses a name already in use (`build is open on
  stone`) rather than joining a session that would not run it.
- A session opened without a name gets a dish's name that is free across the graph: `ramen`, `gumbo`, `taco`.
- A command is the words after `--` (or after the host, in `delish <host> [command...]`), joined with spaces as ssh
  joins them, and run by the login shell: `delish stone ls -l | wc -l` runs `ls -l` there. With none, the session is an
  interactive login shell. The command travels in the messages, not as a command line for anyone's shell, so nothing in
  it is quoted twice. `delish run` is the exception: its words are the command's argv as given, with no shell, on this
  machine. Every session is the same however it was opened: listed, joinable from any host unless it is on pipes
  (below), and with the pane when it is drawn on a terminal.
- A host named like one of delish's commands (`run`, `host`, `list`) is written after `--`.

The login shell runs in the desktop session, the same one an app started from the desktop gets, so your whole profile
loads in it: on Linux and macOS the account's shell with `-l` (`zsh -l -c '<command>'`); on Windows, which has no login
shell, pwsh 7 with `-NoLogo` (`pwsh -NoLogo -c '<command>'`): `~\.bin\pwsh.exe`, else `C:\Program
Files\PowerShell\7\pwsh.exe`, else the session does not start and says neither is there.

### Join, leave, close

- **join**: a session shown here; opened first when no host has it.
- **leave**: this client goes; the session keeps running.
- **close**: the session ended, for every client.

`close` and `leave` print one line for each name (`closed ramen`, `every client left ramen`) and exit 1 when a name was
not found. `close --detached` closes the sessions nobody is attached to, and `close --all` every session, attached or
not, the one it is typed in too; each takes hosts written `@host`, and every host with none. Each host closes its own,
by who is attached to them right then, and `--detached` never closes a session on pipes.

### The pane

`` Ctrl+` `` opens delish's pane over a session drawn on a terminal, and `` Ctrl+` `` again closes it. Its title is the
session's name, host and size (`ramen on stone · 120x40`), and it lists every session in the graph but those on pipes,
with this client's marked `*`.

| key                    | what it does                                                          |
| ---------------------- | --------------------------------------------------------------------- |
| up, down, `k`, `j`     | choose a session                                                      |
| Enter                  | join it: this client shows it, the one it was on left running         |
| `n`                    | join a new login shell on the chosen session's host                   |
| `l`                    | leave: this client ends, its session keeps running                    |
| `s`                    | solo: detach the other clients from this session                      |
| `r`                    | rename the chosen session: type the name, Enter; Esc lets it go       |
| `c` `c`                | end the chosen session                                                |
| `/`                    | filter the sessions by name or host: type, Enter keeps it, Esc clears |
| `[` `]`                | the prompt before the view's top, or after it, brought to the top     |
| `` ` ``                | send `` Ctrl+` `` on to the session, for a delish inside it           |
| Esc, `q`, `` Ctrl+` `` | close the pane (Esc clears a filter first)                            |

The pane asks for the sessions again every 2 s while it is open, and its keys wrap onto more lines when they do not fit
on one. A new name is refused when a session on any host has it already, as a new session's name is. Keys are drawn in
angle brackets, bold in amber, with `│` between one and the next, as zellij draws its own; with `NO_COLOR` set they are
bold. The pane is drawn with ratatui, over the session's own frame.

A session drawn on a terminal needs the kitty keyboard protocol, which tells `` Ctrl+` `` apart from Ctrl+Space: a
client on a terminal asks it before it joins, and refuses when it does not have it or does not say within 5 s. That is
before the client knows the session, so joining from a terminal a session on pipes needs it too. A client whose standard
input or output is not a terminal needs nothing of it, and has no pane: its input goes to the command as it comes.
delish keeps the terminal in the protocol's first mode, with alternate keys, while a session is drawn, and makes each
program's keys fit what it asked: what a terminal without the protocol sends for one that did not ask for it, and no
alternate keys for one that did not ask for them. The end of a terminal's input leaves.

### How a client ends

| what happened                                    | it says                                               | exit code     |
| ------------------------------------------------ | ----------------------------------------------------- | ------------- |
| the command exited                               | nothing                                               | the command's |
| it left (the pane's `l`, the end of its input)   | `left ramen; delish join ramen to return`             | 0             |
| another client made it leave (`leave`, `-s`)     | `left ramen: metal had every client leave`            | 0             |
| the session was closed (the pane's `c`, `close`) | `ramen was closed by metal`                           | 129           |
| the host's `delishd` was stopped                 | `ramen was closed by delishd on stone, which stopped` | 129           |
| renamed after a split healed                     | `this session is now gumbo-2` (and carries on)        | —             |
| no such session, refused key, cannot start       | `delish: ` and why                                    | 255           |
| a wrong command line                             | `delish: ` and why, then the usage                    | 2             |

A network that drops, or a machine that sleeps, never ends a client at once: it says `reconnecting to stone…`, then
`back`, and keeps trying (see Resume). A session drawn on a terminal shows it busy meanwhile, on the terminal's tab or
taskbar (OSC 9;4 progress). Ctrl-C while it waits leaves. A client that goes away without a word (its terminal window
closed) is detached, as zellij's is; a session on pipes waits for it (see Pipes).

### List

`list` reads the directory this `delishd` holds, with no round trip, and shows hosts that the graph has no route to as
one line each, with why. `--json` prints one array of objects (`name`, `host`, `command`, `cwd`, `age` in seconds,
`clients`, `pipes`) and says the unreachable hosts on stderr. The cwd is where the program in front on the session's
terminal is now, as tmux finds it, on linux and macos: as it is when asked for this host's sessions, and as of the last
announcement (30 seconds at most) for another's. Windows cannot tell it, so there it is the directory the shell last
told its terminal, as Windows Terminal reads it: OSC 9;9 (`ESC ] 9;9;"<path>" ESC \`, which a pwsh prompt can print).
Without it, or once that directory is gone, it is where the session started, which for a session opened from another
host is the user's home.

```
NAME     HOST   COMMAND                CWD         AGE  CLIENTS
main     stone  zellij attach -c main  ~/code      2h   2
ramen    stone  zsh -l                 ~           10m  0
gumbo    glass  pwsh                   C:\Users\m  1d   1
taco     felt   cargo test (pipes)     ~/x         1m   1
acrylic  not reachable: no route
```

A session on pipes is listed but belongs to the one client that ran it (see Pipes). A host is shown by its name in
`hosts`; one that is not there is shown as this machine.

### Pipes

Each of the client's stdin, stdout and stderr that is not a terminal (`delish host cmd < in > out 2> err`) is a pipe for
the command too, as with `ssh` without `-t`. A session with any stream not a terminal is a session **on pipes**:

- Piped input ends when the client's does and is not echoed back; output to a file is byte for byte, with no `\r` before
  each `\n`; stderr comes back on the client's stderr. The streams that are terminals share the command's pty; with none
  there is no pty at all (and on Windows no ConPTY), as with `ssh -T`.
- It has exactly one client, and no other can join: `join` says `ramen already has its client`.
- Its output is never redrawn, as no screen is kept: the client acknowledges what it has, the session keeps the rest,
  and a command that writes 4 MB ahead of its client is paused, as a slow terminal pauses it, rather than losing output.
- A client that leaves ends it, and one that goes without a word leaves it waiting 600 seconds for that client to come
  back (see Resume), then it is closed.

## Keys and hosts

What a `delishd` proves and trusts is in `~/.delish` (`%USERPROFILE%\.delish` on Windows), in files of one entry a line,
`#` starting a comment, the same on every OS:

| file     | what it holds                                                                                                                             |
| -------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| `key`    | this machine's private key, Ed25519, 64 hex characters, made the first time one is needed; only its user can read it, and it never leaves |
| `hosts`  | `<name> <key> [address[:port]]`: the other machines this one works with, the key each must prove and, for an anchor, where it is          |
| `config` | `listen <address:port>`, `mdns off`, `name <name>`, `marks off`: one setting a line (below)                                               |

```sh
delish host key                                 # this machine's public key, to give the other machines
delish host add <name> <key> [address[:port]]   # trust that machine; again, with the same name or key, to change the line
delish host remove <name or key>
delish host list                                # what `hosts` holds, one a line; `host` alone too
delish host ping <host>                         # time a verified connection to a host
```

`host ping` is a request to this machine's `delishd`, and prints `<name> answered in <n> ms`; the others read and write
the files. Names are `a-z`, `0-9`, `-`, `_` and `.`, at most 32 characters, and do not start with `-` or `.`.

`hosts` is like WireGuard's list of peers: one list, and a host in it is trusted both ways. It may connect, gossip and
run sessions here, and be routed for, and this machine dials it and reaches it. Two machines work together only when
each lists the other. Nothing else is trusted: a connection from a key not in `hosts` is closed as soon as its key is
proved, so it cannot run a session or be routed through. A request from a key that was taken out of `hosts` while its
connection was up is refused with `<name> is not one of <host>'s hosts`.

Machines are found two ways, for two kinds of node, and the two work together. mDNS finds the hosts on the same network:
the five machines at home list each other by name and key and need no address. A node that is not on that network cannot
be found by mDNS, and cannot find the others by it: for that, one host's line carries an address, and that host is an
**anchor** for this node. A laptop in a café, on a WireGuard VPN back to the home LAN, lists stone with stone's address:

```
stone  <key>  10.8.0.2:7397
metal  <key>
felt   <key>
```

The laptop dials stone at that address and joins the graph there, and the graph's announcements and routes (see The
graph) reach metal and felt through stone: the one address is all the laptop needs for every other host. An anchor is
for a host this node reaches across networks, over a VPN or a routed network, where mDNS does not go. Its address is a
fallback: it is looked up and dialed only while there is no connection to that host and mDNS does not hear it, so every
machine can have the same `hosts`, the ones that never leave home included. `address` is a name or an address with an
optional port (`glass.lan`, `192.168.1.5:7397`, `[fe80::1]:7397`), resolved each time it is dialed. A domain alone puts
the line's name in it: `.lan` on glass's line is `glass.lan`.

Public keys are not secrets: `hosts` can be kept in one place and copied to every machine, as an `authorized_keys` is. A
private key never needs to be copied; a machine's key that is lost is made again, and its new public key given out
again. `hosts` is read as it is needed, so a change takes effect without a restart; `config` is read when `delishd`
starts.

`config`:

- `listen <address:port>`: where UDP is listened on, every address on 7397 unless set.
- `mdns off`: no announcing itself and no looking for hosts on the LAN; only anchors' addresses, and routes through
  other hosts.
- `name <name>`: what this machine calls itself in what others print (`ramen was closed by stone`). Its host name up to
  the first dot, in lower case, unless set.
- `marks off`: no prompt marks set up in an interactive zsh or pwsh (see Screen, size and scrollback). Read as each
  session starts.

A `delishd` that cannot listen (the port taken, no key) still serves its own machine, and says why in its log.

## The graph

### Connections

The `delishd`s speak [iroh](https://crates.io/crates/iroh)'s QUIC, dialed by public key, on UDP 7397 unless `config`
says otherwise. Between two, TLS 1.3 with raw public keys: each proves its key, and the other checks it against `hosts`.
There are no certificates and no CA, no relays and no discovery service of anyone else's: nothing outside your machines
is involved.

One connection between two `delishd`s carries everything between them: the announcements of who is where, and a stream
for each request and each attached client, each with QUIC's own flow control.

- A connection stays up while both ends run: QUIC's keepalive every 10 seconds, which also keeps a NAT's mapping open.
  One that hears nothing for 30 seconds is down.
- A `delishd` dials every host that it has no connection with, every 5 seconds, and so a host that comes up later, or a
  network that comes back, is joined within seconds. The order machines start in does not matter.
- A machine that sleeps wakes with connections that are gone. `delishd` sees the sleep as a jump in the boot-time clock
  that the monotonic clock did not (looked at every 2 seconds) and tells the network to look again, rather than waiting
  out the 30 seconds.
- `delish host ping <host>` and `delish host route <host>` say how a host is reached and how fast.

### Finding hosts

Two things find hosts, for two kinds of node, and they work together:

- mDNS finds the hosts on this node's network: each `delishd` announces its key and addresses on UDP 5353 and listens
  for the others', on every network interface it has, and dials the hosts it finds. A host on two networks (metal, on
  the LAN and its guests' network) finds the hosts on both. It never reaches across a router or a NAT. The machines at
  home need nothing else. The hosts on a network, between them, ask who is there about every 5 seconds: one that starts
  is found within about 6, and one that goes quiet is forgotten after about 15, which ends no connection already up.
- An anchor's address, on a line in `hosts`, lets a node that is off that network reach one host that is on it: a laptop
  on a WireGuard VPN back to the home LAN, or a host on a routed network. The `delishd` dials the anchor at that address
  while it has no connection to it and mDNS does not hear it.

Once a node is connected to one host, the graph does the rest: announcements tell it who every other host is and who
reaches whom, and routing (below) reaches the hosts it has no address for through the ones between. A café laptop lists
stone with stone's address over its VPN, and reaches metal and felt through stone.

### Routing

A host that is not a neighbor (connected directly) is reached through the hosts between: iroh is given a transport of
delish's own, whose packets travel as QUIC datagrams on each hop's connection to the next. The two ends hold an ordinary
connection, the same as a direct one, end to end.

stone and metal are on the LAN; felt is a guest on metal's guest network. stone and metal find each other by mDNS and
connect; metal and felt share the guest network, find each other by mDNS and connect. stone and felt are on networks
mDNS does not join, and each lists the other in `hosts`: felt's announcement reaches stone through metal, and stone
reaches felt through metal. Nothing in `hosts` says so. The laptop in the café, anchored on stone, reaches metal and
felt the same way.

- Each `delishd` announces its neighbors (the hosts it reaches directly, with each one's round trip) and its sessions,
  signed with its key, to its neighbors, who pass them on. It does so when something changes (neighbors are looked at
  every 2 seconds) and every 30 seconds; a connection that comes up is sent everything held. A host not heard from for
  95 seconds is taken for gone. A host announces only itself, so a hop cannot forge another's.
- Every `delishd` holds the whole graph from these. The route is the shortest path in it: fewest hops, then the lowest
  sum of round trips, using an edge only when both its ends announce it. On a LAN the graph is whole within a second or
  two of the last machine starting.
- A routed packet has a header of the far end's key, the sender's key, a count of hops left, and where its bytes sit in
  the inner packet. A hop that is not the far end sends it on toward it, with one fewer; at none left it is dropped, so
  a route has at most 8 hops. A hop keeps no state for what it carries.
- A packet bigger than a hop's connection carries in one datagram (a path with a small MTU, as a VPN's 1280) goes in
  pieces, which any later hop can cut smaller again; the far end puts them back together, and drops a packet whose
  pieces have not all come within two seconds.
- The ends prove their keys to each other inside, with iroh's own TLS, and encrypt every byte between them: a hop sees
  only ciphertext, and the far end's `hosts` decides, as for a direct connection.
- A host forwards only between two keys it knows itself, its own or a host's: nobody outside your machines routes
  through yours.
- iroh keeps every path it has to a host and picks the best: a connection routed through metal moves to a direct path
  when one appears, and back when it goes, without the connection noticing. When a hop goes away, a connection through
  it takes another path, or waits for one, as after a network drop.
- `delish host route <host>` prints the hosts on the path from here, each with its round trip from the one before:

```
$ delish host route felt
metal  3 ms
felt  12 ms
$ delish host route metal
metal  3 ms  direct
```

It says `no route to felt` when the graph has none. iroh's custom transport API is marked unstable, so iroh is pinned to
an exact version in `Cargo.toml`, and moved on on purpose.

## Sessions

A session is one command on one pty (or on pipes), in its `delishd`, with any number of attached clients (pipes: exactly
one). Whoever is attached, the command runs on in the desktop session with its env, display and token.

### Names

A session's name is unique across the graph.

1. Opening a name checks the directory: `join gumbo` joins the gumbo already there, and `join gumbo@glass` refuses one
   that is on another host (`gumbo is open on stone`), as `rename` refuses a name in use.
2. Otherwise it announces a claim, and waits 300 ms for an objection from a host that already has the name or claimed it
   first (`gumbo was taken on another host at the same moment`). A name delish chose itself is dropped for another dish,
   up to four times; a name you gave fails.
3. With none, the session starts under the name.

Two hosts can still end up with one name: one opened while the graph was split, both sides unaware. When the halves hear
each other, every host settles it the same way: the session started first keeps the name, the lower host key when they
started in the same second, and the other is renamed with the next free `-2`, `-3`, its clients told. `join gumbo`
always means one session.

A name is free the moment its session is gone: closed, or its command exited with no client to hear it.

### Screen, size and scrollback

A session on a pty is drawn, as zellij and tmux draw theirs: delish keeps its screen and scrollback, and each client's
terminal shows them, the same in every terminal at every size.

- Its screen is kept by [alacritty_terminal](https://crates.io/crates/alacritty_terminal)'s emulator, fed every byte of
  output, with 10,000 lines of scrollback. Every client is drawn that screen, each row placed where it belongs: first
  all of it, then the rows that changed. Nothing leans on a terminal wrapping or scrolling at the session's width, so
  text is cell for cell the same in every terminal. The command's `TERM` is `xterm-256color` and `COLORTERM` is
  `truecolor`, whatever the client's terminal is: it describes delish's screen, as tmux's does.
- Its size is the smallest of its attached clients' terminals, in rows and in columns, as zellij's; a GUI pane in a tab
  not shown counts only while every client's is hidden. A larger terminal shows the session in its top left corner.
  `join -s` detaches the others first, so the size is this one's.
- While attached, the client's terminal is on its alternate screen: what it showed before comes back when the client
  detaches or exits, and the session's output is not in the terminal's own scrollback, which delish's takes the place
  of.
- Each client scrolls on its own: the mouse wheel 3 lines at a time, Shift+PageUp and Shift+PageDown a page. A marker in
  the top right corner says how far back the view is; output that comes meanwhile leaves the view where it is, and
  typing brings it back to the live screen.
- A shell's prompts are kept in the scrollback, where it marks them (OSC 133, the marks ghostty and Windows Terminal
  jump by): the pane's `[` brings the prompt before the view's top to the top, and `]` the one after it, or the live
  screen past the last. The marks are delish's own, never drawn. An interactive login zsh, pwsh or nushell gets them, as
  ghostty and VS Code give theirs to the shells they start, and your files stay as they are: zsh starts with `ZDOTDIR`
  on delish's `.zshenv`, which puts yours back and reads it, then hooks the prompt after your `.zshrc`; pwsh, on Windows
  or as a unix account's shell, runs delish's script after your profile (`-NoExit -Command`), which wraps the `prompt`
  it left; nushell marks its prompts itself, and delish turns that on after your config (`--execute`). The scripts are
  written to `~/.delish/shell` as a session starts. `marks off` in `config` leaves the shells as they are.
- The mouse is the program's when it asks for it (vim, htop, zellij): clicks, drags and the wheel go to it, in the
  encoding it asked for. Otherwise delish's own: a drag with the left button selects text, a double click a word, a
  triple click a line (clicks within 0.4 s on the same cell); a drag past the top or bottom row scrolls the view a line
  for each movement, the selection going with it. The selection is shown reversed in that client's terminal, and letting
  go puts its text on the clipboard of the machine the terminal runs on (OSC 52, which ghostty, Windows Terminal, iTerm2
  and kitty take), over any number of hops.
- What the program says to its terminal passes through to every client's: OSC 8 hyperlinks (cell by cell), the window
  title (and a client's own title comes back when it detaches), the bell, the cursor's shape, focus reports when it asks
  for them, the kitty keyboard protocol's extended keys, bracketed paste, application keys, underline styles and
  colours, the program's own clipboard copies (OSC 52), its progress (OSC 9;4), which a terminal shows on its tab or
  taskbar, and its desktop notifications (OSC 9 and OSC 777, which ghostty shows); a session no client is attached to
  sends them to nobody. Synchronized updates (`?2026`) are drawn whole. Inline images (sixel, the kitty graphics
  protocol) do not pass through a delish layer.
- What a program asks its terminal is answered by delish's own screen, never by the client's terminal: the cursor's
  position, the device attributes, the colours (`OSC 4`, `10`, `11`; a dark theme with xterm's palette unless the
  program set them), the window's size in cells and pixels.
- A program is told whether the system it is shown on is in light or dark mode, as the terminal or the GUI window there
  says, when it asks (`CSI ? 996 n`, and reports as it changes with mode 2031); which theme it draws in each mode is its
  own. With clients on systems in two modes, the one that last said its mode or was typed in is the mode. ghostty says
  it only with a theme set for each mode (`theme = light:…,dark:…`, the same one for both to keep it). A terminal
  without mode 2031 (Windows Terminal, Konsole, Terminal.app) says nothing, and a program asking is not answered.
- A session on pipes is not drawn: its output is byte for byte, as above.
- A 4 MB window of output is kept, numbered by offset, and each client acknowledges what it has.
- With no client attached, a session on a pty keeps running; its output keeps the screen current and is otherwise
  dropped past the window, so it never pauses.
- When the command exits, every client gets its exit code, and the terminal is closed after at most two seconds, as sshd
  closes a session's: a background job still holding it gets the hangup a closed window gives.
- `close` gives the command the hangup of a closed terminal and ends every client with `129`.

#### Nesting

delish can be the outermost layer over zellij, tmux, nvim, another delish client or any of them nested, to any depth.
The rule is tmux's: the program that claimed the mouse or the screen gets the input, and delish acts only on input
nobody claimed, which it decides in `delishd`, where the program's state is known.

- Mouse reports go to the program when it asked for the mouse, in its encoding; otherwise the wheel scrolls and the left
  button selects. A delish client in a session asks for the mouse, so the next delish down is given the outer terminal's
  mouse, and is the one that scrolls or selects.
- Shift+PageUp and Shift+PageDown scroll the view a page only when the program is on the normal screen and has not asked
  for the mouse; otherwise they go to the program as any key does.
- `~~` after Enter sends a `~` on (as ssh's does): the next delish in gets `Enter ~` and acts on the key after it.
- A clipboard copy made in an inner layer is the outer layer's program's own OSC 52, so it reaches the outermost
  terminal through every layer; the same for hyperlinks, the title, the bell and the cursor's shape. A query is answered
  by the innermost screen and never passed up. A theme change reaches the innermost program through every delish layer,
  as each client turns on the reports of the screen it is drawn on.

### Resume

A client's stream can die and leave the client: a network down past QUIC's timeout, a machine asleep, a hop gone, this
machine's `delishd` restarted. The client keeps its session's id, its host's key and the offset of the last output it
had, and reattaches through its own `delishd` with them, straight to that host, whether or not the directory still lists
it: first after a quarter of a second, then doubling to every 2 seconds, for as long as it runs. A session on a pty
draws it the screen as it is, as it does a new client; one on pipes sends exactly the output it missed, if that is still
in its window. Its own input not yet acknowledged (the last 4 MB of it is kept) is sent again, from the offset the
session says it has. A session on pipes never redraws: past its window it ends with why.

While the host cannot be reached, the client keeps trying: a machine that slept for hours takes its sessions back when
it wakes. Only the host saying the session is gone (closed, or its command exited) ends the client, with why, `255`.

## How it works

- `delishd` is one long-running process per user, started at login inside the desktop session; only a process already
  there can start others with the session's env, display and token, and nothing from an ssh login can start one later.
  It never forks itself: each session gets a pty of its own and one child process on it, the command or the interactive
  login shell. Threads serve every connection at once; the network (QUIC, mDNS) runs on a small tokio runtime of its
  own. If `delishd` exits, every session it runs ends with it, as a terminal's tabs do; run zellij or tmux inside a
  session that has to outlive a restart.
- `delishd` listens on a unix socket at `~/.delish/delishd.sock` (`%USERPROFILE%` on Windows), in a directory only its
  user can open (a directory `DELISH_SOCKET` moves it to is left as it is). It logs to `~/.delish/delishd.log`, which
  names each command's program but never its arguments, and starts again past a megabyte, the last one kept as
  `delishd.log.1`: at most two megabytes. `list` shows the arguments: every host on it is yours.
- The log says who did what, on each host for its part. A request that acts (open, attach, resume, close, leave, rename,
  and a layout's join, new, close and rename) is logged as asked, with who asked: on the host it was asked of, the
  process that ran `delish` and the processes that started it (`pid 41 delish < zsh < claude asks: open soup@metal: a
  login shell running make, on pipes`, for `join soup@metal -- make`; a join without a command asks `attach soup@metal,
  else open it@metal`), and where it was passed on to; on the session's host, the host it came from. Then what was
  opened, each client that attaches, detaches or whose stream ends, and the session's end with its exit code. The links
  to other hosts are logged as each changes. A layout's owner logs who made, joined, changed, left, renamed or closed
  it, and every host logs those lines too, as `<owner>: <line>` at the time they happened, carried in the owner's
  announcements. What only reads (`list`, `route`, `ping`, `status`) is not logged.
- A client's request is one message to the socket (and the server's `hello` before it), and for a session the messages
  go both ways until either ends it. Between two `delishd`s the same messages travel on a QUIC stream.
- The command runs on a pty: `openpty` on Linux and macOS, the console's own ConPTY on Windows. It gets the server's
  environment, which is the desktop session's.
- On Linux with a systemd user manager, each session starts in a scope of its own under `delish.slice` (`systemd-run
  --user --scope`, which runs the command in place), so a session that runs the machine out of memory is killed alone:
  systemd-oomd kills a whole cgroup, which would otherwise be `delishd` and every session. `systemctl --user status
  delish.slice` shows them. Without one, as in a container, sessions stay in `delishd`'s; a scope that fails to start
  leaves its session there too, and the log says why. After a scope fails, sessions start without one for five minutes,
  then delishd checks again in the background. A scope that is only slow to start leaves just its own session out.
- A `delishd` that is stopped (`SIGTERM`, as systemd and launchd stop it, `SIGINT` or `SIGHUP`) closes every session it
  serves, so their clients hear so (`ramen was closed by delishd on stone, which stopped`), hangs up every command it
  runs: the hangup a closed terminal gives, to a command on pipes too, which has no terminal to give it, then a kill two
  seconds later for one that ignores it. A job that put itself beyond its terminal (`nohup`, `setsid`) is left running,
  as a closed terminal leaves it. A `delishd` that is killed outright says nothing, and its clients wait.
- On Windows a command that is a batch file (`build.bat`) is started through `cmd.exe` with the quoting Rust's standard
  library gives a batch file, so `|`, `&`, `"` and `%` in the command reach the shell as written.
- `delishd` notices its own upgrades. Every five minutes it asks the program at the path it was started from (the shim
  on `PATH`, a symlink, whatever the service manager runs) for `--version`, and logs once when that is another
  `delishd`, by build id. It keeps running, the same on every platform: the move is delish's sync (`wut p s delish`),
  which lets the new version through the firewall and then restarts `delishd`. `delish status` says so too.
- On Windows `delishd` is a GUI subsystem binary, so no console window opens in the session.
- Commands run with the server's rights, never the ssh login's. An administrator's ssh login on Windows is elevated; a
  server started in the desktop session has the user's own, filtered token, so its commands are not. `delishd` refuses
  to start elevated, in session 0 (where a Windows ssh login is), or as root.
- A request to another host waits at most 15 seconds for its answer, and a connection to it 10 seconds to be made.
- A key is proved end to end, directly or through hops; `hosts` decides who connects and runs sessions on a host.

## Notes

- On Windows, ConPTY writes its own terminal setup sequences (a screen clear, the window title, mouse and focus modes)
  to the console: they reach the client's terminal, never a stream it redirected.
- In a Windows ssh login, OpenSSH's own tools (`ssh`, `ssh-keygen`) can lose their output, as rustup's proxies fail to
  start: run them with `delish join -- <command>`, in the desktop session.
- PowerShell's `-c` exits 1 for any native command that failed, whatever its code: end a remote PowerShell command with
  `; exit $LASTEXITCODE` to pass the code through a Windows host.
- On macOS, `delishd` runs in the Aqua session, where privacy permissions apply to it: macOS asks once for Local Network
  access (`delishd` finding and reaching the other hosts), and once per app it controls (Automation, e.g. UTM).
  Installed by gitbin, each version's `delishd` is a program of its own to macOS, in a folder of its version, so macOS
  asks again for Local Network access after every upgrade. Until it is allowed, the new `delishd` reaches no other host;
  once allowed, it reaches the hosts it dials by address without a restart. A host it finds only by mDNS may wait for a
  restart of `delishd`.

## Starting the server in the session

It starts with the desktop session and stays: only a process already in the session can start others with its env,
display and token. Stopping it leaves programs a session started and left running alone, as closing a terminal does.

| OS      | at login                                                                                                      | after an upgrade                                    |
| ------- | ------------------------------------------------------------------------------------------------------------- | --------------------------------------------------- |
| Linux   | a systemd user unit, `WantedBy=graphical-session.target`, `KillMode=process`; `systemctl --user enable --now` | `systemctl --user restart delishd`                  |
| macOS   | a LaunchAgent with `RunAtLoad`, `LimitLoadToSessionType` `Aqua` and `AbandonProcessGroup`                     | `launchctl kickstart -k gui/$UID/<label>`           |
| Windows | a scheduled task at logon, interactive, `RunLevel` limited, no time limit (`Register-ScheduledTask`)          | `Stop-Process -Name delishd`, `Start-ScheduledTask` |

An upgrade replaces the binary, not the server already running; until it is restarted, `delish status` exits 3, unless
the upgrade left `delishd` as it was. The binary it runs from has to stay until then: macOS's firewall drops every
connection to a program whose binary is gone, and a client then hears that the server closed the connection before
answering. ghpm keeps a version a program runs from (0.17.2 on), and its `tidy` removes it once nothing does.

A restart ends every session the server runs, the one it was typed in too, so have the service manager do it
(`systemctl`, `launchctl kickstart`, a process started apart from the session on Windows), which finishes the restart
even when the session that asked for it ends. A client and a server on different protocols stop at once and say which to
update; two `delishd`s on different protocols do not connect at all (the QUIC protocol name is `delish/<protocol>`), and
show as not reachable in `list`.

## Rolling out 0.9

0.9 is protocol 7 and talks to nothing older: no 0.8 `delishd` or `delish` can reach it, nor it them. Do these on every
machine, at about the same time:

1. Install 0.9.0.
2. Make the new key: 0.8's `key` is not an Ed25519 key, and 0.9's `delishd` says so and does not start. Remove
   `~/.delish/key`, then `delish key` makes a new one and prints its public key.
3. List the peers: 0.9 has one file, `peers`, in place of `hosts` and `authorized`, and the keys are new. Run `delish
   peer <name> <key>` for every other machine, with its new key, and every other machine for this one: two machines work
   together only when each lists the other. Give an address only for an anchor, a peer this machine reaches across
   networks where mDNS cannot find it (a laptop over a VPN); mDNS finds the machines on a network, and routing reaches
   the rest through them. Remove the old `hosts` and `authorized`.
4. Open the firewall. 0.8 used TCP 7397; 0.9 uses UDP 7397 for the graph and UDP 5353 for mDNS, inbound to `delishd`. On
   Windows, `delishd`'s rule on private networks goes from TCP 7397 to UDP 7397 and UDP 5353 (Windows' own mDNS rule
   lets in only its DNS client); with firewalld, `7397/udp` (mDNS is usually open already); with none, nothing to do. A
   forwarded port for a guest behind a NAT is not needed: the guest finds the host on its network by mDNS, and the host
   in between routes. delish's sync (`wut p s delish`) does this and restarts `delishd`.
5. Restart `delishd` (see Starting the server in the session).

`delish list` then shows every machine's sessions, and `delish route <host>` how each is reached.

## Building

```sh
cargo build --release
```

Produces `target/release/delish` and `target/release/delishd`. `delishd` is about 9 MB, as iroh, QUIC, rustls with ring
and tokio are in it; `delish` talks only to its own `delishd` over the socket and is about 1 MB.

### The GUI

`gui/` is delish-gui, a window of layouts, each in a tab of its own across the top: its panes, splits and tabs, each
pane a session, kept by a host's `delishd` so another window, on any machine, can open the same layout. It is a client
like `delish`, to this machine's `delishd`. It comes in each release's archive beside `delish` and `delishd` (on Linux
it needs glibc 2.39 or later, as Debian 13 and Rocky Linux 10 have, and the desktop's X and keyboard libraries), or run
it from a checkout with

```sh
cargo run -p delish-gui --release -- [--layout name[@host]] [--foreground] [name][@host]... [-- command...]
```

With no `--layout` the window opens this machine's layout that no window has, the one left last, else none: New layout
on the `layouts` heading's menu makes one, with a shell here in it. Each session named is put in the layout opened, or
in a new one if there is none; a command after `--` is for the last session named, opened running it. `--help` and
`--version` print and exit, and a wrong command line prints why and the usage and exits 2, all without a window.

Started from a terminal, the window does not hold it: on Windows, as a windowed program, it is not waited for (the text
comes after the prompt, and the exit code is seen only through a pipe or `Start-Process -Wait`); on Linux and macOS it
runs on in a session of its own, and the terminal is free once the window has drawn; a window that ends before that says
so there, with its exit, and exits 1. What it writes to stderr, as a graphics driver's abort, goes to
`~/.delish/delish-gui.err`. `--foreground` keeps it on the terminal until the window closes, as a program run there is.

The window draws its own title bar: the top row holds the side panel's button, which hides it and shows it again, then
`☰`, then the layouts' tabs, and on Windows and Linux minimize, maximize and close (macOS keeps its traffic lights
there). With the panel on the right, its two buttons go to the right, the other way round. Drag the row's empty room to
move the window; click it twice to maximize. `☰` has Theme (System, Dark or Light), Theme dark and Theme light (the
colors drawn in each: Tokyo Night Day, Moon, Night and Storm), Font (this machine's monospaced families), Font size (in
points, as other terminals count them), Panel (Left or Right), Log, Log alerts (a switch) and About. With Log alerts on,
what the window has to say (a join that failed, a host out of reach and back, a session closed by another) pops up at
its top right and goes after five seconds; it is off at first. Everything said goes on the log either way, and Log shows
it over the window with this machine's `delishd.log`, which holds every host's layout events (who made, joined, changed,
left, renamed or closed each layout), merged in local time, each log shown or not, the last thousand lines found by what
is typed in its search.

The settings are `~/.delish/gui.toml`, which `☰` writes and which may be written by anything else, as a dotfile: the
window takes an edit to it within two seconds. A key it does not know, or a value it cannot use, is let go. `dark` and
`light` are the colors drawn in each theme; with `theme = "system"` the window follows the system's.

```toml
theme = "system"
dark = "Tokyo Night Moon"
light = "Tokyo Night Day"
font = "Hack Nerd Font Mono"
size = 10
side = "left"
log_alerts = false
```

The window keeps its place, its size, whether it is maximized and the side panel's width as last dragged apart, in
`~/.delish/gui-state.toml` when it closes, and opens there again on the same display. When that display is gone or the
place no longer fits it, the window opens centered, at the largest of 1920x1080, 1600x900 and 1280x720 that fits in 80%
of the screen. Double-click the side panel's edge to give it its first width again. Which tab each group of a layout
shows is kept in `~/.delish/gui-tabs.toml` when a window leaves the layout, closes or quits, so a layout opened again
here shows what the last window to leave it showed. A layout's entry goes once the layout is closed, once its host is
listed without it, or once its host is no longer in the hosts file. On Linux the window writes its icon and a desktop
entry (`delish-gui`, run by the path it was started by, so a shim's that outlives each version) under `~/.local/share`
when they differ (a build run from its `target` folder leaves them be), so a Wayland desktop shows it with its icon. On
macOS it gives the Dock its icon once it starts.

The side panel is two trees alike, each row folding what it holds. `layouts` has every layout on every host: one open in
the window as it is laid out, each group a row saying `tabs` or `panes`, top to bottom as they are left to right, and
any other by its sessions. `sessions` has every host with its sessions, a dot on those in the layout shown, each
session's command cut to its row and whole when the pointer rests on it. A host out of reach is greyed and says so; it
stays listed while it is in the hosts file, and its sessions and layouts leave the lists once it has not been heard from
for 95 s. A layout open in a window stays there, its last view shown, until it is left, and can be forked meanwhile. A
session or pane is named `name@host` everywhere; a tab holding a group is named for its pane in focus, else the one it
shows first. Which tab each group shows, and which pane has focus, is each window's own: a layout open in two windows is
shared in all else.

Click a layout to open it in a tab, or show it when it is open; a pane in a tree to show it; a session to show its pane,
or to join it in a tab when the layout shown has none. Drag onto a pane a session, a pane by its title or tab, or a
group from a tree or its tab: near a side it goes beside the pane there, in the middle in a tab with it, and a group's
other sessions follow in tabs after its first. Drag onto a row of the shown layout's tree and it goes before or after
that row's node, as the top or bottom half of the row is under the pointer. A tab dragged onto its own pane goes beside
its group, so two tabs become two panes. Drag a tab onto another tab of its group, or a layout's tab onto another, to
put it there. Drag a layout, a group or a session onto the empty room of the top row to open it there, a group or
session as a new layout of its own. Within the layout shown a pane or group dragged is moved, its panes as they were;
from elsewhere its sessions are joined, and stay where they were.

Right-click for what can be done there, in delish's words, the same menu in the tree as on the layout: a session is
renamed, left (it keeps running) or closed (it ends); a layout is renamed, left (it keeps running) or closed (it ends,
and its sessions are left running). Only a close asks first. `layouts` has New layout, which opens with a login shell
here, as a new layout the window opens itself does; `sessions` and a host have New tab, New pane down and New pane
right, a login shell there, as has the empty room of a layout with no pane (or New layout, with none open). A pane's
menu has New tab, New pane down and New pane right on its host, Arrange (its group made Tabs, Panes right or Panes
down), Size (Auto, sharing the splits holding it evenly, and a height or width of 1/2, 2/3 or 3/4 of its split's room;
each greyed when it is so already), Rename, Leave and Close. A group's has Arrange, Size (Auto), Leave and Close; an
open layout's has New tab, New pane down, New pane right and Size (Auto), and any layout's Rename, Fork, Leave when
open, and Close; a session's in the list has Join in tab, Join in pane down and Join in pane right. A right click in a
program that asked for the mouse is the program's, unless Shift is held. Drag the line between panes to share their
room, and the side panel's edge to widen it. A tab with a dot has had output since it was last shown. Fork makes a new
layout here with the same panes on the same sessions, the first left as it is. From an open layout it copies what the
window shows, its tabs too, even while the layout's host is out of reach. From one not open it asks the host for the
layout, so the host must be in reach. A layout left while its host is out of reach can no longer be forked here. A
layout whose host is out of reach has a red dot on its tab, keeps its last view, cannot be changed, and is joined again
when the host is back. A pane whose stream is lost, as when a host drops off the network for a while, says so and picks
its session up again where it was. Text is typed through the system's input method, so an IME (Japanese, Chinese,
Korean, dead keys) composes at the cursor, underlined, and what it commits is sent. On Linux it needs Wayland or X11 and
Vulkan.

The keys are ghostty's, with Windows Terminal's for a tab by its number (Alt and a digit is a shell's):

| `[keys]` name                          | Linux and Windows                 | macOS                       | Do                                 |
| -------------------------------------- | --------------------------------- | --------------------------- | ---------------------------------- |
| `new_tab`                              | Ctrl+Shift+T                      | Cmd+T                       | a shell on the focused pane's host |
| `new_pane_right`                       | Ctrl+Shift+O                      | Cmd+D                       | the same, to its right             |
| `new_pane_down`                        | Ctrl+Shift+E                      | Cmd+Shift+D                 | the same, under it                 |
| `leave_pane`                           | Ctrl+Shift+W                      | Cmd+W                       | leave the focused pane             |
| `next_tab`, `previous_tab`             | Ctrl+Tab, Ctrl+Shift+Tab, PgDn/Up | Cmd+Shift+] and [, Ctrl+Tab | the tab after or before, round     |
| `tab_1` to `tab_8`                     | Ctrl+Alt+1 to 8                   | Cmd+1 to 8                  | that tab                           |
| `last_tab`                             | Ctrl+Alt+9                        | Cmd+9                       | the last tab                       |
| `focus_left`, `_right`, `_up`, `_down` | Ctrl+Alt+arrows                   | Cmd+Opt+arrows              | the pane that way                  |
| `paste`                                | Ctrl+Shift+V, Shift+Insert        | Cmd+V                       | the clipboard typed into the pane  |

A tab here is one of the tab group holding the focused pane. Any of them can be changed in a `[keys]` table at the end
of `gui.toml`, a key or a list of them, as ghostty and Windows Terminal write keys (`ctrl`, `shift`, `alt`, `cmd`, then
the key: a letter, a digit, `tab`, `pageup`, `left`, `[`); `[]` turns one off. A name or key it cannot read is let go.

```toml
[keys]
new_tab = "ctrl+alt+n"
paste = ["ctrl+shift+v", "ctrl+v"]
leave_pane = []
```

It logs to `~/.delish/delish-gui.log`, rotated as `delishd.log` is (at most two megabytes), each line with the pid of
the window that wrote it: each layout opened, lost, back or closed, each pane's join and why one failed, a lost stream
and the output it was at, each new reason a try to pick it up again failed, how many tries it took and how much input
was sent again, leaving, and each session's end and why; each drop, the move it made or why none, with the layout's tree
on one line, and each edit delishd refused. Copies and pastes are logged by their size. Names and hosts are on it;
commands, typed input and copied text are not.

## Cross-compile

Add the target with `rustup target add <target>` then build:

```sh
cargo build --release --target aarch64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
cargo build --release --target aarch64-apple-darwin
cargo build --release --target aarch64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
```

ring compiles C, which cannot be built for Windows from Linux without Microsoft's SDK: each target is built where it is
tested, on its own CI runner.

## Verifying releases

Every release archive contains `LICENSE`. Verify the signed checksum manifest with the public release key before
checking downloaded artifacts:

```sh
gpg --verify SHA256SUMS.sig SHA256SUMS
sha256sum --ignore-missing --check SHA256SUMS
```

## License

[MIT](LICENSE)

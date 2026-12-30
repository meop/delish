# delish: design

What the code cannot say: what delish is for, the rules it keeps, why it is built the way it is, what was tried and
dropped, and where it is going. What delish does, as a user sees it, is in the [README](../README.md); this file links
there rather than repeating it.

## What it is

A private graph of the user's own machines. Every machine runs one `delishd` in its logged-in desktop session; clients
(`delish`, the CLI, and `delish-gui`) talk only to their own machine's `delishd`, which reaches the session wherever it
is. A session is a command on a pty, or on pipes, that outlives its clients.

Its roles, decided 2026-12-16: delish is a session system (join, leave, close, persistence, reconnect, the graph) with
no panes or tabs. Layout belongs to a client app, the GUI, which holds panes and tabs, each pane a delish session. The
CLI stays one session in one terminal, with the pane over it.

## Principles

- **Beside ssh, not on it.** `delishd`s reach each other over their own QUIC port with their own keys, and never run
  another program to get there. No relay, discovery service or anyone else's server. An ssh login is its own session,
  without the desktop's environment, which is why delish runs inside the desktop session instead
  ([README](../README.md)).
- **Trust is one list.** `hosts`, as WireGuard's peers, works both ways: a connection from a key not in it is closed as
  soon as its key is proved, a request from one is refused, and a host forwards only between keys it knows. Two machines
  work together only when each lists the other.
- **Never hang.** Whatever cannot work (no server, an unknown host, a refused key) refuses at once with why; a request
  to another host times out after 15 seconds.
- **One process holds every session.** A thread per connection, a pty and one child per session, never a fork of the
  server. Its exit ends them all; a helper process per session was judged not worth it. Nothing is written to disk but
  the log.
- **Threads and blocking I/O.** An async runtime exists only in `delishd`'s network (tokio, because iroh is async); the
  rest reaches it through blocking calls and `Read`/`Write` streams. The clients are all threads.
- **The command is never a shell line.** It travels in the open request and runs through the host's login shell only, so
  nothing in between can reinterpret it.
- **Few dependencies.** iroh (pinned exactly: its custom-transport API is unstable; ring, no relays), mDNS, postcard and
  serde, tokio with only the features used, alacritty_terminal for a session's screen, ratatui's core and widgets for
  the pane, and the OS crates. Anything new has to earn its place.

## Processes and their parts

- **`delishd`**: the socket for its own clients, the requests (open, attach, resume, close, leave, rename, list, route,
  ping), the hub of sessions, the network, the log. It refuses to start elevated, as root, or in Windows' session 0.
- **The hub** keeps each session: its command, a 4 MB log of output by offset, an alacritty_terminal screen, and its
  clients. Each client's terminal is drawn from the screen (frames of the rows that changed), so a client joining late
  sees the screen, not a replay. A session on pipes has no screen: its output is never redrawn, only kept until its
  client acknowledges it, and the command is read no further while the log is full of what nobody has. A pipes client
  that goes without a word leaves its session waiting 600 s for it to come back.
- **The network** (`net.rs`, its own tokio runtime): one iroh endpoint, a QUIC connection to each host, announcements as
  unidirectional streams, requests as bidirectional ones, routing through hops as datagrams.
- **`delish`**: each command one request to its own `delishd`; an attached session's terminal, with the pane drawn over
  it.
- **`delish-gui`**: a client like the CLI with a window: hosts and their sessions listed, sessions joined in panes. See
  [The GUI](#the-gui).

## The wire

One format everywhere: each message a u32 LE length and a postcard `Msg`, on the socket between a client and its
`delishd` and on a QUIC stream between `delishd`s. The server speaks first (`Hello`, with the protocol and version) on a
socket; on a QUIC stream the opener writes its request first, because a stream reaches the other end with its first
bytes, and `Hello` comes back after.

`PROTOCOL` goes up with any change to a message and is in the QUIC ALPN (`delish/<protocol>`, built from it), so
`delishd`s on different protocols never connect. A protocol change means every host upgrades together, so changes are
batched: protocol 11 brought the layout store, attaching a session by its sid, and hidden panes; 12 the layout edits
`Move` and `Reshape`; 13 the layout events an announcement carries; 14 `Show` gone, which tab is shown being each
window's own; 15 the system's mode (below) and names per host, the claims gone from announcements.

## The graph

How hosts are found, connected and routed is in the README ([The graph](../README.md#the-graph)). The design behind it:

- **Two ways to find hosts, for two kinds of node.** mDNS finds hosts on the same network; an address on a `hosts` line
  makes that host an anchor, so a node off the network (a laptop over a VPN) reaches one host and, through announcements
  and routes, every other. An anchor is a fallback: its name is looked up only while its host is neither connected nor
  heard by mDNS, so one `hosts` serves machines that travel and machines that do not, at no cost to the latter.
- **Announcements are signed** by their origin, so a hop cannot forge another host's sessions or neighbors.
- **Routing** sends datagrams through at most 8 hops, cut into pieces where a hop's datagrams are smaller and put back
  together only at the far end.
- **Names are a host's own.** A session's name is unique on its host, as a layout's, which its hub enforces under one
  lock; a bare name on two hosts is refused with both, to be said by host. A split graph has nothing to settle when it
  heals. An unnamed session gets a dish no host listed, so two opening at once may share one. Names were graph-wide
  claims to protocol 14, each open waiting 300 ms for objections and the later of two renamed `-2` when a split healed:
  a session renamed under its user, to save a host qualifier that tells them apart anyway.

## Sessions

- **Input belongs to the program that asked.** What delish takes for itself (Shift+PageUp and PageDown, the wheel,
  selecting) is decided in the hub, where the program's state is known, never in a client: a program that asked for the
  mouse or the alternate screen gets the input. So delish nests inside delish, zellij, tmux or nvim at any depth. The
  client only separates mouse reports from keys.
- **The session's emulator answers the program.** What the program asks its terminal is answered by the session's own
  screen and never passed to a client; what it tells its terminal (title, bell, clipboard, hyperlinks, cursor shape) is
  passed to every client. A pty session's command gets `TERM=xterm-256color` and `COLORTERM=truecolor`, whatever the
  client has.
- **The system's mode is the client's** (mode 2031), the one exception: a client's terminal reports its system's light
  or dark mode, not the theme it draws, as input (`CSI ? 997 ; 1|2 n`), which the hub takes out of the keys and keeps
  with the screen, so it is no message of its own; protocol 15 keeps a client from an older hub, whose program would get
  the reports as keys. The TUI client turns the reports on while it is attached and asks again on each attach; a GUI
  pane says its system's mode as it changes, whatever theme it draws for it, as a terminal does, so that each program
  picks its own theme for each mode. The screen answers `CSI ? 996 n` and tells a program that set `?2031` of each
  change; with clients on systems in two modes, the one that last said or typed wins, as the program follows the screen
  the user is at. alacritty has neither, so the hub's scan of the output reads `?2031` and `?996`, each applied in its
  place among the bytes, and fixes alacritty's DECRQM answer for 2031. A pipes session's input is never scanned.
- **Selection, scrollback and copy are the hub's.** A client forwards SGR mouse reports; the hub selects, scrolls and
  copies with OSC 52, which the client puts on its clipboard. Every client gets them without code of its own.
- **The smallest client's size** is the session's, as tmux does; `-s` (solo) settles it. A hidden client (a GUI pane in
  a tab not shown) is left out while any client is shown: it draws nothing, and its last size, kept from another layout
  of its window, would shrink the session for the windows showing it. A pane shown again sends its size before it says
  it is shown, so the session never takes the size it had there.
- **Prompt marks** come from delish's own hooks in the shells it starts (zsh through `ZDOTDIR`, pwsh after the profile;
  nushell marks itself), never from the user's dotfiles, so a terminal's own shell integration is never doubled.
- **Each session in a cgroup of its own** on Linux: started through `systemd-run --user --scope` under `delish.slice`
  when the user's manager makes scopes, so systemd-oomd, which kills a whole cgroup, kills the one session that ran the
  machine out of memory, not `delishd` and every other session. The scope's start confirms itself on fd 3, then execs
  the command in place only on delishd's go-ahead on fd 4, so a scope given up on never runs the command before it
  starts again without one: a command runs at most once. A scope that fails leaves the session in `delishd`'s cgroup and
  scopes off for five minutes; one only slow leaves out just its own session. A program that cannot run is not wrapped,
  so it still fails at its start.
- **A command is never killed once waited on**: its pid may be another process's.

## Resume

A client's stream to a session can be lost under it (a host asleep, a network change) while the session runs on. The
client keeps the output offset it has and the input it sent; on a new stream it resumes under the same client id, from
its output offset, and the session says how much input it has, so the client resends only the rest. Output is
acknowledged as it arrives; on pipes, where output is never redrawn, what is not acknowledged is kept for a resend. The
CLI and the GUI share this logic (`client::Incoming` and `client::Outgoing`). The user's view is in the README
([Resume](../README.md#resume)).

## Upgrades

`delishd` keeps running across an upgrade of its binary: it notices the new one (the path it started from, asked every
five minutes) and logs it once. A release restarts it only when `delishd` itself changed: `build.rs` hashes what it is
built from into a build id (`msg::DAEMON`), leaving out the client's own sources, and `delish status` exits 0 for the
same id. A module `delishd` starts to use must leave the client's list, which `tests/daemon_build.rs` enforces.

On macOS each upgrade is a new binary path, so the Local Network prompt comes back after every one; dialed hosts come
back without a restart once it is allowed.

## Logs

Logs are for finding out quickly why something went wrong, and never grow past two megabytes: a log past one megabyte
starts again with the last one kept as `.log.1`. Lines are written whole, one write each, with control characters
dropped so nothing a client names can forge a line.

- `delishd.log` says who did what: each acting request with who asked (the process chain that ran `delish`), where it
  was passed on to, what was opened, each client attaching, leaving or losing its stream, each session's end with its
  exit code, link changes, whether sessions get scopes. What only reads is not logged. A program is named, never its
  arguments.
- `delish-gui.log` is the GUI's: each pane's join and why one failed, a lost stream and each new reason a try to pick it
  up failed, how many tries and how much input was resent, leaving, each end, panics. Each line carries the window's
  pid. Commands, typed input and copied text are never on it, only their sizes.
- What a new feature changes (layouts included) is logged on the side that decides it.
- **Layout events reach every host's log.** A layout's owner logs each change with who made it: made, joined, left, each
  edit but a `Show` (which no window sends), renamed, closed. It keeps its last 32 such events, numbered, in its
  announcements, which every change sends already and every host floods on, so they cost no message of their own; a host
  logs each it has not yet, as `<owner>: <line>` at the event's own time. Each event is numbered in its owner's run
  (when that `delishd` started); a host keeps the run and number it logged last from each owner, and takes what an owner
  holds when first heard as seen, so its own restart logs nothing twice. Clocks never decide what is new: two hosts'
  differ, and one behind would have its events dropped. A join is logged by the layout's owner alone: an app retries one
  every 2 s while the owner is out of reach, which would fill its own host's log. Each host so holds the layouts' story
  locally, and the GUI's Log reads it there: asking each host for its log as the window opens was a wait on the slowest
  host, and on one not there at all. An event missed past the 32 is not logged.

## The GUI

- **Never waits on a host.** Every join runs on a background thread; each pane has a reading thread, which feeds the
  window through a channel, and a writing thread, which the window queues to. A resumed stream is handed to the writing
  thread, which sends the input the session lacks and the pane's current size before anything newer, so order holds and
  a resize during a reconnect is not lost.
- **A pane is a client** with its own id; leaving a pane leaves its session running.
- **A window holds layouts**, each in a tab of its own (`owner.rs`, `open.rs`): it joins each layout (named, else this
  machine's free one left last, else none: a layout made on every start piled up unasked; sessions named on the command
  line, or a pane asked for in a window with none, get a new one), a new one opening with a login shell here, since an
  empty layout is only a step more to take, and draws each view its owner sends, joining a pane for each leaf by sid and
  leaving panes no leaf has. Each open layout has an id of the window's own, never used again, so an answer for a layout
  the window has let go finds nothing and is dropped. The layouts not shown keep their panes, hidden, as panes in tabs
  not shown are, so they do not size their sessions. The same layout opened twice at once is kept once, by its lid. A
  pane it opens itself is joined first and its edit sent after, so the view adopts it by sid rather than joining twice.
  Edits wait on the owner; a drag shows its shares at once and sends them on drop. A lost owner leaves the last view up,
  edits refused, and is joined again every 2 s by its id (`LayoutJoin`'s `lid`, since protocol 14), so one renamed
  meanwhile is found and another that took its name is never joined; none with that id means the one lost is gone, and
  its tab goes. A session this window opened for a refused edit is closed. An app joined to a group that collapses into
  its last node follows that node.
- **Keys:** typed text goes through the system's input method (gpui's input handler), so an IME composes it at the
  cursor and what it commits is sent. A held key repeats its text itself, not through the input method, as a terminal
  must: macOS would offer accents in place of the repeats. A composition belongs to the focused pane only. Other keys
  are sent as a kitty keyboard terminal sends them, for the hub to fit to each program. On macOS keys with Cmd are the
  app's.
- **The side panel is two trees alike:** `layouts`, each open layout as its tree and each other one by its sids (the
  listing has no tree, and joining one to see it would count it as open in a window), then `sessions` by host. A group's
  row says `tabs` or `panes` and nothing else ("stacked" reads as windows in depth to a GUI user, and "side by side" was
  long; an arrow for the way panes go only confused): a group is the parts it holds, so it has no name of its own to
  show. A tab holding a group is named for its pane in focus, else the one it shows first; the tree's `Rename` of a node
  stays in the protocol, unused. Rows are the tree's order, depth first: a 2x2 grid reads top left, bottom left, top
  right, bottom right when split across first, as a drop on a row puts a node there in the tree. Sessions and panes are
  `name@host` there as on the tabs: a session's name is unique on its host only. A row's right click is the same menu as
  on the layout; on a layout not shown it shows that layout first, as the menus act on the layout shown. Renames are
  `delishd`'s `Rename` and `LayoutRename`, a layout's close its `LayoutClose`. A session is closed through a stream to
  it by sid, its pane's or one joined for the close at the largest size (the session is as small as its smallest
  client), never by `Close`'s name, which another host's session may share.
- **Words are delish's:** a pane, tab, group or layout is left (`Leave`), its sessions running on; a session is closed
  (`Close`), its programs ended. The menus never say "take out", "kill" or "session" where the row says which. Help
  lines are one short clause, with no comma or semicolon, and the same in the CLI, the pane and the GUI. Close means it
  ends, leave means it keeps running; no line says both.
- **Drops are edits:** a session dropped on a pane is a `Split` beside it on the side it was dropped near, or a `Tab` in
  the middle. A pane or group of the layout shown dropped anywhere in it is one `Move` (protocol 12), its node ids and
  so its panes kept. A tab dropped on a pane of its own (the only pane a layout of tabs shows) goes beside its tab
  group, so two tabs dragged down become two panes; once that was refused without a word, and which tab was dragged
  seemed to decide it. Anything else dropped on itself stays. Each drop and the move it made, or why none, is logged
  with the tree on one line, as is each edit `delishd` refuses. Beside another part of its own group, the way the group
  goes, it is reordered in place, the group and its shares kept: taken out first, a group of two would collapse and be
  made anew. A drag carries the open layout it came from; dropped in another, it is its sessions, joined. It was an add
  at the new place and a removal of the old once a view had it, by sid: a session in two panes made the count ambiguous
  and left doubles behind, and a group took a join per pane. A group from another layout puts its first session as a
  pane would go, and once a view has that pane (the newest on the session, as node ids only grow) the others in tabs
  after it, last first so they keep their order. A drop on a row of the tree goes before or after that row's node, the
  way its group goes (a part of a split, or a tab); on the root's row, first or last in it, so the tree top to bottom is
  the tabs left to right. A session joined before a tab goes after the tab before it, as `Tab` only opens after; before
  the first tab it goes after it. `Tab` at a tab group that is itself a tab goes beside it, not in it; only a group that
  is no tab takes it last. A tab dropped on another of its group takes its place. A group dropped on the top row's empty
  room is a new layout holding it (`LayoutNew` with a root), as it is; a layout dropped there is opened, and a layout's
  tab dropped on another moves there, an order of the window's own.
- **Arrange** is `Reshape`: a group made tabs, or panes across or down, its parts kept, and its shares kept from a split
  to a split; a pane's menu arranges the group it is in.
- **Sizes chosen** (`arrange.rs`): Auto is a `Sizes` edit for each split not already even, under what was right-clicked:
  a layout, a group, or for a pane the splits its height and width change. A pane's height or width is a share (1/2,
  2/3, 3/4) of its nearest split down or across, the other parts sharing the rest as they did. Each is greyed when the
  tree's shares say it is so already (within rounding), or when there is no such split: the shares are the owner's
  numbers, not pixels measured.
- **What the window says** (a join that failed, an edit refused, a layout's host lost and back, delishd out of reach and
  back, a session closed by another) is told once: it goes on the log, and with `log_alerts` on it pops up at the top
  right as gpui-component's notifications do, stacked, gone after 5 s. Off by default, since the log keeps it all and a
  pop-up over the terminal is in the way. A line under the layout was dropped: it took room, and once clicked away it
  was gone. Log in `☰` shows this machine's `delish-gui.log` and `delishd.log` (`logview.rs`) in a dialog like About:
  read off the main thread as it opens, merged by time, each time local (jiff, already in the build), each source shown
  or not, searched by every word typed, case let go, each line's lower case made once; the last 1000 lines found are
  drawn, so 4 MB of logs never makes a frame of 40,000 rows.
- **Menus and dialogs** are gpui-component's. The window has no menu bar: `☰` holds what has no place to right-click
  (the theme, its two colors, the font, the panel's side, the log and its alerts, About), and a right click holds the
  rest: a new layout on the `layouts` heading, new shells on `sessions`, on a host, on an open layout's row and on an
  empty layout's room, which has no pane to ask; with no layout open, that room has New layout. The room says nothing,
  joining or empty: a hint sitting there is noise once known, and what went wrong is told. There is no `+`: a second way
  to the same thing. Only a close asks first; a leave loses nothing, so it does not. A close's dialog is its title
  alone, a guard against a slip: the user knows what close does after once, and being told each time is noise. macOS
  keeps its own bar, with Quit. Keys stay the window's own, caught before the pane. No tooltip is drawn while a menu is
  open (gpui draws tooltips above everything): a menu's builder marks it open until it is dismissed.
- **Keys** (`keys.rs`) are caught before the pane: ghostty's defaults, as the terminals beside it are, with Windows
  Terminal's Ctrl+Alt and a digit for a tab by number (Alt and a digit is a shell's, as Ctrl+Shift+arrows are). Focus
  goes by direction, to the pane whose side faces the focused one and shares most of its span, as both terminals do, not
  round a list. Each is a name in `gui.toml`'s `[keys]`, so one is moved or turned off without a build, and the menu's
  writes keep that table. Ctrl+Alt that types a character is AltGr, as Windows reports it, and is the pane's, as Windows
  Terminal has it. Copy is the hub's (OSC 52), so only paste is the window's, and only into a pane that has the keys.
  Keys reach only what has focus, and a pane in a tab not shown is not drawn, so a view that hides the focused pane
  gives focus to the pane shown in its place: the shown tab's in the same group, else the first shown. One that takes it
  out gives focus to the first pane shown in the nearest group still holding where it was, not the layout's first.
- **Which tab each group shows is the window's, as its focus is.** A layout is shared by every window on it to be worked
  in, so one host types in one tab while another types in another; a switch shown in every window took that away, and
  protocol 14 dropped `Show`. A window keeps the tab it shows in each group, by id and place, over each view; a tab gone
  gives way to the one in its place, as the owner's own does. What its own edits put in or moved it shows in the view
  that edit made, and gives it focus when its tab hides the focused pane: each view counts the app's edits the owner has
  taken (`Layout`'s `done`, since protocol 14), so another window's edit made at the same time is never taken for its
  own, and an edit that changed nothing is let go with its view. A group new to the window shows the tab holding a pane
  it showed, as when a tab is put beside a pane, else the owner's `active`, which is now only where a window new to a
  group starts. What each group shows is kept on the machine (`gui-tabs.toml`) as a window lets the layout go, closes or
  quits, not on each switch: the window that lets it go last decides what the next to open it shows; a layout closed is
  let go from it. Nothing caps the file, yet it holds only layouts that are: at each write an entry goes once its host
  is listed without it by a listing asked for two minutes or more after the entry was kept (a window's listing can be
  older than another window's entry, and a layout new on another host reaches it with that host's next announcement), or
  is neither listed nor in the hosts file (removed from the mesh). A host in the hosts file but out of reach keeps its
  entries until it is listed again; a host with no sessions or layouts left counts as listed. A hosts file that cannot
  be read takes no entry out. A pane given focus, or moved with focus, shows its tabs.
- **Each level is marked its own way:** the layout shown in bold, the tab shown in the background of what it holds, the
  focused pane by its title in the accent color, on its bar or its tab alike. One mark for all three (a raised
  background on a pane's bar, or on its tab when it is one) left a user working out whether a tab or a pane was meant.
- **The title bar is the window's** (as browsers draw theirs): the system's bar held only a title, a row of nothing. The
  top row is the side panel's buttons, the layouts' tabs, empty room that moves the window, and gpui-component's window
  buttons, Windows hit-testing them (`WindowControlArea`), Linux drawing client-side decorations, macOS keeping its
  traffic lights over the row's start. With the panel on the right its buttons sit before the window's, reversed, the
  toggle nearer the panel.
- **The look** (`look.rs`): a theme colors the window, gpui-component's theme and the terminal's sixteen colors alike. A
  dark color and a light one are chosen, each from every color, and the theme (`theme`: system, dark or light) draws one
  of them or follows the system's (gpui's window appearance, watched), as browsers and editors do. A font is one of this
  machine's families whose `i` and `M` are as wide, found off the main thread once the window is up, as gpui panics on a
  family it cannot find. A size is in points, as other terminals take it (96 pixels to the inch but on macOS), so one
  dotfile sizes every terminal alike. The settings are a TOML table in `~/.delish/gui.toml`, a dotfile wut-config may
  own, TOML so that an editor and wut-config know its format (delish's own `hosts` stays lines, written only by delish):
  the window reads it again when its time changes, polled every 2 s (no watcher crate), and a write of its own reads
  back as what it has. What the window remembers rather than is told, its place, size and maximized state and the side
  panel's width, is `~/.delish/gui-state.toml`, so a drag never rewrites the dotfile. The place is kept when the window
  closes or the app quits, not on every move, so a crash, a forced quit or a Linux logout (which ends the window without
  asking it to close) leaves the one before; the window follows its place in memory as it moves, so one closed maximized
  or full screen keeps the place it had before, and full screen keeps the maximized state it came from (a frame of
  macOS's zoom animation can be the place followed last). It is kept with the display's uuid, since gpui places a window
  against the display it opens on. A place partly off its display is moved wholly onto it; one on a display that is
  gone, or larger than its display now, is let go for the center of that display (or the primary one), at the largest of
  1920x1080, 1600x900 and 1280x720 within 80% of it. A double click on the panel's edge forgets its width. A family
  missing on this machine falls back to the first known.
- **The icon** (`gui/assets`, drawn as `icon.svg`): resource 1 of the Windows program, which gpui loads for its windows;
  X11's window icon; on Linux written with a desktop entry to `~/.local/share` for Wayland, which finds a window's icon
  only by its app id; on macOS given to the Dock at start (`setApplicationIconImage`), as a program run bare has none
  there. Finder and Launchpad show only an app bundle's.
- **Started from a terminal** on Unix, it runs itself again with `--foreground` in a session of its own (`setsid`), its
  stdin null, its stdout a pipe it says `ready` on a second after its first frame (a GPU that cannot draw fails as
  frames are presented, after they are drawn: Venus aborted just after a second frame's signal) and its stderr appended
  to `delish-gui.err`, a file of its own since the log is renamed as it rotates, under any process holding it open; the
  terminal waits for `ready` or the pipe's end, at most 10 s, and a window gone first says how it ended and exits 1. So
  the terminal is free, as a Windows program's is, and a closed terminal's hangup never reaches it. With no terminal on
  stdin, as from a desktop entry or over delish, it runs in place. Zed's CLI does the same, with the same flag to stay.
- **Drawing:** an alacritty_terminal grid per pane, fed the hub's frames, painted cell by cell; the session's screen is
  the hub's, the pane's grid only mirrors it.
- **Stack** (decided 2026-12-16): Rust in delish's workspace, gpui 0.3 with gpui-kit, alacritty_terminal as the hub has.
  Tauri with xterm.js (WebKitGTK slow on Linux) and libghostty-vt (young bindings) were the alternatives.
- **No crate of its own** (decided 2026-12-30): the wire messages and the client's session logic are delish's protocol,
  and gpui terminal views are already published (gpui-terminal, gpui_xterm, bezel-terminal, boltz-terminal,
  ely-terminal, gpui-rio, gpui-libghostty). None fits in place of ours: each is on another gpui than gpui-kit's 0.3 or
  brings its own PTY or component framework, where a pane's bytes come from the hub, and none is widely used. The one to
  look at again is gpui-libghostty, as the grid under the pane in place of alacritty_terminal, once it is cross-platform
  and stable.
- **Released with delish** (decided 2026-12-30, after it was built natively on each host while it was tested): in each
  archive beside `delish` and `delishd`, at the workspace's one version. Each target's job builds it on its own runner;
  on Linux it links glibc and the desktop's X and keyboard libraries, so it is built for the gnu target where the CLI is
  static musl, on Ubuntu 24.04 for a glibc baseline of 2.39 (Debian 13, Rocky Linux 10), and the job checks it links
  nothing else.

## Limits

- Windows code is checked by CI only: `ring` compiles C, which cannot target Windows from Linux without Microsoft's SDK.
- macOS has no per-process-tree memory cap and no cgroups: sessions there share `delishd`'s fate.
- A `delishd` killed outright says nothing; its clients wait to resume.
- The terminal a CLI client runs in must have the kitty keyboard protocol.

## Dropped

- **Tabs in the TUI client** (built, dropped 2026-12-16): it put delish in zellij's and tmux's category, and terminals'
  keys and splits fought it. Layout moved to the GUI.
- **Notifications for sessions nobody is attached to**: nobody attached means nobody watching; notifications reach
  attached clients only.
- **Size reports in the input stream (mode 2048)**: Windows Terminal lacks it, and delish gets size changes another way.
- **Shell marks from dotfiles**: they doubled the marks terminals inject themselves; delish's own hooks replaced them.
- **Separate open/attach/detach verbs**: one set, join, leave and close, in the CLI and the pane alike.
- **Building for size (`opt-level = "z"`)** (dropped 2026-12-28): against `3`, both with fat LTO, it moved 12 MB/s of
  output through a pane to 25, and the GUI's terminal parsed 58 MB/s to 100, for `delishd` at 6 MB to 9 and `delish` at
  0.8 to 1. Thin LTO was as fast and larger.

## Layouts

A layout is the GUI's panes and tabs: a tree of splits (across or down, each part a share of 1000), tab groups and
panes, each pane a session (`layout.rs`, pure). Decided 2026-12-16, built in protocol 11; `Move` and `Reshape` in 12.

- **Owned, not synced.** A layout lives on one host's `delishd`, its owner, chosen as a session's host is, and apps join
  it from anywhere (`LayoutJoin`, passed on to the owner as a session's attach is). The owner applies each app's
  `LayoutEdit` in the order it comes and sends the tree to every app joined (`layouts.rs`), so there is no tree merging.
  An edit about a node that is gone does nothing, and only its app hears why (`Unedited`).
- **Names.** Ids are random and never change; a name is a label unique on its host only, so `work@stone` and
  `work@metal` are two layouts, and a name taken gets `-2`. Every node is named, unique among its siblings: a pane takes
  its session's name, and a group made by a split takes the name of the node it split, so a path to it still reaches
  both. A path joins part of the tree (`LayoutJoin`'s `path`); that app sees that part only, and is let go when it is
  taken out.
- **Leaves hold a session's sid and host key**, the name for show only, so a renamed session keeps its panes. An app
  attaches a pane by sid (`Attach`'s `sid`), routed to the session's host: session streams never go through the layout's
  owner, which carries only the tree.
- **A pane goes only when its session's host says the session ended**: its own hub for its own sessions, another host's
  announcement for the rest, and only after that host has once listed the session, since one just opened may not be
  listed yet, or has gone two more announcements and 90 seconds (monotonic, so a clock step cannot rush it) without
  listing it, so a session that ended before it was ever listed does not keep its pane for good. The owner's own hub is
  asked in place of an announcement: a session it had and has no more ended, and one it never had goes after the 90
  seconds alone. A host out of reach says nothing, so its panes stay.
- **Nothing closes by default.** An app leaving leaves the layout as it is, for anyone to join. `close --layout` removes
  it and tells every app joined; its sessions keep running, as closing a pane does.
- **A fork** is a new layout seeded with a copy of another's nodes (`LayoutNew`'s `root`), ids made anew, following the
  original no more. A move to another host is a fork and a close. The app forks an open layout from the window's view,
  which holds its own tabs, so a layout whose owner is out of reach can be carried on here by hand; one not open it
  joins for its tree and leaves, so only while its owner is in reach. Announcements carry no tree, so a layout no window
  here has open dies with its owner; who follows it is left to each window, as nothing links the fork to the first.
- **Hidden panes.** A pane in a tab not shown says so (`Hidden`); its hub sends it no frames, only one `Activity` on the
  first output since, and draws it whole when it is shown again.
- **Listed** in announcements (name, owner, apps joined, tab groups, the panes' sids), so `delish list` shows each
  session's layouts and a table of layouts on every host. Layouts live in `delishd`'s memory, as sessions do: a stopped
  `delishd` takes its layouts with it.

## Where it is going

### Layouts, later

- If far hosts feel slow: apply edits at once and correct, rather than waiting a round trip to the owner.

### Not started

- Images (kitty graphics, sixel) through the session's screen: large, and wants a real use first.

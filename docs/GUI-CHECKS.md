# delish-gui: checks by hand

What `gui/src/e2e.rs` cannot see. The end to end tests already cover, against a real `delishd`, the keys, the pane,
layout and `layouts` menus (New, Arrange, Rename, Fork, Leave, Close with its confirm), drags, typing into a shell, the
settings menu writing `gui.toml`, each window's own tabs, and Fork from a tab and from a row. Run these once a release
is on every host, on each OS and desktop: Linux on Wayland and X11, macOS, Windows on x86_64 and arm64.

A failure is worth a line from `~/.delish/delish-gui.log` and the owner's `~/.delish/delishd.log` near the time.

| #   | Do                                                                                   | Expect                                                                                                    |
| --- | ------------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------- |
| M1  | Use it for a while: themes, fonts, the side panel both sides, menus, drags           | It looks right and nothing jumps, flickers or lags                                                        |
| M2  | Type with an input method (compose, dead keys, CJK) and hold a key (on macOS: a, e)  | Compositions land in the focused pane; a held key repeats, no accent popup                                |
| M3  | Theme System, then flip the system between dark and light                            | The window follows at once                                                                                |
| M4  | Move the window to another display, change scaling, maximize, quit and start again   | Sharp at each scale; it comes back where it was, maximized if it was                                      |
| M5  | Look at the taskbar, dock and Alt+Tab, and start it from the launcher (X11 on Linux) | The delish icon everywhere, one entry per window                                                          |
| M6  | A pane on another host, then drop the network or sleep the laptop for a few minutes  | The pane says it is lost, then picks its session up again with nothing missing                            |
| M7  | Open the same layout from two hosts' windows and change it in one                    | The other shows the change within a moment                                                                |
| M8  | In that layout, switch tabs and focus in one window                                  | The other window keeps its own tabs and focus                                                             |
| M9  | Stop the layout's host's network, then Fork the layout from its tab                  | Its tab keeps the last view; the fork opens here with the same panes and the tabs shown                   |
| M10 | Leave a layout, then Fork it from its row in the side panel                          | The fork opens with its sessions; the first stays listed, nobody joined                                   |
| M11 | Stop a host for good                                                                 | Its row in `sessions` is greyed and says out of reach; its sessions and layouts go                        |
| M12 | Look at a window with two layouts, nested tab groups and a focused pane              | The layout shown in bold, the tab shown in its content's background, the pane's title in the accent color |

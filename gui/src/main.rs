//! delish's GUI: every session in the graph in a list, and the ones joined here in panes side by side.
#![windows_subsystem = "windows"]

mod link;
mod log;
mod terminal;

use std::time::Duration;

use delish::msg::Size;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::*;

use link::Target;
use log::log;
use terminal::TerminalView;

/// a session as the list shows it
#[derive(Clone)]
struct Listed {
    name: String,
    host: String,
    command: String,
}

struct Workspace {
    listed: Vec<Listed>,
    hosts: Vec<String>,
    panes: Vec<Entity<TerminalView>>,
    /// why the last join failed
    said: Option<String>,
    /// why the sessions cannot be listed, until they can
    unlisted: Option<String>,
}

impl Workspace {
    fn new(cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                let got = cx.background_executor().spawn(async { link::list() }).await;
                if this.update(cx, |w, cx| w.listed(got, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        })
        .detach();
        Workspace {
            listed: Vec::new(),
            hosts: Vec::new(),
            panes: Vec::new(),
            said: None,
            unlisted: None,
        }
    }

    fn listed(&mut self, got: std::io::Result<link::Graph>, cx: &mut Context<Self>) {
        let why = got.as_ref().err().map(|e| format!("no delishd here: {e}"));
        if why != self.unlisted {
            log(why.as_deref().unwrap_or("delishd lists the sessions again"));
            self.unlisted = why;
        }
        if let Ok(link::Graph {
            entries,
            names,
            here,
        }) = got
        {
            let host_of = |k: &delish::msg::Key| {
                names
                    .iter()
                    .find(|(n, _)| n == k)
                    .map_or_else(|| here.clone(), |(_, s)| s.clone())
            };
            let mut l: Vec<Listed> = entries
                .iter()
                .filter(|e| !e.pipes)
                .map(|e| Listed {
                    name: e.name.clone(),
                    host: host_of(&e.host),
                    command: e.command.clone(),
                })
                .collect();
            l.sort_by(|a, b| (&a.host, &a.name).cmp(&(&b.host, &b.name)));
            // a host the listing names but `hosts` does not, by a part of its key, still has its sessions shown
            let mut hosts: Vec<String> =
                delish::keys::hosts().into_iter().map(|h| h.name).collect();
            hosts.extend(l.iter().map(|s| s.host.clone()));
            hosts.push(here);
            hosts.sort();
            hosts.dedup();
            self.listed = l;
            self.hosts = hosts;
        }
        cx.notify();
    }

    /// joined on another thread, as the answer may come from another host: the window goes on meanwhile
    fn join(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let size = Size { rows: 24, cols: 80 };
        cx.spawn_in(window, async move |this, cx| {
            let got = cx
                .background_executor()
                .spawn(async move { link::join(target, size) })
                .await;
            let _ = this.update_in(cx, |w, window, cx| w.joined(got, size, window, cx));
        })
        .detach();
    }

    fn joined(
        &mut self,
        got: Result<link::Joined, String>,
        size: Size,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match got {
            Ok(joined) => {
                let pane = cx.new(|cx| TerminalView::new(joined, size, cx));
                cx.observe(&pane, |_, _, cx| cx.notify()).detach();
                let focus = pane.read(cx).focus_handle().clone();
                window.focus(&focus, cx);
                self.panes.push(pane);
                self.said = None;
            }
            Err(e) => self.said = Some(e),
        }
        cx.notify();
    }

    fn close_pane(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.panes.len() {
            let pane = self.panes.remove(i);
            pane.update(cx, |p, _| {
                log(&format!("{}@{}: pane closed", p.name, p.host));
                p.leave()
            });
            cx.notify();
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("sessions")
            .flex()
            .flex_col()
            .w(px(240.))
            .h_full()
            .overflow_y_scroll()
            .bg(rgb(0x151617))
            .text_color(rgb(0xc5c8c6))
            .text_sm()
            .p_2()
            .gap_1();
        for host in self.hosts.clone() {
            let h = host.clone();
            list = list.child(
                div()
                    .flex()
                    .justify_between()
                    .mt_2()
                    .text_color(rgb(0x81a2be))
                    .child(host.clone())
                    .child(
                        div()
                            .id(SharedString::from(format!("new-{host}")))
                            .px_1()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0x2a2c2e)))
                            .child("+")
                            .on_click(cx.listener(move |w, _, window, cx| {
                                w.join(
                                    Target::New {
                                        host: Some(h.clone()),
                                    },
                                    window,
                                    cx,
                                )
                            })),
                    ),
            );
            for s in self.listed.iter().filter(|s| s.host == host).cloned() {
                let (name, at) = (s.name.clone(), s.host.clone());
                list = list.child(
                    div()
                        .id(SharedString::from(format!("{}@{}", s.name, s.host)))
                        .pl_3()
                        .cursor_pointer()
                        .hover(|st| st.bg(rgb(0x2a2c2e)))
                        .child(div().child(s.name.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x707880))
                                .child(s.command.clone()),
                        )
                        .on_click(cx.listener(move |w, _, window, cx| {
                            let target = Target::Name {
                                name: name.clone(),
                                host: Some(at.clone()),
                            };
                            w.join(target, window, cx)
                        })),
                );
            }
        }
        for said in self.unlisted.iter().chain(&self.said) {
            list = list.child(div().mt_4().text_color(rgb(0xcc6666)).child(said.clone()));
        }
        let panes = if self.panes.is_empty() {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(0x707880))
                .child("choose a session, or + for a new one")
                .into_any_element()
        } else {
            let mut group = h_resizable("panes");
            for (i, pane) in self.panes.iter().enumerate() {
                let p = pane.read(cx);
                let title = format!("{}@{}", p.name, p.host);
                group = group.child(
                    resizable_panel().child(
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .px_2()
                                    .bg(rgb(0x282a2e))
                                    .text_color(rgb(0xc5c8c6))
                                    .text_sm()
                                    .child(title)
                                    .child(
                                        div()
                                            .id(("leave", i))
                                            .px_1()
                                            .cursor_pointer()
                                            .hover(|s| s.bg(rgb(0x3a3c3e)))
                                            .child("×")
                                            .on_click(
                                                cx.listener(move |w, _, _, cx| w.close_pane(i, cx)),
                                            ),
                                    ),
                            )
                            .child(div().flex_1().min_h_0().child(pane.clone())),
                    ),
                );
            }
            group.into_any_element()
        };
        div()
            .size_full()
            .flex()
            .bg(rgb(0x1d1f21))
            .child(list)
            .child(div().flex_1().h_full().child(panes))
    }
}

/// `[name][@host]...`, each joined in a pane; `-- command...` after the last opens it running the command, its words
/// joined with spaces as `delish join` joins them. Names and hosts are held to what `delish` holds them to
fn targets(args: Vec<String>) -> Result<Vec<Target>, String> {
    let mut out = Vec::new();
    let mut words = args.into_iter().peekable();
    while let Some(arg) = words.next() {
        let delish::cli::Target { name, host } = delish::cli::target(&arg)?;
        if words.peek().is_some_and(|w| w == "--") {
            words.next();
            let command = words.by_ref().collect::<Vec<_>>().join(" ");
            out.push(Target::Run {
                name,
                host,
                command,
            });
            continue;
        }
        out.push(match name {
            Some(name) => Target::Name { name, host },
            None => Target::New { host },
        });
    }
    Ok(out)
}

fn main() {
    log::start();
    gpui_kit::application().run(|cx| {
        gpui_kit::init(cx);
        let bounds = Bounds::centered(None, size(px(1200.), px(760.)), cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("delish".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            cx,
            |window, cx| {
                cx.new(|cx| {
                    let mut w = Workspace::new(cx);
                    match targets(std::env::args().skip(1).collect()) {
                        Ok(all) => all.into_iter().for_each(|t| w.join(t, window, cx)),
                        Err(why) => {
                            log(&format!("the command line: {why}"));
                            w.said = Some(why);
                        }
                    }
                    w
                })
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::{Target, targets};

    fn shown(args: &[&str]) -> Vec<String> {
        targets(args.iter().map(|a| a.to_string()).collect())
            .unwrap()
            .into_iter()
            .map(|t| match t {
                Target::Name { name, host } => format!("name {name} {host:?}"),
                Target::New { host } => format!("new {host:?}"),
                Target::Run {
                    name,
                    host,
                    command,
                } => format!("run {name:?} {host:?} {command}"),
            })
            .collect()
    }

    #[test]
    fn names_and_hosts_are_each_a_pane() {
        assert_eq!(
            shown(&["gumbo", "@felt", "okra@glass"]),
            [
                "name gumbo None",
                "new Some(\"felt\")",
                "name okra Some(\"glass\")"
            ]
        );
    }

    #[test]
    fn a_name_or_host_delish_would_refuse_is_refused_with_its_reason() {
        for bad in ["@", "-x", "a@b@c", "gumbo@"] {
            let why = targets(vec![bad.into()]).err();
            assert!(why.is_some_and(|w| w.contains("is not a")), "{bad:?} taken");
        }
    }

    #[test]
    fn a_command_after_the_last_opening_is_run_there_its_words_joined() {
        assert_eq!(
            shown(&["gumbo", "@felt", "--", "make", "-j", "4"]),
            ["name gumbo None", "run None Some(\"felt\") make -j 4"]
        );
        assert_eq!(shown(&["b@m", "--"]), ["run Some(\"b\") Some(\"m\") "]);
    }

    #[test]
    fn no_arguments_open_nothing() {
        assert!(shown(&[]).is_empty());
    }
}

//! The window's layout, joined on its owner's `delishd` through this machine's: the owner's views heard on a thread of
//! their own, the window's edits sent back in order on another. A lost stream leaves the last view as it was.

use std::net::Shutdown;
use std::sync::mpsc::Sender;

use delish::layout::{Edit, Lid, Node};
use delish::msg::{self, Key, Msg};
use delish::sock;

use crate::log::log;

/// the layout a window asks for
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Want {
    Join {
        name: String,
        host: Option<String>,
    },
    /// a layout the window had, by its id, whatever it is called now
    Again {
        name: String,
        host: String,
        lid: Lid,
    },
    /// a new layout, named or given a dish's name, on a host or this machine, holding a fork's nodes or nothing
    New {
        name: Option<String>,
        host: Option<String>,
        root: Option<Node>,
    },
}

impl Want {
    fn request(self) -> Msg {
        match self {
            Want::Join { name, host } => Msg::LayoutJoin {
                name,
                host,
                path: Vec::new(),
                lid: None,
            },
            Want::Again { name, host, lid } => Msg::LayoutJoin {
                name,
                host: Some(host),
                path: Vec::new(),
                lid: Some(lid),
            },
            Want::New { name, host, root } => Msg::LayoutNew { name, host, root },
        }
    }
}

/// the layout as its owner sent it last
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub lid: Lid,
    pub name: String,
    pub host: String,
    /// its owner's
    pub key: Key,
    pub root: Option<Node>,
    /// how many of this window's edits the owner has taken
    pub done: u64,
}

pub enum Heard {
    View(View),
    /// an edit of this window's the owner could not make, and why
    /// an edit of this window's refused, and why
    Unedited(String, Edit),
    /// the layout was closed, by whom
    Closed(String),
    /// the stream to the owner is gone, and why
    Lost(String),
}

pub struct Held {
    edits: Sender<Edit>,
    pub heard: smol::channel::Receiver<Heard>,
}

impl Held {
    pub fn edit(&self, e: Edit) {
        let _ = self.edits.send(e);
    }
}

pub fn join(want: Want) -> Result<(View, Held), String> {
    let (done, asked) = match want {
        Want::Join { .. } => ("joined", "join"),
        Want::Again { .. } => ("joined again", "join"),
        Want::New { .. } => ("made", "making"),
    };
    let r = joining(want);
    match &r {
        Ok((v, _)) => log(&format!("layout {}@{} {done}", v.name, v.host)),
        Err(why) => log(&format!("a layout's {asked} failed: {why}")),
    }
    r
}

fn joining(want: Want) -> Result<(View, Held), String> {
    let mut stream = sock::connect().map_err(|e| format!("no delishd here: {e}"))?;
    msg::check_hello(msg::read(&mut stream).map_err(|e| e.to_string())?)?;
    msg::write(&mut stream, &want.request()).map_err(|e| e.to_string())?;
    let first = match msg::read(&mut stream).map_err(|e| e.to_string())? {
        Some(Msg::Layout {
            lid,
            name,
            host,
            key,
            root,
            done,
            ..
        }) => View {
            lid,
            name,
            host,
            key,
            root,
            done,
        },
        Some(Msg::Error(why) | Msg::Lost { why }) => return Err(why),
        Some(other) => return Err(format!("delishd answered with {other:?}")),
        None => return Err("delishd closed the stream".into()),
    };
    let mut reader = stream.try_clone().map_err(|e| e.to_string())?;
    let (tx, heard) = smol::channel::unbounded();
    std::thread::spawn(move || {
        let last = loop {
            let m = match msg::read(&mut reader) {
                Ok(Some(m)) => m,
                Ok(None) => break Heard::Lost("delishd closed the stream".into()),
                Err(e) => break Heard::Lost(e.to_string()),
            };
            let h = match m {
                Msg::Layout {
                    lid,
                    name,
                    host,
                    key,
                    root,
                    done,
                    ..
                } => Heard::View(View {
                    lid,
                    name,
                    host,
                    key,
                    root,
                    done,
                }),
                Msg::Unedited { why, edit } => Heard::Unedited(why, edit),
                Msg::Closed { by } => break Heard::Closed(by),
                Msg::Lost { why } => break Heard::Lost(why),
                other => {
                    log(&format!("the layout's owner sent {other:?}: not taken"));
                    continue;
                }
            };
            if tx.send_blocking(h).is_err() {
                return;
            }
        };
        let _ = tx.send_blocking(last);
    });
    let (edits, rx) = std::sync::mpsc::channel::<Edit>();
    std::thread::spawn(move || {
        for e in rx {
            if msg::write(&mut stream, &Msg::LayoutEdit(e)).is_err() {
                break;
            }
        }
        // the window let the layout go: so does the stream, and the reading thread with it
        let _ = stream.shutdown(Shutdown::Both);
    });
    Ok((first, Held { edits, heard }))
}

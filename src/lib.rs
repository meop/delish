//! Run a command inside the user's desktop session from somewhere that is not, like an ssh login, with a real
//! terminal streamed between the two. `delishd` runs in the session; `delish` is the client. Servers on different
//! hosts link to each other directly, each proving its key.

pub mod cli;
pub mod client;
pub mod cmdline;
pub mod directory;
pub mod draw;
pub mod hub;
pub mod keyboard;
pub mod keys;
pub mod lan;
pub mod layout;
pub mod layouts;
pub mod manage;
pub mod menu;
pub mod msg;
pub mod names;
pub mod net;
pub mod peer;
pub mod pty;
pub mod route;
pub mod server;
pub mod session;
pub mod shell;
pub mod sock;
pub mod term;
pub mod upgrade;

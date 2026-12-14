//! One command on its terminal.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::msg::{Size, Spawn};
use crate::pty;
use crate::shell;

/// what a session tells its sink: output as it comes, then the exit code, last
pub enum Event<'a> {
    Output { stderr: bool, bytes: &'a [u8] },
    Exit(i32),
}

/// where a session's events go. an error stops the reader that met it
pub type Sink = Arc<dyn Fn(Event) -> io::Result<()> + Send + Sync>;

pub struct Session {
    writer: Mutex<pty::Writer>,
    control: Arc<pty::Control>,
    ended: Arc<AtomicBool>,
    waiter: Mutex<Option<thread::JoinHandle<i32>>>,
    pub program: String,
}

/// what the log says a command is: its program, never its arguments, which can carry what is not the log's to keep
pub fn program(argv: &[String]) -> String {
    argv.first()
        .map(|p| {
            std::path::Path::new(p)
                .file_name()
                .map_or(p.clone(), |n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
}

impl Session {
    /// the command started, its output on its way to sink; an error is why it could not be run
    pub fn start(mut spawn: Spawn, sink: Sink) -> Result<Session, String> {
        if spawn.login {
            let login = shell::login(spawn.argv.first().map(String::as_str), !spawn.pipes())?;
            spawn.argv = login.argv.into_iter().chain(login.hooks).collect();
            spawn.env.extend(login.env);
        }
        let name = program(&spawn.argv);
        let (readers, writer, control) =
            pty::spawn(&spawn).map_err(|e| format!("could not run {:?}: {e}", spawn.argv[0]))?;
        let control = Arc::new(control);

        let (drained, read_done) = mpsc::channel::<()>();
        let outputs = readers.len();
        for mut reader in readers {
            let sink = sink.clone();
            let drained = drained.clone();
            let stderr = reader.stderr;
            thread::spawn(move || {
                let mut buf = [0u8; 16 * 1024];
                while let Ok(n) = reader.read(&mut buf) {
                    let bytes = &buf[..n];
                    if n == 0 || sink(Event::Output { stderr, bytes }).is_err() {
                        break;
                    }
                }
                let _ = drained.send(());
            });
        }

        let ended = Arc::new(AtomicBool::new(false));
        let waiter = {
            let (control, ended) = (control.clone(), ended.clone());
            thread::spawn(move || {
                let code = control.wait().unwrap_or(255);
                ended.store(true, Ordering::SeqCst);
                control.close();
                // a background process still holding the terminal would keep it open forever: the wait for it is
                // bounded, and then the readers stop, so the terminal closes under it as a closed window's does
                let until = Instant::now() + Duration::from_secs(2);
                for _ in 0..outputs {
                    let left = until.saturating_duration_since(Instant::now());
                    if read_done.recv_timeout(left).is_err() {
                        break;
                    }
                }
                control.stop();
                let _ = sink(Event::Exit(code));
                code
            })
        };
        Ok(Session {
            writer: Mutex::new(writer),
            control,
            ended,
            waiter: Mutex::new(Some(waiter)),
            program: name,
        })
    }

    pub fn input(&self, bytes: &[u8]) {
        let _ = self.writer.lock().unwrap().write_all(bytes);
    }

    pub fn eof(&self) {
        self.writer.lock().unwrap().close();
    }

    pub fn resize(&self, size: Size) {
        let _ = self.control.resize(size);
    }

    /// what a closed terminal does to the command, unless it has ended: its pid may be another process's by then
    pub fn hang_up(&self) {
        if !self.ended.load(Ordering::SeqCst) {
            self.control.kill();
        }
    }

    /// the directory the command, or what it runs in front, is in now; none where that cannot be told
    pub fn cwd(&self) -> Option<String> {
        self.control.cwd()
    }

    pub fn has_ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    /// the command's exit code, once it and its output are done
    pub fn wait(&self) -> i32 {
        match self.waiter.lock().unwrap().take() {
            Some(w) => w.join().unwrap_or(255),
            None => 255,
        }
    }
}

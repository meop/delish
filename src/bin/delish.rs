use delish::cli::{self, Command};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let escape = std::env::var("DELISH_ESCAPE").ok();
    let code = match cli::parse(&args, escape.as_deref()) {
        Err(e) => {
            eprintln!("{e}");
            2
        }
        Ok(Command::Version) => {
            println!("delish {}", delish::msg::VERSION);
            0
        }
        Ok(Command::Help) => {
            println!("{}", cli::USAGE);
            0
        }
        Ok(Command::Manage { command, args }) if !(command == "ping" && args.len() == 1) => {
            delish::manage::run(&command, &args)
        }
        Ok(command) => delish::client::run(command),
    };
    // the command's own code: unix keeps its low byte, windows all of it
    std::process::exit(code)
}

//! XIO: 터미널에서 바로 쓰는 포너블용 입출력 확장 래퍼.

mod app;
mod chain;
mod command;
mod complete;
mod coredump;
mod direct;
mod editor;
mod expr;
mod files;
mod guest;
mod help;
mod highlight;
mod history;
mod keys;
mod menu;
mod process;
mod remote;
mod screen;
mod socket;
mod style;
mod sys;
mod target;
mod text;
mod variables;
mod view;

use std::io::IsTerminal;
use std::process::ExitCode;

use process::Binary;
use remote::Server;
use target::Target;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let target = match args.next() {
        None => None,
        Some(first) => match first.to_str() {
            Some("-h" | "--help") => {
                println!("{}\n\nType help inside xio for the commands.", help::USAGE);
                return ExitCode::SUCCESS;
            }
            Some("-V" | "--version") => {
                println!("xio {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            Some("-r" | "--remote") => {
                let args: Vec<_> = args.map(|arg| arg.to_string_lossy().into_owned()).collect();
                let [host, port] = &args[..] else {
                    return fail(&format!(
                        "Error: -r needs a host and a port\n{}",
                        help::USAGE
                    ));
                };
                match Server::parse(host, port) {
                    Ok(server) => Some(Target::Server(server)),
                    Err(message) => return fail(&format!("Error: {message}")),
                }
            }
            Some(option) if option.starts_with('-') => {
                return fail(&format!("Error: unknown option {option}\n{}", help::USAGE));
            }
            _ => match Binary::resolve(first, args.collect()) {
                Ok(binary) => Some(Target::Binary(binary)),
                Err(message) => return fail(&format!("Error: {message}")),
            },
        },
    };
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return fail("Error: xio needs a terminal for input and output");
    }
    if let Some(origin) = guest::origin() {
        return fail(&help::already_inside(origin, target.as_ref()));
    }
    match app::run(target) {
        Ok(code) => ExitCode::from(code),
        Err(error) => fail(&format!("Error: {error}")),
    }
}

fn fail(message: &str) -> ExitCode {
    eprintln!("{message}");
    ExitCode::from(2)
}

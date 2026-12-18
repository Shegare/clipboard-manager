use std::env;
use std::error::Error;
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{self, ExitCode, Stdio};

mod clipboard;
mod config;
mod history;
mod ipc;
mod locale;
mod storage;
mod tray;
mod ui;

use config::Config;
use ipc::{Command, Endpoint};

const USAGE: &str = "Usage: clipboard-manager [show|toggle|daemon|hide|quit]";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("clipboard-manager: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let args = env::args_os().skip(1);
    if args.len() > 1 {
        return Err(USAGE.into());
    }
    let command = match args.last().as_deref() {
        None => Some(Command::Show),
        Some(value) if value == "show" => Some(Command::Show),
        Some(value) if value == "toggle" => Some(Command::Toggle),
        Some(value) if value == "daemon" => Some(Command::Daemon),
        Some(value) if value == "hide" => Some(Command::Hide),
        Some(value) if value == "quit" => Some(Command::Quit),
        Some(value) if value == "--serve" => None,
        _ => return Err(USAGE.into()),
    };

    let config = Config::load();
    let endpoint = Endpoint::from_environment(config.dev)?;
    let Some(command) = command else {
        if let Some(lock) = endpoint.try_lock()? {
            ui::run(endpoint.listen(lock)?, false, config)?;
        }
        return Ok(());
    };
    let Some(lock) = endpoint.route(command)? else {
        return Ok(());
    };
    match command {
        Command::Show | Command::Toggle => ui::run(endpoint.listen(lock)?, true, config)?,
        Command::Daemon => {
            drop(lock);
            start_daemon(&endpoint)?;
        }
        Command::Hide | Command::Quit => {}
    }
    Ok(())
}

fn start_daemon(endpoint: &Endpoint) -> io::Result<()> {
    let mut child = process::Command::new(env::current_exe()?)
        .arg("--serve")
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    endpoint.wait_for_daemon(|| {
        if let Some(status) = child.try_wait()?
            && !status.success()
        {
            return Err(io::Error::other(format!(
                "Failed to start the background process ({status})"
            )));
        }
        Ok(())
    })
}

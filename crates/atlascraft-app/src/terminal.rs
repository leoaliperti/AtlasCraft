//! Runs a command in a terminal window that the user sees and types into. The app reads nothing
//! from it, so a sign-in stays between the user and the CLI.

use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;
use std::thread;

use atlascraft_chat::CommandLine;

/// The terminals tried in order, each with the flag after which it takes the command to run.
const TERMINALS: [(&str, &str); 5] = [
    ("x-terminal-emulator", "-e"),
    ("gnome-terminal", "--"),
    ("konsole", "-e"),
    ("xfce4-terminal", "-x"),
    ("xterm", "-e"),
];

/// Why no terminal could be opened.
pub enum Failure {
    /// None of the known terminal programs is installed.
    NoTerminal,
    Start(std::io::Error),
}

/// Opens `command` in the first terminal found. `failed` is called from another thread if that
/// terminal ends with an error.
pub fn open(
    command: &CommandLine,
    folder: &Path,
    failed: impl FnOnce(String) + Send + 'static,
) -> Result<(), Failure> {
    for (terminal, flag) in TERMINALS {
        let spawned = Command::new(terminal)
            .arg(flag)
            .arg(&command.program)
            .args(&command.args)
            .current_dir(folder)
            .spawn();
        match spawned {
            Ok(mut child) => {
                thread::spawn(move || match child.wait() {
                    Ok(status) if status.success() => {}
                    Ok(status) => failed(format!("{terminal}: {status}")),
                    Err(error) => failed(format!("{terminal}: {error}")),
                });
                return Ok(());
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(Failure::Start(error)),
        }
    }
    Err(Failure::NoTerminal)
}

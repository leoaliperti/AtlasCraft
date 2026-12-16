//! AtlasCraft desktop application.

mod app;
mod cli;
mod i18n;
mod shell;
mod view;

fn main() -> std::process::ExitCode {
    let result = cli::parse(std::env::args().skip(1)).and_then(|command| match command {
        cli::Command::Run(options) => app::run(options),
        cli::Command::Help => {
            println!("{}", cli::USAGE);
            Ok(())
        }
    });
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("atlascraft: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

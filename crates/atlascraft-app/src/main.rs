//! AtlasCraft desktop application.

mod agent_area;
mod agents;
mod app;
mod asset_panel;
mod brush;
mod brush_panel;
mod chat_panel;
mod cli;
mod export;
mod files;
mod i18n;
mod kit;
mod look;
mod nature;
mod place;
mod plan;
mod player_view;
mod reshape;
mod selection_bar;
mod session;
mod shell;
mod terminal;
mod thumbnail;
mod view;
mod way;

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

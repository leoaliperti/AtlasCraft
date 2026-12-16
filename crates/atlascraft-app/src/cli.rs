//! Command line of the desktop application.

use std::path::PathBuf;

pub const USAGE: &str = "usage: atlascraft-app [--lang en|it] [--screenshot <file.png>] [--demo]";

#[derive(Debug, Default, PartialEq)]
pub struct Options {
    /// Save a picture of the window to this file once it has settled, then exit.
    pub screenshot: Option<PathBuf>,
    /// Start with generated hills instead of an empty map.
    pub demo: bool,
    /// Interface language; the system language when absent.
    pub lang: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum Command {
    Run(Options),
    Help,
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{arg} needs a value\n{USAGE}"))
        };
        match arg.as_str() {
            "--screenshot" => options.screenshot = Some(value()?.into()),
            "--lang" => options.lang = Some(value()?),
            "--demo" => options.demo = true,
            "-h" | "--help" => return Ok(Command::Help),
            _ => return Err(format!("unknown argument {arg}\n{USAGE}")),
        }
    }
    Ok(Command::Run(options))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flag_without_its_value_is_an_error() {
        assert!(parse(["--screenshot".to_owned()]).is_err());
        assert!(parse(["--unknown".to_owned()]).is_err());
    }
}

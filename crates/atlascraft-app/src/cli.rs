//! Command line of the desktop application.

use std::path::PathBuf;

use crate::shell::{Opened, TOOLS, tool_key};

pub const USAGE: &str = "usage: atlascraft-app [<map.atlas>] [--lang en|it] [--tool <name>] [--screenshot <file.png>] [--demo]";

#[derive(Debug, Default, PartialEq)]
pub struct Options {
    /// Save a picture of the window to this file once it has settled, then exit.
    pub screenshot: Option<PathBuf>,
    pub opened: Opened,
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
            "--demo" => options.opened.demo = true,
            "--tool" => {
                let name = value()?;
                let names: Vec<_> = TOOLS.iter().map(tool_key).collect();
                if !names.contains(&name) {
                    let names = names.join(", ");
                    return Err(format!("unknown tool {name}; the tools are {names}"));
                }
                options.opened.tool = Some(name);
            }
            "-h" | "--help" => return Ok(Command::Help),
            _ if !arg.starts_with('-') && options.opened.file.is_none() => {
                options.opened.file = Some(arg.into());
            }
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
        assert!(parse(["--tool", "hammer"].map(str::to_owned)).is_err());
    }

    #[test]
    fn a_map_opens_with_the_tool_asked_for() {
        let args = ["hills.atlas", "--tool", "start-point"].map(str::to_owned);
        let Ok(Command::Run(options)) = parse(args) else {
            panic!("the arguments were refused");
        };
        assert_eq!(options.opened.file, Some("hills.atlas".into()));
        assert_eq!(options.opened.tool.as_deref(), Some("start-point"));
    }
}

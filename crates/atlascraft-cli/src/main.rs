//! AtlasCraft's command-line tool. See `atlascraft-cli --help`.

use std::process::ExitCode;

fn main() -> ExitCode {
    let code = atlascraft_cli::run(
        std::env::args_os(),
        std::io::stdin().lock(),
        std::io::stdout().lock(),
        std::io::stderr().lock(),
    );
    ExitCode::from(code)
}

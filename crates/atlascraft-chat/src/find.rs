//! Where an installed CLI is.

use std::env;
use std::path::PathBuf;

/// `name` in the folders of `PATH`, else where the native and local installers put it. A
/// desktop app often starts with a shorter `PATH` than a terminal.
pub(crate) fn program(name: &str) -> Option<PathBuf> {
    let file = format!("{name}{}", env::consts::EXE_SUFFIX);
    let path = env::var_os("PATH").unwrap_or_default();
    let home = env::home_dir();
    let installed = home.iter().flat_map(|home| {
        [
            home.join(".local/bin"),
            home.join(".claude/local"),
            home.join(".opencode/bin"),
        ]
    });
    env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .chain(installed)
        .map(|dir| dir.join(&file))
        .find(|candidate| candidate.is_file())
}

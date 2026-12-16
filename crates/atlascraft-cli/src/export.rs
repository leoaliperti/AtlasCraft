//! Writes an export of a map into a folder, within the roots.

use std::path::{Path, PathBuf};

use atlascraft_core::Document;
use atlascraft_export::{ExportError, Format, Options, Report};

use crate::files::{FileError, Files};

/// Exports `document` into `folder` and returns the folder written and what is in it.
pub(crate) fn to_folder(
    files: &Files,
    document: &Document,
    format: Format,
    folder: &Path,
    tile_size: Option<u32>,
    overwrite: bool,
) -> Result<(PathBuf, Report), ExportError<FileError>> {
    let folder = files
        .export_folder(folder, overwrite)
        .map_err(ExportError::Write)?;
    let mut options = Options::default();
    if let Some(tile_size) = tile_size {
        options.tile_size = tile_size;
    }
    let report = atlascraft_export::export(document, format, options, |name, bytes| {
        files.write(&folder.join(name), bytes)
    })?;
    Ok((folder, report))
}

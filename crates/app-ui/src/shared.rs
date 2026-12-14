//! State shared by all windows for the duration of one frame.

use app_io::Settings;
use std::path::PathBuf;

pub struct Shared<'a> {
    pub settings: &'a mut Settings,
    /// Windows to open after this frame; each entry is the files to show in it.
    pub spawn: &'a mut Vec<Vec<PathBuf>>,
    /// True once the app decided to exit; skips unsaved-changes checks.
    pub quitting: bool,
    /// Set by the root window when the user asked to quit.
    pub request_quit: bool,
    /// Paths protected from replacement. Includes clean peer tabs during Save As.
    pub dirty_paths: &'a [PathBuf],
    /// Estimated document footprint in the other windows, for admission checks.
    pub other_document_bytes: usize,
}

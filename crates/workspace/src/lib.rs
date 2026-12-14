//! Folder-level features, independent of any UI: directory listing, find / replace across files.

pub mod ignore;
pub mod search;
mod search_read;
pub mod tree;

pub use search::{replace_confirmed, replace_in_folder, search_folder, FileHits, Hit, ReplaceReport, SearchOptions};
pub use tree::{list_dir, list_dir_for_explorer, list_files_recursive, list_files_recursive_cancellable, Entry};

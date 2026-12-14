//! GUI-independent editing primitives: edits, history, search, documents.

pub mod buffer;
pub mod decoded;
pub mod diff;
pub mod document;
pub mod edit;
pub mod editing;
pub mod encoding;
pub mod history;
pub mod line_ending;
pub mod lines;
pub mod multi_cursor;
pub mod position;
pub mod search;
mod search_parallel;
pub mod smart;
pub mod snippet;
mod streaming;
pub mod words;

pub use buffer::{Buffer, BufferSink, DiffRange};
pub use decoded::{decode_text, DecodedText};
pub use document::Document;
pub use edit::Edit;
pub use editing::{Motion, Selection};
pub use encoding::{Decoded, TextEncoding};
pub use history::History;
pub use line_ending::LineEnding;
pub use position::{byte_to_char, char_to_byte, LineCol};
pub use search::{Haystack, Match, MatchCount, SearchError, SearchQuery, Searcher};

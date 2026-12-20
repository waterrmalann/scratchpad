//! Text editing engine: buffer, cursor, selection, history and Markdown decorations. Free of any UI framework.

mod buffer;
mod coords;
mod editor;
mod graphemes;
mod history;
pub mod markdown;
mod motion;
mod pairs;
pub mod replacements;
pub mod search;
pub mod segmentation;
mod selection;

pub use buffer::{Buffer, LineEnding, ReadText, TextChange, TextSnapshot};
pub use coords::{Bias, ByteOffset, Point, Utf16Offset};
pub use editor::Editor;
pub use history::UNDO_HISTORY_BUDGET_BYTES;
pub use motion::Motion;
pub use selection::{Goal, Selection};

//! 分层剪辑器的核心类型。纯数据：无 IO、无浮点、无随机数。

pub mod cost;
pub mod estimate;
pub mod id;
pub mod project;
pub mod tick;

pub use cost::Cost;
pub use estimate::{
    estimate_words, split_words, spoken_text, subtitle_lines, word_boundaries, word_spans,
    MAX_SUBTITLE_CHARS,
};
pub use id::*;
pub use project::*;
pub use tick::*;

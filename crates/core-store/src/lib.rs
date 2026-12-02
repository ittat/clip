//! 读写工程目录、校验引用、规范化输出。

pub mod canon;
mod load;
mod source;

pub use load::{load, LoadError, LoadErrors};
pub use source::{
    append_history, is_frozen_file, is_source_file, list_history, read_history, remove_history,
    remove_source, write_build, write_edited, write_generate_lock, write_history, write_source,
    write_tts_lock, SourceSet, SOLVER_LOCK, SOURCE_FILES,
};

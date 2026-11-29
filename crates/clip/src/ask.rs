//! AI 的提问：拿不准、或者要人来决定的事，AI 用 queue 工具的 `ask` 提问。
//!
//! 存在 `history/questions/<id>.json`：不是源文件，不改变工程版本，也不会让别人的提案过期。
//! 同一个作者问同一个问题（问题、选项、相关对象都相同）只记一次。

use std::path::Path;

use core_collab::Reject;
use core_store::{canon, list_history, read_history, remove_history, write_history};
use serde_json::{json, Value};

use crate::change::{io_err, rj};

fn file_of(hex: &str) -> String {
    format!("history/questions/q_ask_{hex}.json")
}

fn hex_of(id: &str) -> Option<&str> {
    id.strip_prefix("q:ask:")
        .filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub(crate) fn store_ask(
    dir: &Path,
    by: &str,
    question: &str,
    options: &[String],
    about: &[String],
) -> Result<Value, Reject> {
    let q = question.trim();
    if q.is_empty() {
        return Err(rj(
            "invalid",
            "问题不能为空",
            Some("ask 里写清楚要人决定什么"),
        ));
    }
    if options.len() > 10 {
        return Err(rj("invalid", "选项最多 10 个", None));
    }
    let key = json!({"by": by, "question": q, "options": options, "about": about});
    let hex = format!("{:012x}", canon::fnv1a64(key.to_string().as_bytes()) >> 16);
    let id = format!("q:ask:{hex}");
    let name = file_of(&hex);
    if read_history(dir, &name).map_err(io_err)?.is_some() {
        return Ok(json!({"status": "already_asked", "id": id}));
    }
    let rec = json!({
        "id": id,
        "by": by,
        "question": q,
        "options": options,
        "about": about,
        "status": "open",
    });
    let bytes = canon::to_bytes(&rec).map_err(io_err)?;
    write_history(dir, &name, &bytes).map_err(io_err)?;
    Ok(json!({"status": "asked", "id": id}))
}

pub(crate) fn list_questions(dir: &Path) -> Result<Vec<Value>, Reject> {
    let mut out = Vec::new();
    for stem in list_history(dir, "questions").map_err(io_err)? {
        let name = format!("history/questions/{stem}.json");
        if let Some(t) = read_history(dir, &name).map_err(io_err)? {
            out.push(serde_json::from_str(&t).map_err(|e| io_err(format!("{name}：{e}")))?);
        }
    }
    Ok(out)
}

/// 人回答完之后关掉问题（`clip queue <工程> close <ID>`）。
pub(crate) fn close_question(dir: &Path, id: &str) -> Result<(), Reject> {
    let hex = hex_of(id).ok_or_else(|| {
        rj(
            "invalid",
            format!("`{id}` 不是提问 ID（形如 q:ask:1a2b…）"),
            None,
        )
    })?;
    let name = file_of(hex);
    if read_history(dir, &name).map_err(io_err)?.is_none() {
        return Err(rj("invalid", format!("没有提问 {id}"), None));
    }
    remove_history(dir, &name).map_err(io_err)
}

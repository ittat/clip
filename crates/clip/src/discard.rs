//! `clip discard`（D101）：丢弃一条未锁定的 Generate 条目。
//!
//! D88 的残留——此前没有“取消 Generate / 丢弃条目”的正式命令，
//! 不要的条目只能留在 generators.yaml 里，它的占位卡永远拦 D27 出口。
//! 本命令是唯一的正式丢弃入口：
//!
//! - 条目 `status` 改 `discarded`（行保留，留审计痕迹，原则⑨——
//!   丢弃的事实本身也是记忆，不删行）；占位卡从 placeholders 表删除
//!   （D89 同款道理：旧占位卡留着会永远拦住 D27 出口）；
//! - 已锁定条目（`lock_ref` 非空）拒绝丢弃，退出 1（业务拒绝，
//!   与 D27 的 EXIT_CONFLICT 同款）：锁是“槽位用已锁定条目 X”这条事实的
//!   唯一主人（原则⑤），锁落了、引用可能已写进 content.yaml，
//!   丢弃锁等于删事实——要换画面先重新 Generate（新命中走 D89 取代）；
//! - 已是 `discarded` 的条目再次丢弃是幂等成功（不写盘）；
//! - `superseded` 的条目也可以丢弃（它已被取代，占位卡早删了，
//!   丢弃只是把状态记成最终态）；
//! - content.yaml 不动：未锁定条目的 `{gen:}` 引用从未写进槽位
//!   （D88 只在锁定成功时写），丢弃无引用可清；
//! - D89 的取代只针对活条目：discard 之后，同槽位再 Generate 时
//!   D89 不再把 `discarded` 条目重写成 `superseded`（终态不回写，
//!   见 core-collab 的取代循环）。
//!
//! 确定性（原则⑦）：只改 generators.yaml 一处；写盘走
//! `write_edited`，内容不变时不写（与 execute 同款幂等口径）。

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use core_store::write_edited;
use serde_json::json;

use super::{EXIT_CONFLICT, EXIT_FORMAT, EXIT_INTERNAL};

type YamlValue = serde_yaml_ng::Value;

fn yaml_key(k: &str) -> YamlValue {
    YamlValue::String(k.to_string())
}

fn get_str<'a>(m: &'a serde_yaml_ng::Mapping, key: &str) -> Option<&'a str> {
    m.get(yaml_key(key)).and_then(|v| v.as_str())
}

/// 丢弃的结果（纯函数部分，供单测）。
#[derive(Debug, PartialEq, Eq)]
pub enum DiscardOutcome {
    /// 本次改成了 discarded。
    Discarded,
    /// 本来就是 discarded，没改。
    AlreadyDiscarded,
}

/// 对 generators.yaml 文本执行一次丢弃（纯函数，不碰磁盘）。
/// 规则：条目不存在 → Err；已锁定（`lock_ref` 非空）→ Err；
/// 已是 `discarded` → AlreadyDiscarded；
/// 否则 status 改 `discarded`、删同 id 占位卡 → Discarded。
/// 返回新文本（未改动时返回原文本）。
pub fn discard_entry_text(text: &str, id: &str) -> Result<(String, DiscardOutcome), String> {
    let mut root: YamlValue =
        serde_yaml_ng::from_str(text).map_err(|e| format!("generators.yaml 解析失败：{e}"))?;
    let Some(root_map) = root.as_mapping_mut() else {
        return Err("generators.yaml 顶层不是映射".to_string());
    };
    let Some(gens) = root_map
        .get_mut(yaml_key("generators"))
        .and_then(|v| v.as_sequence_mut())
    else {
        return Err(format!("没有 id 为 {id} 的 generate 条目"));
    };
    let mut found = false;
    let mut already = false;
    for g in gens.iter_mut() {
        let Some(m) = g.as_mapping_mut() else {
            continue;
        };
        if get_str(m, "id") != Some(id) {
            continue;
        }
        found = true;
        if get_str(m, "lock_ref").is_some_and(|s| !s.is_empty()) {
            return Err(format!(
                "条目 {id} 已锁定，不可丢弃（要换画面请重新 Generate，新命中会取代它）"
            ));
        }
        if get_str(m, "status") == Some("discarded") {
            already = true;
        } else {
            m.insert(
                yaml_key("status"),
                YamlValue::String("discarded".to_string()),
            );
        }
        break;
    }
    if !found {
        return Err(format!("没有 id 为 {id} 的 generate 条目"));
    }
    if already {
        return Ok((text.to_string(), DiscardOutcome::AlreadyDiscarded));
    }
    // 占位卡删除（D89 同款：留着会永远拦 D27 出口）。
    if let Some(phs) = root_map
        .get_mut(yaml_key("placeholders"))
        .and_then(|v| v.as_sequence_mut())
    {
        if let Some(pos) = phs
            .iter()
            .position(|ph| ph.as_mapping().and_then(|m| get_str(m, "id")) == Some(id))
        {
            phs.remove(pos);
        }
    }
    let new_text =
        serde_yaml_ng::to_string(&root).map_err(|e| format!("写 generators.yaml 失败：{e}"))?;
    Ok((new_text, DiscardOutcome::Discarded))
}

/// 执行命令：`clip discard <dir> <gen-id> [--json]`。
///
/// - 退出 0：已丢弃 / 已是 discarded（幂等）；
/// - 退出 1：已锁定，拒绝丢弃（业务拒绝，EXIT_CONFLICT）；
/// - 退出 2：条目不存在、generators.yaml 损坏（EXIT_FORMAT）；
/// - 退出 3：读/写失败（EXIT_INTERNAL）。
pub fn discard_cmd(dir: &Path, id: &str, json_out: bool) -> ExitCode {
    let gen_path = dir.join("generators.yaml");
    if !gen_path.exists() {
        eprintln!("没有 id 为 {id} 的 generate 条目（无 generators.yaml）");
        return ExitCode::from(EXIT_FORMAT);
    }
    let original_text = match fs::read_to_string(&gen_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("读 generators.yaml 失败：{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    };
    let (new_text, outcome) = match discard_entry_text(&original_text, id) {
        Ok(r) => r,
        Err(e) => {
            if e.contains("已锁定") {
                if json_out {
                    println!("{}", json!({ "status": "refused", "id": id, "reason": e }));
                } else {
                    eprintln!("{e}");
                }
                return ExitCode::from(EXIT_CONFLICT);
            }
            eprintln!("{e}");
            return ExitCode::from(EXIT_FORMAT);
        }
    };
    if outcome == DiscardOutcome::Discarded && new_text != original_text {
        if let Err(e) = write_edited(dir, "generators.yaml", &new_text) {
            eprintln!("写 generators.yaml 失败：{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    }
    let status = match outcome {
        DiscardOutcome::Discarded => "discarded",
        DiscardOutcome::AlreadyDiscarded => "already_discarded",
    };
    if json_out {
        println!("{}", json!({ "status": status, "id": id }));
    } else {
        match outcome {
            DiscardOutcome::Discarded => println!("已丢弃 {id}（占位卡已删）"),
            DiscardOutcome::AlreadyDiscarded => println!("{id} 已是丢弃状态"),
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> String {
        "format: 1\ngenerators:\n  - id: gen:vid.S2.2\n    kind: video\n    status: library_hit\n    lock_ref: null\n  - id: gen:mus.S2\n    kind: music\n    status: library_hit\n    lock_ref: locks/generate.lock.json#gen:mus.S2\n  - id: gen:img.S2.3\n    kind: image\n    status: superseded\n    lock_ref: null\nplaceholders:\n  - id: gen:vid.S2.2\n    kind: video\n    state: generating\n  - id: gen:mus.S2\n    kind: music\n    state: generating\n"
        .to_string()
    }

    #[test]
    fn discards_unlocked_entry_and_removes_placeholder() {
        let (text, outcome) = discard_entry_text(&sample(), "gen:vid.S2.2").unwrap();
        assert_eq!(outcome, DiscardOutcome::Discarded);
        assert!(text.contains("status: discarded"), "{text}");
        assert!(
            !text.contains("gen:vid.S2.2\n    kind: video\n    state:"),
            "{text}"
        );
        // 另一条的占位卡还在。
        assert!(text.contains("gen:mus.S2"), "{text}");
    }

    #[test]
    fn refuses_locked_entry() {
        let err = discard_entry_text(&sample(), "gen:mus.S2").unwrap_err();
        assert!(err.contains("已锁定"), "{err}");
    }

    #[test]
    fn discards_superseded_entry() {
        let (text, outcome) = discard_entry_text(&sample(), "gen:img.S2.3").unwrap();
        assert_eq!(outcome, DiscardOutcome::Discarded);
        assert!(text.contains("status: discarded"), "{text}");
    }

    #[test]
    fn already_discarded_is_idempotent() {
        let (text, _) = discard_entry_text(&sample(), "gen:vid.S2.2").unwrap();
        let (text2, outcome) = discard_entry_text(&text, "gen:vid.S2.2").unwrap();
        assert_eq!(outcome, DiscardOutcome::AlreadyDiscarded);
        assert_eq!(text2, text);
    }

    #[test]
    fn missing_entry_errors() {
        let err = discard_entry_text(&sample(), "gen:vid.S9.9").unwrap_err();
        assert!(err.contains("没有 id 为"), "{err}");
    }
}

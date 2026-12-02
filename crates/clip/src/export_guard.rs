//! D27 出口检查：占位卡永不阻塞剪辑与编译，只阻塞导出。
//!
//! 出口检查只读 `generators.yaml` 的 placeholders 表（唯一入口
//! `core_collab::placeholders_unresolved`，原则⑤：每条事实只有一个主人）。
//! 漂移不阻塞导出（用户 2026-12-02 定口径②：漂移在编译时已按 §5.8 惯性默认处理，
//! 导出的时间线就是锁定版本，出口检查不读构建产物 `solve_report.json`，
//! 不引入报告时效口径）。
//!
//! 检查点在编译成功后、写盘前：未锁定的 gen 引用进不了 compile
//! （load 阶段直接拒绝），所以这里拦到的都是还没接进 `content.yaml` 的
//! 未完成工作；编不过的工程仍按既有口径报格式错误，不被本检查盖掉。

use core_collab::generate::{Placeholder, PlaceholderState};
use core_collab::placeholders_unresolved;
use core_store::SourceSet;
use serde_json::{json, Value};

/// D27 的三个选项（CLI 报错、JSON、Web 共用同一份文案，原则⑦）。
pub const EXPORT_OPTIONS: [&str; 3] = ["等生成完", "先导出无占位部分", "删占位改用其他素材"];

/// 出口处的结果：放行 / 阻塞（有 `library_miss` 或 `stale_ref`）/
/// 等待（只有 `generating` 在跑）。
pub enum ExportGate {
    Open,
    Blocked(Vec<Placeholder>),
    Waiting(Vec<Placeholder>),
}

/// 从工程源文件读 placeholders 表并分流。
/// 没有 `generators.yaml`、表为空时放行（`placeholders_unresolved` 本身容错读）。
pub fn gate(src: &SourceSet) -> ExportGate {
    let text = src.get("generators.yaml").unwrap_or("");
    gate_placeholders(placeholders_unresolved(text))
}

/// 按占位卡状态分流：任一张 `library_miss` / `stale_ref` 即阻塞；
/// 只有 `generating` 时是等待，不是阻塞。
pub fn gate_placeholders(all: Vec<Placeholder>) -> ExportGate {
    if all.is_empty() {
        return ExportGate::Open;
    }
    let blocking = all.iter().any(|p| p.state != PlaceholderState::Generating);
    if blocking {
        ExportGate::Blocked(all)
    } else {
        ExportGate::Waiting(all)
    }
}

fn state_str(state: PlaceholderState) -> &'static str {
    match state {
        PlaceholderState::Generating => "generating",
        PlaceholderState::LibraryMiss => "library_miss",
        PlaceholderState::StaleRef => "stale_ref",
    }
}

fn describe(p: &Placeholder) -> String {
    let progress = match p.progress {
        Some((done, total)) => format!("，进度 {done}/{total}"),
        None => String::new(),
    };
    format!(
        "- {}（{}，{}{}）：{} —— 下一步：{}",
        p.id,
        p.kind,
        state_str(p.state),
        progress,
        p.spec_summary,
        p.fallback
    )
}

/// CLI `--json` 与 Web 共用同一份 JSON 形状（原则⑦）：
/// `status` / `code` / `message` / `fix` 与 `Reject::to_json` 同键，
/// 再加 `unresolved`（占位卡原样）与 `options`（D27 三个选项）。
pub fn gate_json(gate: &ExportGate) -> Option<Value> {
    match gate {
        ExportGate::Open => None,
        ExportGate::Blocked(phs) => Some(json!({
            "status": "export_blocked",
            "code": "unresolved_placeholders",
            "message": format!("导出被 {} 张未解决的占位卡阻塞", phs.len()),
            "fix": "等生成完，或 clip export --exclude-unresolved <工程> 先导出无占位部分，或删占位改用其他素材",
            "unresolved": phs,
            "options": EXPORT_OPTIONS,
        })),
        ExportGate::Waiting(phs) => Some(json!({
            "status": "export_waiting",
            "code": "generation_in_progress",
            "message": format!("{} 张占位卡正在生成中，导出请等生成完", phs.len()),
            "fix": "等生成完，或 clip export --exclude-unresolved <工程> 先导出无占位部分",
            "unresolved": phs,
            "options": EXPORT_OPTIONS,
        })),
    }
}

/// CLI 人类可读报错：列出每张占位卡的 id、kind、state、spec_summary、fallback，
/// 再给 D27 的三个选项。`generating` 不叫“阻塞”，叫“正在生成中”。
pub fn gate_text(gate: &ExportGate) -> Option<String> {
    match gate {
        ExportGate::Open => None,
        ExportGate::Blocked(phs) => {
            let lines: Vec<String> = phs.iter().map(describe).collect();
            Some(format!(
                "导出被占位卡阻塞（{} 张未解决）：\n{}\n可选：[{}] [{}] [{}]\n先导出无占位部分：clip export --exclude-unresolved <工程>",
                phs.len(),
                lines.join("\n"),
                EXPORT_OPTIONS[0],
                EXPORT_OPTIONS[1],
                EXPORT_OPTIONS[2],
            ))
        }
        ExportGate::Waiting(phs) => {
            let lines: Vec<String> = phs.iter().map(describe).collect();
            Some(format!(
                "有 {} 张占位卡正在生成中，导出请等生成完：\n{}\n可选：[{}] [{}] [{}]\n先导出无占位部分：clip export --exclude-unresolved <工程>",
                phs.len(),
                lines.join("\n"),
                EXPORT_OPTIONS[0],
                EXPORT_OPTIONS[1],
                EXPORT_OPTIONS[2],
            ))
        }
    }
}

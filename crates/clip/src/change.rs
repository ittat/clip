//! 变更集：propose · commit · review · history · answer。CLI 和 MCP 共用这里的存储逻辑。
//!
//! 提案存在 `history/proposed/<id>.json`；生效的变更集记在 `history/<id>.json`；
//! AI 的中、高风险提案提交后进入 `history/pending/<id>.json`，等人 `clip review accept`。
//! `history/` 不是源文件，不影响编译和版本号。

use std::path::Path;
use std::process::ExitCode;

use core_collab::{commit, parse_ops, propose, Op, Outcome, Proposal, Reject};
use core_store::{
    canon, list_history, read_history, remove_history, write_edited, write_history, SourceSet,
};
use serde_json::{json, Value};

use crate::{read_src, EXIT_CONFLICT, EXIT_FORMAT, EXIT_INTERNAL};

fn proposed(id: &str) -> String {
    format!("history/proposed/{}.json", file_stem(id))
}
fn pending(id: &str) -> String {
    format!("history/pending/{}.json", file_stem(id))
}
fn applied(id: &str) -> String {
    format!("history/{}.json", file_stem(id))
}

/// `cs:1a2b…` → `cs_1a2b…`（Windows 文件名不能有冒号）
fn file_stem(id: &str) -> String {
    id.replace(':', "_")
}

fn stem_to_id(stem: &str) -> String {
    stem.replacen('_', ":", 1)
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix("cs:")
        .is_some_and(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub(crate) fn rj(code: &'static str, message: impl Into<String>, fix: Option<&str>) -> Reject {
    Reject {
        code,
        op: None,
        message: message.into(),
        fix: fix.map(str::to_string),
    }
}

pub(crate) fn io_err(e: impl std::fmt::Display) -> Reject {
    rj("internal", format!("内部错误：{e}"), None)
}

pub(crate) fn internal(e: impl std::fmt::Display) -> ExitCode {
    eprintln!("内部错误：{e}");
    ExitCode::from(EXIT_INTERNAL)
}

pub(crate) fn print_value(v: &Value, json_out: bool, human: &str) {
    if json_out {
        println!("{v}");
    } else {
        print!("{human}");
    }
}

pub(crate) fn reject_text(r: &Reject) -> String {
    let mut h = match r.op {
        Some(k) => format!("第 {} 个操作被拒绝（{}）：{}\n", k + 1, r.code, r.message),
        None => format!("拒绝（{}）：{}\n", r.code, r.message),
    };
    if let Some(f) = &r.fix {
        h.push_str(&format!("怎么改：{f}\n"));
    }
    h
}

pub(crate) fn reject_exit(r: &Reject, json_out: bool) -> ExitCode {
    print_value(&r.to_json(), json_out, &reject_text(r));
    match r.code {
        "invalid" | "unsupported" => ExitCode::from(EXIT_FORMAT),
        "internal" => ExitCode::from(EXIT_INTERNAL),
        _ => ExitCode::from(EXIT_CONFLICT),
    }
}

pub(crate) fn read_src_r(dir: &Path) -> Result<SourceSet, Reject> {
    SourceSet::read_dir(dir).map_err(|e| io_err(format!("读取工程失败：{e}")))
}

fn to_bytes(v: &Value) -> Result<Vec<u8>, Reject> {
    canon::to_bytes(v).map_err(io_err)
}

fn read_proposal(dir: &Path, name: &str) -> Result<Option<Proposal>, Reject> {
    match read_history(dir, name).map_err(io_err)? {
        None => Ok(None),
        Some(t) => serde_json::from_str(&t)
            .map(Some)
            .map_err(|e| io_err(format!("{name} 损坏：{e}"))),
    }
}

fn list_text(v: &Value) -> String {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("、")
}

pub(crate) fn impact_text(p: &Proposal) -> String {
    let i = &p.impact;
    let ms = |v: &Value| v.as_i64().unwrap_or(0) / 705_600;
    let mut s = format!(
        "时长 {}ms → {}ms（{:+}ms），状态 {} → {}\n",
        ms(&i["total"][0]),
        ms(&i["total"][1]),
        ms(&i["delta"]),
        i["status"][0].as_str().unwrap_or("?"),
        i["status"][1].as_str().unwrap_or("?"),
    );
    if !p.risk_reasons.is_empty() {
        s.push_str(&format!(
            "风险按效果定为{}：{}\n",
            p.risk.text(),
            p.risk_reasons.join("；")
        ));
    }
    let changed = list_text(&i["sections_changed"]);
    if !changed.is_empty() {
        s.push_str(&format!("变化的区：{changed}\n"));
    }
    if let Some(m) = i["cost_delta"].as_object() {
        if !m.is_empty() {
            let parts: Vec<String> = m
                .iter()
                .map(|(k, v)| format!("{k} {:+}", v.as_i64().unwrap_or(0)))
                .collect();
            s.push_str(&format!("代价变化：{}\n", parts.join("，")));
        }
    }
    for (key, label) in [
        ("conflicts_added", "新增冲突"),
        ("conflicts_removed", "消除冲突"),
        ("warnings_added", "新增警告"),
        ("warnings_removed", "消除警告"),
    ] {
        let l = list_text(&i[key]);
        if !l.is_empty() {
            s.push_str(&format!("{label}：{l}\n"));
        }
    }
    if !p.comments.is_empty() {
        s.push_str("这些行的注释原样保留了，但可能已经过时：\n");
        for c in &p.comments {
            s.push_str(&format!(
                "  {} 第 {} 行：{}\n",
                c["file"].as_str().unwrap_or("?"),
                c["line"],
                c["text"].as_str().unwrap_or("")
            ));
        }
    }
    s
}

pub(crate) fn proposal_json(p: &Proposal) -> Value {
    json!({
        "status": "proposed",
        "id": p.id,
        "base": p.base,
        "by": p.by,
        "risk": p.risk,
        "needs_review": p.needs_review(),
        "files": p.files,
        "impact": p.impact,
        "answers": p.answers,
        "comments": p.comments,
        "risk_reasons": p.risk_reasons,
        "next": p.next(),
    })
}

fn proposal_text(dir: &Path, p: &Proposal) -> String {
    let review = if p.needs_review() {
        "，提交后要人审阅"
    } else {
        ""
    };
    let mut h = format!(
        "提案 {}（{}风险{review}）\n改动文件：{}\n",
        p.id,
        p.risk.text(),
        p.files.join("、")
    );
    h.push_str(&impact_text(p));
    h.push_str(&format!("下一步：clip commit {} {}\n", dir.display(), p.id));
    h
}

/// 试改并把提案存到 `history/proposed/`。不改源文件。
pub(crate) fn store_propose(
    dir: &Path,
    src: &SourceSet,
    ops: Vec<Op>,
    by: &str,
    intent: &str,
) -> Result<Proposal, Reject> {
    let prop = propose(src, ops, by, intent)?;
    let rec = serde_json::to_value(&prop).map_err(io_err)?;
    write_history(dir, &proposed(&prop.id), &to_bytes(&rec)?).map_err(io_err)?;
    Ok(prop)
}

fn check_id(id: &str) -> Result<(), Reject> {
    if valid_id(id) {
        Ok(())
    } else {
        Err(rj(
            "invalid",
            format!("`{id}` 不是变更集 ID（形如 cs:1a2b3c4d5e6f）"),
            None,
        ))
    }
}

/// 还没提交的提案。
pub(crate) fn find_proposed(dir: &Path, id: &str) -> Result<Option<Proposal>, Reject> {
    check_id(id)?;
    read_proposal(dir, &proposed(id))
}

/// 让变更集生效：写回源文件，记入历史，清掉提案和待审阅记录。
fn apply(dir: &Path, prop: &Proposal, src: &SourceSet, reviewed: bool) -> Result<Value, Reject> {
    let Outcome::Applied { files, after } = commit(src, prop, reviewed)? else {
        return Err(io_err("意外进入待审阅"));
    };
    for (name, text) in &files {
        write_edited(dir, name, text).map_err(io_err)?;
    }
    let mut rec = serde_json::to_value(prop).map_err(io_err)?;
    rec["after"] = json!(after);
    rec["reviewed"] = json!(reviewed);
    // 生效顺序：不读时钟（编译相关代码禁止），用已有记录数 + 1
    let seq = list_history(dir, "")
        .map_err(io_err)?
        .iter()
        .filter(|s| s.starts_with("cs_"))
        .count()
        + 1;
    rec["seq"] = json!(seq);
    write_history(dir, &applied(&prop.id), &to_bytes(&rec)?).map_err(io_err)?;
    remove_history(dir, &proposed(&prop.id)).map_err(io_err)?;
    remove_history(dir, &pending(&prop.id)).map_err(io_err)?;
    let names: Vec<&String> = files.keys().collect();
    Ok(json!({
        "status": "applied",
        "id": prop.id,
        "after": after,
        "files": names,
        "answers": prop.answers,
    }))
}

/// 提交：已生效 / 已在审阅中的直接报告状态（幂等）；AI 的中、高风险进入审阅；其余生效。
pub(crate) fn store_commit(dir: &Path, id: &str) -> Result<Value, Reject> {
    check_id(id)?;
    if read_proposal(dir, &applied(id))?.is_some() {
        return Ok(json!({"status": "already_applied", "id": id}));
    }
    if let Some(p) = read_proposal(dir, &pending(id))? {
        return Ok(
            json!({"status": "pending_review", "id": id, "risk": p.risk, "risk_text": p.risk.text()}),
        );
    }
    let prop = read_proposal(dir, &proposed(id))?.ok_or_else(|| {
        rj(
            "invalid",
            format!("找不到提案 {id}"),
            Some("先 propose，再用它返回的 ID 提交"),
        )
    })?;
    let src = read_src_r(dir)?;
    if prop.needs_review() {
        // 只检查版本，不生效
        commit(&src, &prop, false)?;
        let rec = serde_json::to_value(&prop).map_err(io_err)?;
        write_history(dir, &pending(id), &to_bytes(&rec)?).map_err(io_err)?;
        remove_history(dir, &proposed(id)).map_err(io_err)?;
        return Ok(
            json!({"status": "pending_review", "id": id, "risk": prop.risk, "risk_text": prop.risk.text()}),
        );
    }
    apply(dir, &prop, &src, false)
}

/// 待人审阅的变更集。
pub(crate) fn pending_list(dir: &Path) -> Result<Vec<Proposal>, Reject> {
    let mut out = Vec::new();
    for stem in list_history(dir, "pending").map_err(io_err)? {
        if let Some(p) = read_proposal(dir, &pending(&stem_to_id(&stem)))? {
            out.push(p);
        }
    }
    Ok(out)
}

fn propose_and_print(
    dir: &Path,
    src: &SourceSet,
    ops: Vec<Op>,
    by: &str,
    intent: &str,
    json_out: bool,
) -> ExitCode {
    match store_propose(dir, src, ops, by, intent) {
        Ok(p) => {
            print_value(&proposal_json(&p), json_out, &proposal_text(dir, &p));
            ExitCode::SUCCESS
        }
        Err(r) => reject_exit(&r, json_out),
    }
}

pub fn propose_cmd(
    dir: &Path,
    ops_file: Option<&Path>,
    op: &[String],
    by: &str,
    intent: &str,
    json_out: bool,
) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    let text = match ops_file {
        Some(f) => match std::fs::read_to_string(f) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("读取 {} 失败：{e}", f.display());
                return ExitCode::from(EXIT_FORMAT);
            }
        },
        None => op.join("\n"),
    };
    let ops = match parse_ops(&text) {
        Ok(o) => o,
        Err(m) => {
            let r = rj(
                "invalid",
                m,
                Some("JSON 写法见 clip onboard 的操作表；文本写法一行一个操作"),
            );
            return reject_exit(&r, json_out);
        }
    };
    propose_and_print(dir, &src, ops, by, intent, json_out)
}

pub fn commit_cmd(dir: &Path, id: &str, json_out: bool) -> ExitCode {
    match store_commit(dir, id) {
        Ok(v) => {
            let h = match v["status"].as_str() {
                Some("already_applied") => format!("{id} 已经生效过，不重复执行\n"),
                Some("pending_review") => format!(
                    "{id} 是 AI 的{}风险变更，已进入人工审阅：clip review {} accept {id}\n",
                    v["risk_text"].as_str().unwrap_or("?"),
                    dir.display()
                ),
                _ => format!(
                    "{id} 已生效，工程版本 {}\n",
                    v["after"].as_str().unwrap_or("?")
                ),
            };
            print_value(&v, json_out, &h);
            ExitCode::SUCCESS
        }
        Err(r) => reject_exit(&r, json_out),
    }
}

pub fn review_cmd(dir: &Path, action: Option<&str>, id: Option<&str>, json_out: bool) -> ExitCode {
    let (action, id) = match (action, id) {
        (None, _) => {
            let list = match pending_list(dir) {
                Ok(l) => l,
                Err(r) => return reject_exit(&r, json_out),
            };
            let mut items = Vec::new();
            let mut h = String::new();
            for p in &list {
                h.push_str(&format!(
                    "{}  {}  {}风险  {}\n{}",
                    p.id,
                    p.by,
                    p.risk.text(),
                    p.intent,
                    impact_text(p)
                ));
                items.push(json!({"id": p.id, "by": p.by, "risk": p.risk, "intent": p.intent, "ops": p.ops, "impact": p.impact}));
            }
            if items.is_empty() {
                h = "没有待审阅的变更集\n".to_string();
            }
            print_value(&json!({"pending": items}), json_out, &h);
            return ExitCode::SUCCESS;
        }
        (Some(a), Some(i)) if valid_id(i) => (a, i),
        _ => {
            eprintln!("用法：clip review <工程> [accept|reject <变更集 ID>]");
            return ExitCode::from(EXIT_FORMAT);
        }
    };
    let prop = match read_proposal(dir, &pending(id)) {
        Ok(Some(p)) => p,
        Ok(None) => {
            eprintln!("{id} 不在待审阅列表里");
            return ExitCode::from(EXIT_FORMAT);
        }
        Err(r) => return reject_exit(&r, json_out),
    };
    match action {
        "accept" => {
            let src = match read_src(dir) {
                Ok(s) => s,
                Err(c) => return c,
            };
            match apply(dir, &prop, &src, true) {
                Ok(v) => {
                    print_value(&v, json_out, &format!("已接受 {id}，变更生效\n"));
                    ExitCode::SUCCESS
                }
                Err(r) => reject_exit(&r, json_out),
            }
        }
        "reject" => {
            if let Err(e) = remove_history(dir, &pending(id)) {
                return internal(e);
            }
            let v = json!({"status": "rejected_by_human", "id": id});
            print_value(&v, json_out, &format!("已拒绝 {id}\n"));
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("未知动作 `{other}`：可选 accept / reject");
            ExitCode::from(EXIT_FORMAT)
        }
    }
}

pub fn history_cmd(dir: &Path, json_out: bool) -> ExitCode {
    let list = match list_history(dir, "") {
        Ok(l) => l,
        Err(e) => return internal(e),
    };
    let mut recs: Vec<(u64, String, Proposal)> = Vec::new();
    for stem in list.iter().filter(|s| s.starts_with("cs_")) {
        let id = stem_to_id(stem);
        let name = applied(&id);
        let seq = match read_history(dir, &name) {
            Ok(Some(t)) => serde_json::from_str::<Value>(&t)
                .ok()
                .and_then(|v| v["seq"].as_u64())
                .unwrap_or(0),
            _ => 0,
        };
        if let Ok(Some(p)) = read_proposal(dir, &name) {
            recs.push((seq, id, p));
        }
    }
    recs.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let mut items = Vec::new();
    let mut h = String::new();
    for (seq, id, p) in &recs {
        h.push_str(&format!(
            "{seq:>3}  {id}  {}  {}风险  {}\n",
            p.by,
            p.risk.text(),
            p.intent
        ));
        items.push(json!({"seq": seq, "id": id, "by": p.by, "risk": p.risk, "intent": p.intent, "base": p.base}));
    }
    if items.is_empty() {
        h = "还没有生效的变更集\n".to_string();
    }
    print_value(&json!({"history": items}), json_out, &h);
    ExitCode::SUCCESS
}

/// 回答待决项：等于 propose 一个 answer 操作（展开成选项的具体操作）。
pub fn answer_cmd(dir: &Path, item: &str, option: &str, by: &str, json_out: bool) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    let ops = vec![Op::Answer {
        target: item.to_string(),
        option: option.to_string(),
    }];
    let intent = format!("回答 {item}：选 {option}");
    propose_and_print(dir, &src, ops, by, &intent, json_out)
}

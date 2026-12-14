//! 变更集：propose · commit · review · history · answer。CLI 和 MCP 共用这里的存储逻辑。
//!
//! 提案存在 `history/proposed/<id>.json`；生效的变更集记在 `history/<id>.json`；
//! AI 的中、高风险提案提交后进入 `history/pending/<id>.json`，等人 `clip review accept`。
//! `history/` 不是源文件，不影响编译和版本号。
//!
//! 人直接执行的命令（freeze、execute、ingest 等，决策 32）改源文件时，`with_history` 自动记一条
//! “直接变更集”：作者 human、命令、改了哪些文件、改前的内容（以后撤销用），版本链不断。
//!
//! 重合成（`Op::Resynth`，D-29）也是变更集：propose 时按 `resynth::dry_run` 算计划和风险
//! （1 句低风险，多句中风险），commit 时才真合成（`Synth` 引擎），历史里记下每句结果。

use std::collections::BTreeSet;
use std::path::Path;
use std::process::ExitCode;

use core_collab::queue::{sync_text, QUEUE};
use core_collab::{
    commit, is_effect, parse_ops, propose, version, Op, Outcome, Proposal, Reject, Risk,
};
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

/// 重合成引擎：按目标（`None` = 全部）真合成，返回每句结果。生产用 `resynth::real_synth`，
/// 测试注入假引擎（不调网络）。
pub(crate) type Synth<'a> =
    &'a dyn Fn(&Path, Option<&str>) -> Result<Vec<crate::resynth::Outcome>, String>;

/// `resynth::run` / `dry_run` 的 Err → Reject：工程读不进来、旁白不存在、缺密钥都在这里报。
pub(crate) fn resynth_err(e: String) -> Reject {
    if e.starts_with("旁白 ") {
        rj(
            "invalid",
            e,
            Some("旁白 ID 写错了：用 view {} 看已有的旁白句"),
        )
    } else if e.contains("MIMO_API_KEY") {
        rj(
            "invalid",
            e,
            Some("在环境变量或 ~/workspace/mimo-tts/.env 里配 MIMO_API_KEY 再试"),
        )
    } else {
        rj("invalid", e, None)
    }
}

fn is_resynth(ops: &[Op]) -> bool {
    !ops.is_empty() && ops.iter().all(is_effect)
}

/// 变更集里重合成的目标（去重；有一个“全部”就只跑一次全部）。
fn resynth_targets(ops: &[Op]) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = Vec::new();
    for op in ops {
        if let Op::Resynth { target } = op {
            if target.is_none() {
                return vec![None];
            }
            if !out.contains(target) {
                out.push(target.clone());
            }
        }
    }
    out
}

/// 重合成的计划：哪几句真要合成、哪几句合成不了。只读，不调网络。
/// 没有要合成的句子时拒绝：都已是最新 → `noop`；有合成不了的 → `invalid` 并写清原因。
fn plan_resynth(dir: &Path, prop: &mut Proposal) -> Result<(), Reject> {
    let mut sentences: Vec<Value> = Vec::new();
    for t in resynth_targets(&prop.ops) {
        let plan = crate::resynth::dry_run(dir, t.as_deref()).map_err(resynth_err)?;
        for x in plan["sentences"].as_array().into_iter().flatten() {
            if !sentences.iter().any(|y| y["id"] == x["id"]) {
                sentences.push(x.clone());
            }
        }
    }
    let ids = |st: &str| -> Vec<String> {
        sentences
            .iter()
            .filter(|x| x["status"] == st)
            .filter_map(|x| x["id"].as_str().map(str::to_string))
            .collect()
    };
    let needed = ids("needed");
    let failed: Vec<String> = sentences
        .iter()
        .filter(|x| x["status"] == "failed")
        .map(|x| {
            format!(
                "{}：{}",
                x["id"].as_str().unwrap_or("?"),
                x["detail"].as_str().unwrap_or("")
            )
        })
        .collect();
    if needed.is_empty() {
        return Err(if failed.is_empty() {
            rj("noop", "这些旁白都已是最新，不用重合成", None)
        } else {
            rj(
                "invalid",
                format!("无法重合成：{}", failed.join("；")),
                Some("按原因修好声音包或解冻段落再试"),
            )
        });
    }
    if needed.len() > 1 {
        prop.risk = prop.risk.max(Risk::Medium);
        prop.risk_reasons.push(format!(
            "重合成 {} 句（{}）：多于 1 句要人审阅",
            needed.len(),
            needed.join("、")
        ));
    }
    let words: i64 = sentences
        .iter()
        .filter(|x| x["status"] == "needed")
        .filter_map(|x| x["words"].as_i64())
        .sum();
    prop.impact["resynth"] = json!({
        "needed": needed,
        "failed": failed,
        "words": words,
        "sentences": sentences,
        "price": null,
        "note": "MiMo 未公布单价，只给字数；commit 时才真合成",
    });
    Ok(())
}

/// 试改并把提案存到 `history/proposed/`。不改源文件。
pub(crate) fn store_propose(
    dir: &Path,
    src: &SourceSet,
    ops: Vec<Op>,
    by: &str,
    intent: &str,
) -> Result<Proposal, Reject> {
    let mut prop = propose(src, ops, by, intent)?;
    if is_resynth(&prop.ops) {
        plan_resynth(dir, &mut prop)?;
    }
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

/// 重合成变更集的效果：真合成，再同步待决队列（合成检查失败会进队列）。
/// 返回每句结果和合成后的工程版本。一句都没合成成、锁文件也没变时报错，不记历史。
fn run_resynth(dir: &Path, prop: &Proposal, synth: Synth) -> Result<(Vec<Value>, String), Reject> {
    let mut outcomes = Vec::new();
    for t in resynth_targets(&prop.ops) {
        outcomes.extend(synth(dir, t.as_deref()).map_err(resynth_err)?);
    }
    let src = read_src_r(dir)?;
    if let Some(q) = sync_text(&src)? {
        write_edited(dir, QUEUE, &q).map_err(io_err)?;
    }
    let after = version(&read_src_r(dir)?);
    let list: Vec<Value> = outcomes.iter().map(|o| o.to_json()).collect();
    if after == prop.base {
        let why: Vec<String> = outcomes
            .iter()
            .map(|o| format!("{}：{}", o.id, o.detail))
            .collect();
        return Err(rj(
            "failed",
            format!("重合成没有成功：{}", why.join("；")),
            Some("看原因修好后重新提出"),
        ));
    }
    Ok((list, after))
}

/// 让变更集生效：写回源文件，记入历史，清掉提案和待审阅记录。
fn apply(
    dir: &Path,
    prop: &Proposal,
    src: &SourceSet,
    reviewed: bool,
    synth: Synth,
) -> Result<Value, Reject> {
    let Outcome::Applied { files, after } = commit(src, prop, reviewed)? else {
        return Err(io_err("意外进入待审阅"));
    };
    for (name, text) in &files {
        write_edited(dir, name, text).map_err(io_err)?;
    }
    let (outcomes, after) = if is_resynth(&prop.ops) {
        let (o, a) = run_resynth(dir, prop, synth)?;
        (Some(o), a)
    } else {
        (None, after)
    };
    let mut rec = serde_json::to_value(prop).map_err(io_err)?;
    rec["after"] = json!(after);
    rec["reviewed"] = json!(reviewed);
    if let Some(o) = &outcomes {
        rec["effect"] = json!({ "resynth": o });
    }
    rec["seq"] = json!(next_seq(dir)?);
    write_history(dir, &applied(&prop.id), &to_bytes(&rec)?).map_err(io_err)?;
    remove_history(dir, &proposed(&prop.id)).map_err(io_err)?;
    remove_history(dir, &pending(&prop.id)).map_err(io_err)?;
    let names: Vec<&String> = files.keys().collect();
    let mut v = json!({
        "status": "applied",
        "id": prop.id,
        "after": after,
        "files": names,
        "answers": prop.answers,
    });
    if let Some(o) = outcomes {
        let failed = o.iter().filter(|x| x["status"] == "failed").count();
        v["outcomes"] = json!(o);
        v["failed"] = json!(failed);
    }
    Ok(v)
}

/// 生效顺序：不读时钟（编译相关代码禁止），用已有记录数 + 1。
fn next_seq(dir: &Path) -> Result<usize, Reject> {
    Ok(list_history(dir, "")
        .map_err(io_err)?
        .iter()
        .filter(|s| s.starts_with("cs_"))
        .count()
        + 1)
}

/// 人直接执行的命令改了源文件：记一条直接变更集（决策 32）。`before` 是命令执行前的源文件。
/// 源文件没变时不记，返回 `None`。记录里存改前的内容（`direct.before`，文件原来不存在记 null），
/// 以后撤销用；不存 `build/`、媒体文件和 `history/`（都不是源文件）。
pub(crate) fn record_direct(
    dir: &Path,
    before: &SourceSet,
    command: &str,
    intent: &str,
) -> Result<Option<String>, Reject> {
    let now = read_src_r(dir)?;
    let base = version(before);
    let after = version(&now);
    if base == after {
        return Ok(None);
    }
    let names: BTreeSet<String> = before
        .iter()
        .chain(now.iter())
        .map(|(n, _)| n.to_string())
        .collect();
    let mut files = Vec::new();
    let mut old = serde_json::Map::new();
    for n in names {
        let (a, b) = (before.get(&n), now.get(&n));
        if a != b {
            old.insert(n.clone(), a.map_or(Value::Null, |t| json!(t)));
            files.push(n);
        }
    }
    let seq = next_seq(dir)?;
    // 同一个命令可能把工程改回原样再改回来：ID 里带序号，记录不会互相覆盖
    let key = format!("{base}\n{after}\n{command}\n{seq}");
    let id = format!("cs:{:012x}", canon::fnv1a64(key.as_bytes()) >> 16);
    let prop = Proposal {
        format: 1,
        id: id.clone(),
        base,
        by: "human".to_string(),
        intent: intent.to_string(),
        ops: Vec::new(),
        risk: Risk::Low,
        files,
        impact: json!({"command": command}),
        answers: Vec::new(),
        comments: Vec::new(),
        risk_reasons: Vec::new(),
        gen_estimate: None,
    };
    let mut rec = serde_json::to_value(&prop).map_err(io_err)?;
    rec["after"] = json!(after);
    rec["reviewed"] = json!(false);
    rec["seq"] = json!(seq);
    rec["direct"] = json!({"command": command, "before": old});
    write_history(dir, &applied(&id), &to_bytes(&rec)?).map_err(io_err)?;
    Ok(Some(id))
}

/// 包住一条会改源文件的人类命令：执行前后各读一次源文件，变了就记直接变更集。
/// 命令失败但已经改了一部分文件时也照记（如实），提示写到 stderr，不污染 `--json` 输出。
pub(crate) fn with_history(
    dir: &Path,
    command: &str,
    intent: &str,
    run: impl FnOnce() -> ExitCode,
) -> ExitCode {
    let before = SourceSet::read_dir(dir).ok();
    let code = run();
    if let Some(before) = before {
        match record_direct(dir, &before, command, intent) {
            Ok(Some(id)) => eprintln!("已记入历史：{id}（作者 human，{command}）"),
            Ok(None) => {}
            Err(r) => eprintln!("改动已写入，但记历史失败：{}", r.message),
        }
    }
    code
}

/// 提交：已生效 / 已在审阅中的直接报告状态（幂等）；AI 的中、高风险进入审阅；其余生效。
pub(crate) fn store_commit(dir: &Path, id: &str) -> Result<Value, Reject> {
    store_commit_with(dir, id, &crate::resynth::real_synth)
}

pub(crate) fn store_commit_with(dir: &Path, id: &str, synth: Synth) -> Result<Value, Reject> {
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
    apply(dir, &prop, &src, false, synth)
}

/// 人审阅 AI 的变更集：接受 = 生效（重合成这时才真合成）；拒绝 = 从待审阅里删掉。
pub(crate) fn store_review(
    dir: &Path,
    id: &str,
    accept: bool,
    synth: Synth,
) -> Result<Value, Reject> {
    check_id(id)?;
    let prop = read_proposal(dir, &pending(id))?.ok_or_else(|| {
        rj(
            "invalid",
            format!("{id} 不在待审阅列表里"),
            Some("用 clip review <工程> 看待审阅的变更集"),
        )
    })?;
    if accept {
        let src = read_src_r(dir)?;
        apply(dir, &prop, &src, true, synth)
    } else {
        remove_history(dir, &pending(id)).map_err(io_err)?;
        Ok(json!({"status": "rejected_by_human", "id": id}))
    }
}

/// 重合成后的一句结果（来自 dry_run 计划，没有真合成）：给“都已是最新 / 合成不了”时回显用。
fn plan_outcome(x: &Value) -> Value {
    json!({
        "id": x["id"],
        "status": x["status"],
        "detail": x["detail"],
        "dur_cs": x["est_dur_cs"],
        "asr_permille": null,
        "asr_text": null,
        "words_estimated": null,
    })
}

/// 人发起的重合成（网页按钮、CLI `clip resynth`）：先补缺的估算锁记录（D119），
/// 再以人的身份提出并提交重合成变更集（人的变更直接生效）。
/// 都已是最新或合成不了时不建变更集，按句回显原因（不当成错误）。
pub(crate) fn resynth_as_human(
    dir: &Path,
    target: Option<&str>,
    synth: Synth,
) -> Result<Value, Reject> {
    let stubbed = crate::resynth::fill_stubs(dir).map_err(resynth_err)?;
    let mut outcomes: Vec<Value> = stubbed
        .iter()
        .map(|(id, cs)| {
            json!({
                "id": id,
                "status": "stub",
                "detail": format!("缺锁记录，已补估算记录（0.24s/字，约 {}.{:02}s）；接好 MiMo 后再合成", cs / 100, cs % 100),
                "dur_cs": cs,
                "asr_permille": null,
                "asr_text": null,
                "words_estimated": true,
            })
        })
        .collect();
    let src = read_src_r(dir)?;
    let op = Op::Resynth {
        target: target.map(str::to_string),
    };
    let intent = match target {
        Some(t) => format!("重合成 {t}"),
        None => "重合成全部需要的旁白".to_string(),
    };
    match store_propose(dir, &src, vec![op], "human", &intent) {
        Ok(prop) => {
            // 人在网页 / 命令行点的重合成没有“拿提案 ID 重试”这一步：失败时把提案删掉，
            // 不在 history/proposed/ 里留孤儿（AI 走 propose/commit，提案保留可重试）
            let mut v = match store_commit_with(dir, &prop.id, synth) {
                Ok(v) => v,
                Err(r) => {
                    remove_history(dir, &proposed(&prop.id)).map_err(io_err)?;
                    return Err(r);
                }
            };
            outcomes.extend(v["outcomes"].as_array().cloned().unwrap_or_default());
            v["outcomes"] = json!(outcomes);
            Ok(v)
        }
        Err(r) if r.code == "noop" || r.message.starts_with("无法重合成") => {
            let plan = crate::resynth::dry_run(dir, target).map_err(resynth_err)?;
            for x in plan["sentences"].as_array().into_iter().flatten() {
                if !outcomes.iter().any(|o| o["id"] == x["id"]) {
                    outcomes.push(plan_outcome(x));
                }
            }
            let failed = outcomes.iter().filter(|o| o["status"] == "failed").count();
            Ok(json!({
                "status": if failed > 0 { "failed" } else if stubbed.is_empty() { "up_to_date" } else { "stubbed" },
                "message": r.message,
                "outcomes": outcomes,
                "failed": failed,
            }))
        }
        Err(r) => Err(r),
    }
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
    let accept = match action {
        "accept" => true,
        "reject" => false,
        other => {
            eprintln!("未知动作 `{other}`：可选 accept / reject");
            return ExitCode::from(EXIT_FORMAT);
        }
    };
    match store_review(dir, id, accept, &crate::resynth::real_synth) {
        Ok(v) => {
            let h = if accept {
                format!("已接受 {id}，变更生效\n")
            } else {
                format!("已拒绝 {id}\n")
            };
            print_value(&v, json_out, &h);
            ExitCode::SUCCESS
        }
        Err(r) => reject_exit(&r, json_out),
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
        let how = match p.impact["command"].as_str() {
            Some(c) => format!("命令 {c}"),
            None => format!("{}风险", p.risk.text()),
        };
        h.push_str(&format!("{seq:>3}  {id}  {}  {how}  {}\n", p.by, p.intent));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resynth::{Outcome as SynthOutcome, OutcomeStatus};
    use std::fs;

    fn copy_dir(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for e in fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            // 样例工程上跑过网页 / 命令行会留下 history/：测试从干净工程开始
            if e.file_name() == "history" {
                continue;
            }
            let t = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_dir(&e.path(), &t);
            } else {
                fs::copy(e.path(), t).unwrap();
            }
        }
    }

    fn project(tag: &str) -> std::path::PathBuf {
        let from =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../golden/fixtures/min_explainer");
        let to = std::env::temp_dir().join(format!("clip-change-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&to);
        copy_dir(&from, &to);
        to
    }

    fn lock_text(dir: &Path) -> String {
        fs::read_to_string(dir.join("locks/tts.lock.json")).unwrap()
    }

    /// 假引擎：不调网络，把目标句（`None` = 全部）的锁 hash 改成 `fake-synth`，报“已合成”。
    fn fake_synth(dir: &Path, target: Option<&str>) -> Result<Vec<SynthOutcome>, String> {
        let mut lock: Value = serde_json::from_str(&lock_text(dir)).unwrap();
        let ids: Vec<String> = match target {
            Some(t) => vec![t.to_string()],
            None => lock["entries"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect(),
        };
        for id in &ids {
            lock["entries"][id.as_str()]["hash"] = json!("fake-synth");
        }
        let mut text = serde_json::to_string_pretty(&lock).unwrap();
        text.push('\n');
        fs::write(dir.join("locks/tts.lock.json"), text).unwrap();
        Ok(ids
            .into_iter()
            .map(|id| SynthOutcome {
                id,
                status: OutcomeStatus::Synthesized,
                detail: "假合成".to_string(),
                dur_cs: Some(100),
                asr_permille: None,
                asr_text: None,
                words_estimated: true,
            })
            .collect())
    }

    /// 坏引擎：一句都合成不了，锁文件不动。
    fn broken_synth(_dir: &Path, target: Option<&str>) -> Result<Vec<SynthOutcome>, String> {
        Ok(vec![SynthOutcome {
            id: target.unwrap_or("n:S2.2").to_string(),
            status: OutcomeStatus::Failed,
            detail: "MiMo 返回 500".to_string(),
            dur_cs: None,
            asr_permille: None,
            asr_text: None,
            words_estimated: false,
        }])
    }

    fn history_record(dir: &Path, id: &str) -> Value {
        let t = read_history(dir, &applied(id)).unwrap().unwrap();
        serde_json::from_str(&t).unwrap()
    }

    #[test]
    fn human_resynth_is_recorded_as_a_changeset() {
        let dir = project("human");
        let v = resynth_as_human(&dir, Some("n:S2.2"), &fake_synth).unwrap();
        assert_eq!(v["status"], "applied", "{v}");
        assert_eq!(v["outcomes"][0]["id"], "n:S2.2");
        assert_eq!(v["failed"], 0);
        let id = v["id"].as_str().unwrap();
        let rec = history_record(&dir, id);
        assert_eq!(rec["by"], "human");
        assert_eq!(rec["effect"]["resynth"][0]["status"], "synthesized");
        // 版本链连得上：历史记录的 after 就是现在的工程版本（考试的 only_via_changesets 靠它）
        assert_eq!(rec["after"], json!(version(&read_src_r(&dir).unwrap())));
        assert!(lock_text(&dir).contains("fake-synth"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ai_multi_sentence_resynth_waits_for_review() {
        let dir = project("ai");
        let before = lock_text(&dir);
        let src = read_src_r(&dir).unwrap();
        let prop =
            store_propose(&dir, &src, vec![Op::Resynth { target: None }], "ai:bot", "").unwrap();
        assert_eq!(prop.risk, Risk::Medium);
        assert!(
            prop.risk_reasons[0].contains("重合成 3 句"),
            "{:?}",
            prop.risk_reasons
        );
        let c = store_commit_with(&dir, &prop.id, &fake_synth).unwrap();
        assert_eq!(c["status"], "pending_review");
        assert_eq!(lock_text(&dir), before, "审阅前不合成");
        let v = store_review(&dir, &prop.id, true, &fake_synth).unwrap();
        assert_eq!(v["status"], "applied", "{v}");
        assert_eq!(v["outcomes"].as_array().unwrap().len(), 3);
        assert!(pending_list(&dir).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_sentence_resynth_by_ai_applies_directly() {
        let dir = project("ai-one");
        let src = read_src_r(&dir).unwrap();
        let prop = store_propose(
            &dir,
            &src,
            vec![Op::Resynth {
                target: Some("n:S1.1".into()),
            }],
            "ai:bot",
            "",
        )
        .unwrap();
        assert_eq!(prop.risk, Risk::Low);
        let c = store_commit_with(&dir, &prop.id, &fake_synth).unwrap();
        assert_eq!(c["status"], "applied", "{c}");
        assert_eq!(history_record(&dir, &prop.id)["by"], "ai:bot");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_resynth_is_not_recorded() {
        let dir = project("broken");
        let src = read_src_r(&dir).unwrap();
        let prop = store_propose(
            &dir,
            &src,
            vec![Op::Resynth {
                target: Some("n:S2.2".into()),
            }],
            "human",
            "",
        )
        .unwrap();
        let err = store_commit_with(&dir, &prop.id, &broken_synth).unwrap_err();
        assert_eq!(err.code, "failed");
        assert!(err.message.contains("MiMo 返回 500"), "{}", err.message);
        assert!(read_history(&dir, &applied(&prop.id)).unwrap().is_none());
        assert!(
            find_proposed(&dir, &prop.id).unwrap().is_some(),
            "提案留着，修好后可重试"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_human_resynth_leaves_no_proposal() {
        let dir = project("human-broken");
        let err = resynth_as_human(&dir, Some("n:S2.2"), &broken_synth).unwrap_err();
        assert_eq!(err.code, "failed");
        let left = list_history(&dir, "proposed").unwrap();
        assert!(left.is_empty(), "不留孤儿提案：{left:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn up_to_date_and_unsynthesizable_are_reported_not_recorded() {
        let dir = project("noop");
        fs::write(dir.join("voices.yaml"), "narrator: {provider: stub}\n").unwrap();
        let v = resynth_as_human(&dir, Some("n:S2.2"), &fake_synth).unwrap();
        assert_eq!(v["status"], "failed", "{v}");
        assert!(v["outcomes"][0]["detail"]
            .as_str()
            .unwrap()
            .contains("替身"));
        assert!(!dir.join("history/proposed").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn direct_command_is_recorded_with_before_contents() {
        let dir = project("direct");
        let before = read_src_r(&dir).unwrap();
        let old = fs::read_to_string(dir.join("structure.yaml")).unwrap();
        let code = with_history(&dir, "test-edit", "测试直接改", || {
            fs::write(
                dir.join("structure.yaml"),
                old.replace("budget: 8s", "budget: 7s"),
            )
            .unwrap();
            ExitCode::SUCCESS
        });
        assert_eq!(code, ExitCode::SUCCESS);
        let stems = list_history(&dir, "").unwrap();
        let cs: Vec<&String> = stems.iter().filter(|s| s.starts_with("cs_")).collect();
        assert_eq!(cs.len(), 1, "{stems:?}");
        let rec: Value = serde_json::from_str(
            &read_history(&dir, &format!("history/{}.json", cs[0]))
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(rec["by"], "human");
        assert_eq!(rec["base"], json!(version(&before)));
        assert_eq!(rec["after"], json!(version(&read_src_r(&dir).unwrap())));
        assert_eq!(rec["files"], json!(["structure.yaml"]));
        assert_eq!(rec["direct"]["before"]["structure.yaml"], json!(old));
        assert_eq!(rec["direct"]["command"], "test-edit");
        // 没改源文件：不记
        let none = record_direct(&dir, &read_src_r(&dir).unwrap(), "noop", "").unwrap();
        assert!(none.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeated_direct_changes_get_distinct_records() {
        let dir = project("direct-repeat");
        let path = dir.join("structure.yaml");
        let a = fs::read_to_string(&path).unwrap();
        let b = a.replace("budget: 8s", "budget: 7s");
        let mut ids = Vec::new();
        for text in [&b, &a, &b] {
            let before = read_src_r(&dir).unwrap();
            fs::write(&path, text).unwrap();
            ids.push(
                record_direct(&dir, &before, "set-budget", "")
                    .unwrap()
                    .unwrap(),
            );
        }
        assert_ne!(ids[0], ids[2], "改回去再改一次是两条记录");
        let n = list_history(&dir, "")
            .unwrap()
            .iter()
            .filter(|s| s.starts_with("cs_"))
            .count();
        assert_eq!(n, 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn review_reject_drops_pending() {
        let dir = project("reject");
        let src = read_src_r(&dir).unwrap();
        let op = Op::Swap {
            target: "S2.b1.visual[0]".into(),
            shot: "shot:A.1".into(),
        };
        let prop = store_propose(&dir, &src, vec![op], "ai:bot", "").unwrap();
        assert_eq!(
            store_commit(&dir, &prop.id).unwrap()["status"],
            "pending_review"
        );
        let v = store_review(&dir, &prop.id, false, &fake_synth).unwrap();
        assert_eq!(v["status"], "rejected_by_human");
        assert!(pending_list(&dir).unwrap().is_empty());
        assert_eq!(
            store_review(&dir, &prop.id, true, &fake_synth)
                .unwrap_err()
                .code,
            "invalid"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

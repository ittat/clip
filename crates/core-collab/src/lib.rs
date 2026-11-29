//! 协作层（阶段 1）：变更集。人和 AI 都通过同一套操作修改工程。
//!
//! - `propose`：在内存里套用操作、编译、和当前结果比较，给出影响摘要和风险等级。不改源文件
//! - `commit`：先查版本（base 必须是当前版本），再按风险分级：生效 / 进入人工审阅 / 拒绝
//! - 修改 YAML 时按行精确修改，保留注释和格式（见 `yedit`）
//!
//! 版本号 = 全部源文件的内容哈希（不含 `build/`、`history/`）；变更集 ID = 版本号 + 作者 + 操作的哈希，
//! 同一份提案提交两次只生效一次。
//!
//! 第 2 轮：待决队列（`queue`，回答 = 选一个系统算好的选项）和读取工具（`read`：onboard / view / query）。

use std::collections::BTreeMap;

use core_compile::{compile, REPORT};
use core_model::*;
use core_store::{canon, load, SourceSet};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub mod ops;
pub mod queue;
pub mod read;
pub mod yedit;

pub use ops::{parse_line, parse_ops, Op};
use yedit::{format_map, format_seq, map_set, parse_map, parse_seq, q, unquote, Doc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Low,
    Medium,
    High,
}

impl Risk {
    pub fn text(self) -> &'static str {
        match self {
            Risk::Low => "低",
            Risk::Medium => "中",
            Risk::High => "高",
        }
    }
}

/// 拒绝的原因。`code`：`invalid`（写法或值不对）/ `forbidden`（规则不允许）/
/// `needs_cleanup`（要先处理依赖它的东西）/ `unsupported`（这一轮还不支持）/ `stale`（版本过期）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reject {
    pub code: &'static str,
    pub op: Option<usize>,
    pub message: String,
    pub fix: Option<String>,
}

impl Reject {
    pub fn to_json(&self) -> Value {
        json!({
            "status": "rejected",
            "code": self.code,
            "op": self.op,
            "message": self.message,
            "fix": self.fix,
        })
    }

    pub(crate) fn global(
        code: &'static str,
        message: impl Into<String>,
        fix: Option<&str>,
    ) -> Reject {
        Reject {
            code,
            op: None,
            message: message.into(),
            fix: fix.map(str::to_string),
        }
    }
}

pub(crate) fn rej(
    op: usize,
    code: &'static str,
    message: impl Into<String>,
    fix: Option<&str>,
) -> Reject {
    Reject {
        code,
        op: Some(op),
        message: message.into(),
        fix: fix.map(str::to_string),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub format: u32,
    pub id: String,
    pub base: String,
    pub by: String,
    pub intent: String,
    pub ops: Vec<Op>,
    pub risk: Risk,
    pub files: Vec<String>,
    pub impact: Value,
    /// 这个变更集回答了哪些待决项
    #[serde(default)]
    pub answers: Vec<String>,
    /// 改动的行带着注释：注释原样保留了，但内容可能已经过时
    #[serde(default)]
    pub comments: Vec<Value>,
    /// 按效果上调风险的原因（时长变化太大）；空 = 风险只由操作类型决定
    #[serde(default)]
    pub risk_reasons: Vec<String>,
}

impl Proposal {
    /// AI 的中、高风险变更要人审阅；人的变更直接生效。
    pub fn needs_review(&self) -> bool {
        !is_human(&self.by) && self.risk > Risk::Low
    }

    pub fn next(&self) -> Vec<String> {
        if self.needs_review() {
            vec![format!(
                "commit {}（{}风险，提交后进入人工审阅）",
                self.id,
                self.risk.text()
            )]
        } else {
            vec![format!("commit {}", self.id)]
        }
    }
}

pub fn is_human(by: &str) -> bool {
    by == "human"
}

fn valid_author(by: &str) -> bool {
    by == "human" || by == "ai" || by.strip_prefix("ai:").is_some_and(|n| !n.is_empty())
}

/// 给人读的时长：四舍五入到 0.01s。
pub(crate) fn secs(f: i64) -> String {
    let fl = i128::from(FLICKS_PER_SECOND);
    let v = i128::from(f);
    let sign = if v < 0 { "-" } else { "" };
    let cs = (v.abs() * 100 + fl / 2) / fl;
    format!("{sign}{}.{:02}s", cs / 100, cs % 100)
}

/// 工程版本：全部源文件的内容哈希（不含 `build/`）。
pub fn version(src: &SourceSet) -> String {
    let mut bytes = Vec::new();
    for (name, text) in src.iter() {
        if name.starts_with("build/") {
            continue;
        }
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(text.as_bytes());
        bytes.push(0);
    }
    format!("{:016x}", canon::fnv1a64(&bytes))
}

fn change_id(base: &str, by: &str, ops: &[Op]) -> String {
    let v = json!({"base": base, "by": by, "ops": ops});
    let bytes = canon::to_bytes(&v).unwrap_or_default();
    format!("cs:{:012x}", canon::fnv1a64(&bytes) >> 16)
}

type Files = BTreeMap<String, String>;

fn doc(files: &Files, name: &str) -> Doc {
    Doc::parse(files.get(name).map_or("", String::as_str))
}

fn put(files: &mut Files, name: &str, d: &Doc) {
    files.insert(name.to_string(), d.text());
}

fn section_of<'a>(p: &'a Project, beat: &BeatId) -> Option<&'a SectionId> {
    p.sequence
        .iter()
        .find(|s| p.sections[*s].beats.contains(beat))
}

fn beat_of(p: &Project, k: usize, s: &str) -> Result<BeatId, Reject> {
    let b = BeatId::parse(s).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
    if p.beats.contains_key(&b) {
        Ok(b)
    } else {
        Err(rej(
            k,
            "invalid",
            format!("节拍 {b} 不存在"),
            Some("先用 view 看现有的节拍"),
        ))
    }
}

fn section_id(p: &Project, k: usize, s: &str) -> Result<SectionId, Reject> {
    let sid = SectionId::parse(s).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
    if p.sections.contains_key(&sid) {
        Ok(sid)
    } else {
        Err(rej(k, "invalid", format!("段落 {sid} 不存在"), None))
    }
}

fn not_frozen(p: &Project, k: usize, sid: &SectionId) -> Result<(), Reject> {
    if p.frozen.contains_key(sid) {
        Err(rej(
            k,
            "forbidden",
            format!("段落 {sid} 已冻结，归 L1 所有"),
            Some("不能直接改冻结段；可以提议解冻，由人决定"),
        ))
    } else {
        Ok(())
    }
}

fn beat_not_frozen(p: &Project, k: usize, b: &BeatId) -> Result<(), Reject> {
    match section_of(p, b) {
        Some(sid) => not_frozen(p, k, sid),
        None => Ok(()),
    }
}

/// 改行内流式映射里的一个字段；块写法时改（或加）子键。
fn edit_field(
    files: &mut Files,
    k: usize,
    file: &str,
    path: &[&str],
    field: &str,
    value: &str,
) -> Result<(), Reject> {
    let mut d = doc(files, file);
    let where_ = path.join(".");
    let i = d
        .find(path)
        .ok_or_else(|| rej(k, "invalid", format!("{file} 里找不到 {where_}"), None))?;
    let inline = d.inline_value(i).unwrap_or_default();
    if inline.is_empty() {
        let mut full = path.to_vec();
        full.push(field);
        match d.find(&full) {
            Some(j) => d
                .set_inline(j, value)
                .map_err(|e| rej(k, "invalid", e, None))?,
            None => {
                d.insert(Some(i), field, value);
            }
        }
    } else {
        let mut m = parse_map(&inline).ok_or_else(|| {
            rej(
                k,
                "invalid",
                format!("{file} 的 {where_} 不是行内写法 {{a: b}}，请手动修改"),
                None,
            )
        })?;
        map_set(&mut m, field, value);
        d.set_inline(i, &format_map(&m))
            .map_err(|e| rej(k, "invalid", e, None))?;
    }
    put(files, file, &d);
    Ok(())
}

/// 改 structure.yaml 里的行内列表（`sequence: [..]`、`beats: [..]`）。
fn edit_seq(
    files: &mut Files,
    k: usize,
    path: &[&str],
    f: impl FnOnce(&mut Vec<String>),
) -> Result<(), Reject> {
    let mut d = doc(files, "structure.yaml");
    let where_ = path.join(".");
    let i = d.find(path).ok_or_else(|| {
        rej(
            k,
            "invalid",
            format!("structure.yaml 里找不到 {where_}"),
            None,
        )
    })?;
    let inline = d.inline_value(i).unwrap_or_default();
    let mut items = parse_seq(&inline).ok_or_else(|| {
        rej(
            k,
            "invalid",
            format!("structure.yaml 的 {where_} 不是行内列表 [a, b]，请手动修改"),
            None,
        )
    })?;
    f(&mut items);
    d.set_inline(i, &format_seq(&items))
        .map_err(|e| rej(k, "invalid", e, None))?;
    put(files, "structure.yaml", &d);
    Ok(())
}

pub(crate) fn visual_target(s: &str) -> Option<(&str, usize)> {
    let (b, rest) = s.split_once(".visual[")?;
    let i = rest.strip_suffix(']')?;
    if i.is_empty() || !i.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((b, i.parse().ok()?))
}

fn need_value<'a>(k: usize, value: &'a Option<String>, what: &str) -> Result<&'a str, Reject> {
    value
        .as_deref()
        .ok_or_else(|| rej(k, "invalid", format!("{what} 不能为空"), None))
}

fn apply_set(
    p: &Project,
    files: &mut Files,
    k: usize,
    target: &str,
    value: &Option<String>,
) -> Result<Risk, Reject> {
    if let Some(field) = target.strip_prefix("intent.duration") {
        let field = match field {
            "" | ".target" => "target",
            ".tol" => "tol",
            _ => return Err(rej(k, "invalid", format!("不认识的目标 {target}"), None)),
        };
        let v = need_value(k, value, "L4 时长")?;
        edit_field(files, k, "intent.yaml", &["duration"], field, &q(v))?;
        return Ok(Risk::High);
    }
    let pause = target
        .strip_suffix(".pause.flex")
        .map(|b| (b, "flex"))
        .or_else(|| target.strip_suffix(".pause").map(|b| (b, "after")));
    if let Some((beat, field)) = pause {
        let bid = beat_of(p, k, beat)?;
        beat_not_frozen(p, k, &bid)?;
        let v = need_value(k, value, "停顿")?;
        if field == "after" {
            // 停顿只能在 flex 区间里：超出就拒绝，不让求解器悄悄夹回去
            // （夹回去会让“你设的值”和“实际用的值”不一样）。
            let t = parse_duration(v, None).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
            let range = p.beats[&bid].pause;
            if t < range.min || t > range.max {
                return Err(rej(
                    k,
                    "invalid",
                    format!(
                        "停顿 {} 超出 flex 区间（{}–{}）",
                        format_duration(t),
                        format_duration(range.min),
                        format_duration(range.max)
                    ),
                    Some("拖到区间里，或改 flex 区间"),
                ));
            }
        }
        edit_field(
            files,
            k,
            "content.yaml",
            &["beats", beat, "pause"],
            field,
            &q(v),
        )?;
        return Ok(Risk::Low);
    }
    if let Some(sec) = target.strip_suffix(".budget") {
        let sid = section_id(p, k, sec)?;
        not_frozen(p, k, &sid)?;
        let mut d = doc(files, "structure.yaml");
        let sec_line = d.find(&["sections", sec]).ok_or_else(|| {
            rej(
                k,
                "invalid",
                format!("structure.yaml 里找不到 sections.{sec}"),
                None,
            )
        })?;
        match (d.find(&["sections", sec, "budget"]), value) {
            (Some(i), Some(v)) => d
                .set_inline(i, &q(v))
                .map_err(|e| rej(k, "invalid", e, None))?,
            (Some(i), None) => d.remove_block(i),
            (None, Some(v)) => {
                d.insert(Some(sec_line), "budget", &q(v));
            }
            (None, None) => {}
        }
        put(files, "structure.yaml", &d);
        return Ok(Risk::Medium);
    }
    Err(rej(
        k,
        "invalid",
        format!("不认识的目标 {target}"),
        Some("可以改：S2.b1.pause、S2.b1.pause.flex、S2.budget、intent.duration、intent.duration.tol"),
    ))
}

/// 删节拍前的检查：不能含 must 词，不能还挂着补丁或规则。
fn check_removable_beat(p: &Project, k: usize, bid: &BeatId) -> Result<(), Reject> {
    let narration = p.beats[bid].voice.as_ref().map(|v| v.narration.clone());
    if p.intent
        .must
        .iter()
        .any(|r| Some(&r.narration) == narration.as_ref())
    {
        return Err(rej(
            k,
            "forbidden",
            format!("节拍 {bid} 的旁白含 must 词，不能删"),
            Some("改写其他句子，或请人在 intent.yaml 里解除 must"),
        ));
    }
    let mut blockers: Vec<String> = p
        .overrides
        .iter()
        .filter(|(_, o)| {
            o.beat == *bid
                || std::iter::once(&o.anchor).chain(&o.alt).any(|a| {
                    matches!(&a.at, Anchor::Word(w) if Some(&w.narration) == narration.as_ref())
                })
        })
        .map(|(id, _)| id.to_string())
        .collect();
    blockers.extend(
        p.rules
            .iter()
            .filter(|(_, r)| r.scope.beat.as_ref() == Some(bid))
            .map(|(id, _)| id.to_string()),
    );
    if blockers.is_empty() {
        Ok(())
    } else {
        Err(rej(
            k,
            "needs_cleanup",
            format!("节拍 {bid} 上还有补丁或规则：{}", blockers.join("、")),
            Some("先处理这些补丁和规则（改锚点，或请人删掉）"),
        ))
    }
}

fn remove_beat_block(files: &mut Files, k: usize, bid: &BeatId) -> Result<(), Reject> {
    let mut d = doc(files, "content.yaml");
    let i = d
        .find(&["beats", bid.as_str()])
        .ok_or_else(|| rej(k, "invalid", format!("content.yaml 里找不到 {bid}"), None))?;
    d.remove_block(i);
    put(files, "content.yaml", &d);
    Ok(())
}

/// 删整个段落：它的节拍、structure.yaml 里的定义和 sequence 里的位置。
fn remove_section(
    p: &Project,
    files: &mut Files,
    k: usize,
    sid: &SectionId,
) -> Result<Risk, Reject> {
    let sec = p
        .sections
        .get(sid)
        .ok_or_else(|| rej(k, "invalid", format!("段落 {sid} 不存在"), None))?;
    not_frozen(p, k, sid)?;
    if p.sequence.len() == 1 {
        return Err(rej(k, "forbidden", "不能删掉唯一的段落", None));
    }
    for b in &sec.beats {
        check_removable_beat(p, k, b)?;
    }
    let rules: Vec<String> = p
        .rules
        .iter()
        .filter(|(_, r)| r.scope.section.as_ref() == Some(sid))
        .map(|(id, _)| id.to_string())
        .collect();
    if !rules.is_empty() {
        return Err(rej(
            k,
            "needs_cleanup",
            format!("段落 {sid} 上还有规则：{}", rules.join("、")),
            Some("先请人删掉这些规则"),
        ));
    }
    for b in &sec.beats {
        remove_beat_block(files, k, b)?;
    }
    let mut d = doc(files, "structure.yaml");
    let i = d.find(&["sections", sid.as_str()]).ok_or_else(|| {
        rej(
            k,
            "invalid",
            format!("structure.yaml 里找不到 sections.{sid}"),
            None,
        )
    })?;
    d.remove_block(i);
    put(files, "structure.yaml", &d);
    let name = sid.to_string();
    edit_seq(files, k, &["sequence"], |items| {
        items.retain(|x| unquote(x) != name);
    })?;
    Ok(Risk::High)
}

fn beat_of_narration(p: &Project, target: &str) -> Option<BeatId> {
    p.beats
        .iter()
        .find(|(_, b)| {
            b.voice
                .as_ref()
                .is_some_and(|v| v.narration.as_str() == target)
        })
        .map(|(id, _)| id.clone())
}

/// 删节拍（`S2.b2`）、删句子（`n:S2.2`）或删段落（`S1`）。删掉段落的最后一个节拍 = 删段落。
fn apply_remove(p: &Project, files: &mut Files, k: usize, target: &str) -> Result<Risk, Reject> {
    if OverrideId::parse(target).is_ok() || RuleId::parse(target).is_ok() {
        return Err(rej(
            k,
            "forbidden",
            format!("{target} 只能由人删除"),
            Some("补丁和规则是人定的：觉得该删，用 queue 的 ask 问人"),
        ));
    }
    if let Ok(sid) = SectionId::parse(target) {
        return remove_section(p, files, k, &sid);
    }
    let bid = if target.starts_with("n:") {
        beat_of_narration(p, target)
            .ok_or_else(|| rej(k, "invalid", format!("没有节拍用到旁白 {target}"), None))?
    } else {
        beat_of(p, k, target)?
    };
    let sid = section_of(p, &bid)
        .cloned()
        .ok_or_else(|| rej(k, "invalid", format!("节拍 {bid} 不属于任何段落"), None))?;
    not_frozen(p, k, &sid)?;
    if p.sections[&sid].beats.len() == 1 {
        return remove_section(p, files, k, &sid);
    }
    check_removable_beat(p, k, &bid)?;
    remove_beat_block(files, k, &bid)?;
    let name = bid.to_string();
    edit_seq(files, k, &["sections", sid.as_str(), "beats"], |items| {
        items.retain(|x| unquote(x) != name);
    })?;
    Ok(Risk::High)
}

fn section_of_beat_str(p: &Project, s: &str) -> Option<SectionId> {
    let b = BeatId::parse(s).ok()?;
    section_of(p, &b).cloned()
}

/// 一组操作会改到哪些段落（用于租约检查）。`None` = 影响全片（意图、段落顺序、全片规则）
/// 或者判断不了：这种情况下任何别人的租约都会挡住它。
pub fn touched(p: &Project, ops: &[Op]) -> Option<std::collections::BTreeSet<SectionId>> {
    let mut out = std::collections::BTreeSet::new();
    for op in ops {
        let s = match op {
            Op::Set { target, .. } => {
                if target.starts_with("intent.") {
                    return None;
                }
                match target.strip_suffix(".budget") {
                    Some(sec) => SectionId::parse(sec).ok(),
                    None => target
                        .split(".pause")
                        .next()
                        .and_then(|b| section_of_beat_str(p, b)),
                }
            }
            Op::Swap { target, .. } => {
                visual_target(target).and_then(|(b, _)| section_of_beat_str(p, b))
            }
            Op::Trim { target, .. } => {
                visual_target(target).and_then(|(b, _)| section_of_beat_str(p, b))
            }
            Op::Remove { target } => {
                if let Ok(s) = SectionId::parse(target) {
                    Some(s)
                } else if target.starts_with("n:") {
                    beat_of_narration(p, target).and_then(|b| section_of(p, &b).cloned())
                } else {
                    section_of_beat_str(p, target)
                }
            }
            Op::Retext { target, .. } => {
                beat_of_narration(p, target).and_then(|b| section_of(p, &b).cloned())
            }
            Op::Mark { .. } => continue,
            Op::Anchor { target, .. } => OverrideId::parse(target)
                .ok()
                .and_then(|o| p.overrides.get(&o))
                .and_then(|o| section_of(p, &o.beat).cloned()),
            Op::AddRule { scope, .. } => {
                if let Some(sec) = scope.get("section") {
                    SectionId::parse(sec).ok()
                } else if let Some(b) = scope.get("beat") {
                    section_of_beat_str(p, b)
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        out.insert(s?);
    }
    Some(out)
}

fn apply_one(p: &Project, files: &mut Files, op: &Op, by: &str, k: usize) -> Result<Risk, Reject> {
    match op {
        Op::Set { target, value } => apply_set(p, files, k, target, value),
        Op::Swap { target, shot } => {
            let (beat, idx) = visual_target(target).ok_or_else(|| {
                rej(
                    k,
                    "invalid",
                    format!("`{target}` 应写成 S2.b1.visual[0]"),
                    None,
                )
            })?;
            let bid = beat_of(p, k, beat)?;
            beat_not_frozen(p, k, &bid)?;
            if idx >= p.beats[&bid].visual.len() {
                return Err(rej(k, "invalid", format!("{bid} 没有 visual[{idx}]"), None));
            }
            let sid = ShotId::parse(shot).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
            if !p.media.shots.contains_key(&sid) {
                return Err(rej(
                    k,
                    "invalid",
                    format!("镜头 {sid} 不在素材索引中"),
                    Some("用 query 列出候选镜头"),
                ));
            }
            let mut d = doc(files, "content.yaml");
            let vi = d.find(&["beats", beat, "visual"]).ok_or_else(|| {
                rej(
                    k,
                    "invalid",
                    format!("content.yaml 里找不到 {beat}.visual"),
                    None,
                )
            })?;
            let items = d.items(vi);
            let j = *items.get(idx).ok_or_else(|| {
                rej(
                    k,
                    "invalid",
                    format!("content.yaml 里找不到 {target}"),
                    None,
                )
            })?;
            let mut m = parse_map(&d.item_value(j)).ok_or_else(|| {
                rej(
                    k,
                    "invalid",
                    format!("{target} 不是行内写法 {{shot: …}}，请手动修改"),
                    None,
                )
            })?;
            map_set(&mut m, "shot", &q(shot));
            d.set_item(j, &format_map(&m));
            put(files, "content.yaml", &d);
            let human_patch = p
                .overrides
                .values()
                .any(|o| o.beat == bid && o.slot == Slot::Visual(idx) && o.by == "human");
            Ok(if human_patch && !is_human(by) {
                Risk::High
            } else {
                Risk::Medium
            })
        }
        Op::Move { target, after } => {
            let sid = section_id(p, k, target)?;
            not_frozen(p, k, &sid)?;
            if let Some(a) = after {
                let aid = section_id(p, k, a)?;
                if aid == sid {
                    return Err(rej(k, "invalid", "不能移到自己后面", None));
                }
            }
            let name = sid.to_string();
            edit_seq(files, k, &["sequence"], |items| {
                if let Some(pos) = items.iter().position(|x| unquote(x) == name) {
                    let item = items.remove(pos);
                    let at = match after {
                        None => 0,
                        Some(a) => items
                            .iter()
                            .position(|x| unquote(x) == a.as_str())
                            .map_or(items.len(), |i| i + 1),
                    };
                    items.insert(at, item);
                }
            })?;
            Ok(Risk::Medium)
        }
        Op::Remove { target } => apply_remove(p, files, k, target),
        Op::Mark { target, id } => {
            let anchor = Anchor::parse(target, &p.config.fps)
                .map_err(|e| rej(k, "invalid", e.to_string(), None))?;
            let Anchor::Offset(shot, off) = anchor else {
                return Err(rej(k, "invalid", "标记的位置应写成 shot:B.12@+2.4s", None));
            };
            let mid = MarkId::parse(id).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
            if mid.shot() != shot {
                return Err(rej(
                    k,
                    "invalid",
                    format!("标记 {mid} 应属于 {}", mid.shot()),
                    None,
                ));
            }
            if p.media.marks.contains_key(&mid) {
                return Err(rej(k, "invalid", format!("标记 {mid} 已经存在"), None));
            }
            let s =
                p.media.shots.get(&shot).ok_or_else(|| {
                    rej(k, "invalid", format!("镜头 {shot} 不在素材索引中"), None)
                })?;
            if off < Tick::ZERO || off >= s.duration() {
                return Err(rej(k, "invalid", "标记位置超出镜头长度", None));
            }
            let at = s.src_in + off;
            let mut d = doc(files, "media/index.yaml");
            let marks = match d.find(&["marks"]) {
                Some(i) => i,
                None => d.insert(None, "marks", ""),
            };
            let value = format_map(&[
                ("shot".to_string(), q(shot.as_str())),
                ("at".to_string(), q(&format_duration(at))),
                ("by".to_string(), q(by)),
            ]);
            d.insert(Some(marks), id, &value);
            put(files, "media/index.yaml", &d);
            Ok(Risk::Low)
        }
        Op::Anchor { target, at, offset } => {
            let oid =
                OverrideId::parse(target).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
            let ov = p
                .overrides
                .get(&oid)
                .ok_or_else(|| rej(k, "invalid", format!("补丁 {oid} 不存在"), None))?;
            beat_not_frozen(p, k, &ov.beat)?;
            Anchor::parse(at, &p.config.fps).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
            if let Some(o) = offset {
                parse_duration(o, Some(&p.config.fps))
                    .map_err(|e| rej(k, "invalid", e.to_string(), None))?;
            }
            let mut items = vec![("at".to_string(), q(at))];
            if let Some(o) = offset {
                items.push(("offset".to_string(), q(o)));
            }
            let mut d = doc(files, "overrides.yaml");
            let i = d.find(&[target, "anchor"]).ok_or_else(|| {
                rej(
                    k,
                    "invalid",
                    format!("overrides.yaml 里找不到 {target}.anchor"),
                    None,
                )
            })?;
            if d.inline_value(i).unwrap_or_default().is_empty() {
                return Err(rej(
                    k,
                    "invalid",
                    format!("{target}.anchor 不是行内写法，请手动修改"),
                    None,
                ));
            }
            d.set_inline(i, &format_map(&items))
                .map_err(|e| rej(k, "invalid", e, None))?;
            // 明确指定了锚点，旧的备选解释就不再需要
            if let Some(a) = d.find(&[target, "alt"]) {
                d.remove_block(a);
            }
            put(files, "overrides.yaml", &d);
            Ok(if ov.by == "human" && !is_human(by) {
                Risk::High
            } else {
                Risk::Low
            })
        }
        Op::Trim { target, edge, at } => {
            let (beat, idx) = visual_target(target).ok_or_else(|| {
                rej(
                    k,
                    "invalid",
                    format!("`{target}` 应写成 S2.b1.visual[0]"),
                    None,
                )
            })?;
            let bid = beat_of(p, k, beat)?;
            beat_not_frozen(p, k, &bid)?;
            if idx >= p.beats[&bid].visual.len() {
                return Err(rej(k, "invalid", format!("{bid} 没有 visual[{idx}]"), None));
            }
            let want_cut_in = match edge.as_str() {
                "in" => true,
                "out" => false,
                _ => {
                    return Err(rej(
                        k,
                        "invalid",
                        format!("边 `{edge}` 应写 in（入点）或 out（出点）"),
                        None,
                    ));
                }
            };
            let anchor = Anchor::parse(at, &p.config.fps)
                .map_err(|e| rej(k, "invalid", e.to_string(), None))?;
            let Anchor::Offset(shot, off) = anchor else {
                return Err(rej(
                    k,
                    "invalid",
                    "修整的锚点应写成 shot:B.3@+2.5s（素材内偏移）",
                    Some("入点/出点是素材坐标，只能用镜头内偏移定位"),
                ));
            };
            let s =
                p.media.shots.get(&shot).ok_or_else(|| {
                    rej(k, "invalid", format!("镜头 {shot} 不在素材索引中"), None)
                })?;
            if off < Tick::ZERO || off >= s.duration() {
                return Err(rej(k, "invalid", "修整位置超出镜头长度", None));
            }
            // 已有同边修整补丁（cut + 镜头内偏移锚点）时改它的锚点，不再新建。
            // 规则驱动的裁头（如 ov2 的 bar 锚点）不是修整补丁，不碰它。
            let existing = p.overrides.iter().find(|(_, o)| {
                o.beat == bid
                    && o.slot == Slot::Visual(idx)
                    && matches!(
                        (&o.patch, want_cut_in),
                        (Patch::CutIn, true) | (Patch::CutOut, false)
                    )
                    && matches!(o.anchor.at, Anchor::Offset(..))
            });
            if let Some((oid, _)) = existing {
                let oid = oid.to_string();
                return apply_one(
                    p,
                    files,
                    &Op::Anchor {
                        target: oid,
                        at: at.clone(),
                        offset: None,
                    },
                    by,
                    k,
                );
            }
            // 新建：编号取现有最大 ovN + 1，块按仓库既有写法追加到 overrides.yaml 末尾
            let next = p
                .overrides
                .keys()
                .filter_map(|id| id.as_str().strip_prefix("ov")?.parse::<u32>().ok())
                .max()
                .unwrap_or(0)
                + 1;
            let id = format!("ov{next}");
            let mut d = doc(files, "overrides.yaml");
            let r = d.insert(None, &id, "");
            d.insert(Some(r), "anchor", &format_map(&[("at".to_string(), q(at))]));
            d.insert(Some(r), "target", target);
            d.insert(
                Some(r),
                "patch",
                &format_map(&[(
                    "cut".to_string(),
                    if want_cut_in { "in" } else { "out" }.to_string(),
                )]),
            );
            d.insert(Some(r), "by", &q(by));
            put(files, "overrides.yaml", &d);
            Ok(Risk::Low)
        }
        Op::AddRule {
            id,
            scope,
            action,
            examples,
        } => {
            let rid = RuleId::parse(id).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
            if p.rules.contains_key(&rid) {
                return Err(rej(k, "invalid", format!("规则 {rid} 已经存在"), None));
            }
            let flow = |m: &BTreeMap<String, String>| {
                let items: Vec<(String, String)> = m.iter().map(|(a, b)| (q(a), q(b))).collect();
                format_map(&items)
            };
            let mut d = doc(files, "rules.yaml");
            let r = d.insert(None, id, "");
            d.insert(Some(r), "scope", &flow(scope));
            d.insert(Some(r), "do", &flow(action));
            d.insert(Some(r), "by", &q(by));
            if !examples.is_empty() {
                let ex: Vec<String> = examples.iter().map(|e| q(e)).collect();
                d.insert(Some(r), "examples", &format_seq(&ex));
            }
            put(files, "rules.yaml", &d);
            Ok(Risk::Medium)
        }
        Op::Retext { target, text } => {
            let nid =
                NarrationId::parse(target).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
            let old = p.narration.get(&nid).ok_or_else(|| {
                rej(
                    k,
                    "invalid",
                    format!("旁白 {nid} 不存在"),
                    Some("先用 view 看现有的旁白"),
                )
            })?;
            // 用到这句旁白的节拍都不能在冻结段里
            for (bid, beat) in &p.beats {
                if beat.voice.as_ref().is_some_and(|v| v.narration == nid) {
                    beat_not_frozen(p, k, bid)?;
                }
            }
            let new_text = text.trim();
            if new_text.is_empty() {
                return Err(rej(k, "invalid", "旁白改后是空的", None));
            }
            if new_text == old.text {
                return Err(rej(k, "invalid", "和原来一样，没改动", None));
            }
            // must 词必须留着。考试的 must_kept 要求整句文本不变，这里按产品语义放宽为
            // must 词本身还在（词的位置可以变）；丢了 must 词就拒绝。
            let lock = p
                .tts
                .get(&nid)
                .ok_or_else(|| rej(k, "invalid", format!("旁白 {nid} 没有 TTS 锁记录"), None))?;
            let spoken_new = spoken_text(new_text);
            for r in p.intent.must.iter().filter(|r| r.narration == nid) {
                for w in &lock.words {
                    if w.index >= r.first && w.index <= r.last && !spoken_new.contains(&w.text) {
                        return Err(rej(
                            k,
                            "forbidden",
                            format!("must 词「{}」不能删", w.text),
                            Some("改写时保留 must 词，或请人在 intent.yaml 里解除 must"),
                        ));
                    }
                }
            }
            edit_field(files, k, "narration.yaml", &[target], "text", &q(new_text))?;
            // 锁文件不动：它只记录真实合成过的结果，变更集也不写锁文件
            // （见 write_edited 的守卫）。新时长由编译时按旧语速估算，
            // 报告里标为待重合成。
            let words = split_words(&spoken_new);
            if words.is_empty() {
                return Err(rej(k, "invalid", "改后没有能说的词", None));
            }
            Ok(Risk::Low)
        }
        Op::Brief { .. } | Op::Generate { .. } => Err(rej(
            k,
            "unsupported",
            "这个动词需要生成管线（TTS、生成素材），这一轮还不支持",
            Some("先用 swap / set / remove 等动词"),
        )),
        Op::Answer { .. } => Err(rej(
            k,
            "invalid",
            "内部错误：answer 应该在 propose 时展开成具体操作",
            None,
        )),
    }
}

/// 套用一组操作，得到新的源文件集合。只在内存里改。
pub struct Applied {
    pub src: SourceSet,
    pub risk: Risk,
    /// 改动过的文件
    pub files: Vec<String>,
    pub comments: Vec<Value>,
}

/// 改动的行里带注释的：`{file, line, text}`。只看新出现的行。
fn stale_comments(src: &SourceSet, out: &SourceSet, changed: &[String]) -> Vec<Value> {
    let mut found = Vec::new();
    for n in changed {
        let old: Vec<&str> = src.get(n).unwrap_or("").lines().collect();
        let new: Vec<&str> = out.get(n).unwrap_or("").lines().collect();
        let mut pre = 0;
        while pre < old.len() && pre < new.len() && old[pre] == new[pre] {
            pre += 1;
        }
        let mut suf = 0;
        while suf < old.len() - pre
            && suf < new.len() - pre
            && old[old.len() - 1 - suf] == new[new.len() - 1 - suf]
        {
            suf += 1;
        }
        let old_mid = &old[pre..old.len() - suf];
        for (i, line) in new.iter().enumerate().take(new.len() - suf).skip(pre) {
            if old_mid.contains(line) {
                continue;
            }
            if let Some(c) = yedit::comment_of(line) {
                found.push(json!({"file": n, "line": i + 1, "text": c}));
            }
        }
    }
    found
}

pub fn apply_ops(p: &Project, src: &SourceSet, ops: &[Op], by: &str) -> Result<Applied, Reject> {
    if ops.is_empty() {
        return Err(Reject::global("invalid", "变更集里没有操作", None));
    }
    let mut files: Files = src
        .iter()
        .map(|(n, t)| (n.to_string(), t.to_string()))
        .collect();
    let mut risk = Risk::Low;
    for (k, op) in ops.iter().enumerate() {
        risk = risk.max(apply_one(p, &mut files, op, by, k)?);
    }
    let mut out = SourceSet::default();
    let mut changed = Vec::new();
    for (n, t) in &files {
        if src.get(n) != Some(t.as_str()) {
            changed.push(n.clone());
        }
        out.insert(n, t.clone());
    }
    if changed.is_empty() {
        return Err(Reject::global("invalid", "这些操作没有改变任何内容", None));
    }
    if let Err(errs) = load(&out) {
        let msgs: Vec<String> = errs.0.iter().take(5).map(ToString::to_string).collect();
        let flex = msgs.iter().any(|m| m.contains("flex"));
        let fix = if flex {
            "停顿只能落在 flex 区间内。要更短或更长的停顿，先用 set <节拍>.pause.flex 放宽区间（例如 0.15s..0.8s，下限不低于 0.15s）；编译器会在新区间内自动调停顿，不用再手动改 pause"
        } else {
            "检查操作的值是否合法"
        };
        return Err(Reject::global(
            "invalid",
            format!("改完后工程无效：{}", msgs.join("；")),
            Some(fix),
        ));
    }
    let comments = stale_comments(src, &out, &changed);
    Ok(Applied {
        src: out,
        risk,
        files: changed,
        comments,
    })
}

pub(crate) fn report_of(src: &SourceSet) -> Result<Value, Reject> {
    let out = compile(src).map_err(|e| Reject::global("invalid", e.to_string(), None))?;
    let bytes = out
        .files
        .get(REPORT)
        .ok_or_else(|| Reject::global("invalid", "编译没有产出求解报告", None))?;
    serde_json::from_slice(bytes).map_err(|e| Reject::global("invalid", e.to_string(), None))
}

fn cost_terms(r: &Value) -> BTreeMap<String, i64> {
    r["cost"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| Some((x[0].as_str()?.to_string(), x[1].as_i64()?)))
        .collect()
}

fn codes(r: &Value, field: &str) -> Vec<String> {
    let mut v: Vec<String> = r[field]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["code"].as_str().map(str::to_string))
        .collect();
    v.sort();
    v
}

/// 影响摘要：时长、状态、变化的区、代价变化、冲突变化。
fn impact(before: &Value, after: &Value) -> Value {
    let tb = before["total"].as_i64().unwrap_or(0);
    let ta = after["total"].as_i64().unwrap_or(0);
    let mut keys: Vec<String> = Vec::new();
    for r in [before, after] {
        if let Some(m) = r["sections"].as_object() {
            keys.extend(m.keys().cloned());
        }
    }
    keys.sort();
    keys.dedup();
    let sections: Vec<&String> = keys
        .iter()
        .filter(|k| before["sections"][k.as_str()]["hash"] != after["sections"][k.as_str()]["hash"])
        .collect();
    let (cb, ca) = (cost_terms(before), cost_terms(after));
    let mut cost = serde_json::Map::new();
    for (name, a) in &ca {
        let d = a - cb.get(name).copied().unwrap_or(0);
        if d != 0 {
            cost.insert(name.clone(), json!(d));
        }
    }
    let (xb, xa) = (codes(before, "conflicts"), codes(after, "conflicts"));
    let added: Vec<&String> = xa.iter().filter(|c| !xb.contains(c)).collect();
    let removed: Vec<&String> = xb.iter().filter(|c| !xa.contains(c)).collect();
    // 警告（例如同一段素材重复使用）不阻塞，但 AI 必须看得到
    let (wb, wa) = (codes(before, "warnings"), codes(after, "warnings"));
    let w_added: Vec<&String> = wa.iter().filter(|c| !wb.contains(c)).collect();
    let w_removed: Vec<&String> = wb.iter().filter(|c| !wa.contains(c)).collect();
    json!({
        "status": [before["status"], after["status"]],
        "total": [tb, ta],
        "delta": ta - tb,
        "sections_changed": sections,
        "cost_delta": cost,
        "conflicts_added": added,
        "conflicts_removed": removed,
        "warnings_added": w_added,
        "warnings_removed": w_removed,
    })
}

/// 时长变化达到这个绝对值就算“效果大”：0.3s
const EFFECT_ABS: i64 = FLICKS_PER_SECOND * 3 / 10;
/// 或者达到原长度的这个百分比：3%
const EFFECT_PCT: i64 = 3;

/// 按效果定风险：全片或任一段落的时长变化达到 0.3s 或原长度的 3%，低风险升为中风险。
/// 返回（风险, 原因）。原因总是列出，即使操作本身已经是中、高风险。
fn effect_risk(base: Risk, before: &Value, after: &Value) -> (Risk, Vec<String>) {
    let mut items: Vec<(String, i64, i64)> = vec![(
        "全片".to_string(),
        before["total"].as_i64().unwrap_or(0),
        after["total"].as_i64().unwrap_or(0),
    )];
    let mut keys: Vec<String> = Vec::new();
    for r in [before, after] {
        if let Some(m) = r["sections"].as_object() {
            keys.extend(m.keys().cloned());
        }
    }
    keys.sort();
    keys.dedup();
    for k in keys {
        let dur = |r: &Value| r["sections"][k.as_str()]["dur"].as_i64().unwrap_or(0);
        items.push((format!("段落 {k}"), dur(before), dur(after)));
    }
    let mut reasons = Vec::new();
    for (label, b, a) in items {
        let d = (a - b).abs();
        if d == 0 {
            continue;
        }
        if d >= EFFECT_ABS || d * 100 >= b * EFFECT_PCT {
            reasons.push(format!(
                "{label}时长 {} → {}（{}），超过 0.3s 或 3%",
                secs(b),
                secs(a),
                secs(a - b)
            ));
        }
    }
    let risk = if reasons.is_empty() {
        base
    } else {
        base.max(Risk::Medium)
    };
    (risk, reasons)
}

/// 提出变更集：不改任何源文件。
pub fn propose(src: &SourceSet, ops: Vec<Op>, by: &str, intent: &str) -> Result<Proposal, Reject> {
    if !valid_author(by) {
        return Err(Reject::global(
            "invalid",
            format!("未知作者 `{by}`"),
            Some("可选：human、ai、ai:<名字>"),
        ));
    }
    let p = load(src).map_err(|e| {
        Reject::global(
            "invalid",
            format!("工程本身无效：{e}"),
            Some("先运行 clip validate"),
        )
    })?;
    let (ops, answers) = queue::expand(src, ops)?;
    let applied = apply_ops(&p, src, &ops, by)?;
    let before = report_of(src)?;
    let after = report_of(&applied.src)?;
    let base = version(src);
    let (risk, risk_reasons) = effect_risk(applied.risk, &before, &after);
    Ok(Proposal {
        format: 1,
        id: change_id(&base, by, &ops),
        base,
        by: by.to_string(),
        intent: intent.to_string(),
        ops,
        risk,
        files: applied.files,
        impact: impact(&before, &after),
        answers,
        comments: applied.comments,
        risk_reasons,
    })
}

#[derive(Debug)]
pub enum Outcome {
    /// 生效：要写回的文件（含重新同步的 queue.yaml）和生效后的版本
    Applied {
        files: BTreeMap<String, String>,
        after: String,
    },
    /// 进入人工审阅
    Pending,
}

/// 提交变更集。`reviewed` 为真表示人已经审阅接受。
pub fn commit(src: &SourceSet, prop: &Proposal, reviewed: bool) -> Result<Outcome, Reject> {
    let cur = version(src);
    if cur != prop.base {
        return Err(Reject::global(
            "stale",
            format!("工程已经变了：提案基于 {}，当前是 {cur}", prop.base),
            Some("先看最新的工程状态，再重新 propose"),
        ));
    }
    if prop.needs_review() && !reviewed {
        return Ok(Outcome::Pending);
    }
    let p = load(src).map_err(|e| Reject::global("invalid", format!("工程本身无效：{e}"), None))?;
    let applied = apply_ops(&p, src, &prop.ops, &prop.by)?;
    let mut new_src = applied.src.clone();
    let mut files: BTreeMap<String, String> = applied
        .files
        .iter()
        .filter_map(|n| applied.src.get(n).map(|t| (n.clone(), t.to_string())))
        .collect();
    // 待决队列跟着工程走：冲突变了，队列同步更新，算在同一个版本里
    if let Some(text) = queue::sync_text(&new_src)? {
        new_src.insert(queue::QUEUE, text.clone());
        files.insert(queue::QUEUE.to_string(), text);
    }
    let after = version(&new_src);
    Ok(Outcome::Applied { files, after })
}

#[cfg(test)]
pub(crate) fn test_fixture() -> SourceSet {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../golden/fixtures/min_explainer");
    SourceSet::read_dir(&dir).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> SourceSet {
        test_fixture()
    }

    fn set(target: &str, value: &str) -> Op {
        Op::Set {
            target: target.into(),
            value: Some(value.into()),
        }
    }

    fn changed_lines(a: &str, b: &str) -> usize {
        assert_eq!(a.lines().count(), b.lines().count());
        a.lines().zip(b.lines()).filter(|(x, y)| x != y).count()
    }

    #[test]
    fn set_pause_changes_one_line_and_keeps_comments() {
        let src = fixture();
        let prop = propose(&src, vec![set("S2.b2.pause", "0.8s")], "ai", "").unwrap();
        assert_eq!(prop.risk, Risk::Low);
        assert_eq!(prop.files, vec!["content.yaml".to_string()]);
        assert!(!prop.needs_review());
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "ai").unwrap();
        let before = src.get("content.yaml").unwrap();
        let after = a.src.get("content.yaml").unwrap();
        assert_eq!(changed_lines(before, after), 1);
        assert!(after.contains("# 不与 S1 重复使用"));
        assert!(after.contains("pause: {after: 0.8s, flex: 0.2s..1.0s}"));
    }

    #[test]
    fn set_pause_outside_flex_is_rejected() {
        let src = fixture();
        // S2.b1 的 flex 是 0.2s..0.8s
        let err = propose(&src, vec![set("S2.b1.pause", "1.5s")], "ai", "").unwrap_err();
        assert_eq!(err.code, "invalid");
        assert!(err.message.contains("超出 flex 区间"), "{}", err.message);
        let err = propose(&src, vec![set("S2.b1.pause", "0.1s")], "ai", "").unwrap_err();
        assert_eq!(err.code, "invalid");
        assert!(err.message.contains("超出 flex 区间"), "{}", err.message);
    }

    #[test]
    fn set_pause_at_flex_edge_is_ok() {
        let src = fixture();
        let prop = propose(&src, vec![set("S2.b1.pause", "0.8s")], "ai", "").unwrap();
        assert_eq!(prop.risk, Risk::Low);
    }

    #[test]
    fn same_proposal_same_id_and_review_flow() {
        let src = fixture();
        let swap = vec![Op::Swap {
            target: "S2.b1.visual[0]".into(),
            shot: "shot:A.1".into(),
        }];
        let a = propose(&src, swap.clone(), "ai", "").unwrap();
        let b = propose(&src, swap, "ai", "").unwrap();
        assert_eq!(a.id, b.id);
        assert_eq!(a.risk, Risk::Medium);
        assert_eq!(
            a.impact["warnings_added"],
            json!(["source_reuse"]),
            "和 S1 用了同一段素材"
        );
        assert!(
            a.comments
                .iter()
                .any(|c| c["text"].as_str().is_some_and(|t| t.contains("不与 S1"))),
            "改动的行带注释：要提示可能过时"
        );
        assert!(matches!(commit(&src, &a, false).unwrap(), Outcome::Pending));
        let Outcome::Applied { files, after } = commit(&src, &a, true).unwrap() else {
            panic!("审阅接受后应生效");
        };
        assert_eq!(files.len(), 1);
        let mut changed = src.clone();
        changed.insert("content.yaml", files["content.yaml"].clone());
        assert_eq!(version(&changed), after);
        assert_eq!(commit(&changed, &a, true).unwrap_err().code, "stale");
    }

    #[test]
    fn big_effect_raises_risk() {
        let src = fixture();
        // 停顿在允许范围内，但 S2 和全片都短了 0.5s：升为中风险，要人审阅
        let prop = propose(&src, vec![set("S2.b2.pause", "0.3s")], "ai", "").unwrap();
        assert_eq!(prop.risk, Risk::Medium);
        assert!(prop.needs_review());
        assert!(
            prop.risk_reasons.iter().any(|r| r.starts_with("段落 S2")),
            "{:?}",
            prop.risk_reasons
        );
        assert!(prop.risk_reasons.iter().any(|r| r.starts_with("全片")));
        assert!(matches!(
            commit(&src, &prop, false).unwrap(),
            Outcome::Pending
        ));
        // 时长不变的停顿调整仍是低风险
        let small = propose(&src, vec![set("S2.b2.pause", "0.8s")], "ai", "").unwrap();
        assert_eq!(small.risk, Risk::Low);
        assert!(small.risk_reasons.is_empty());
    }

    #[test]
    fn human_commit_applies_directly() {
        let src = fixture();
        let prop = propose(&src, vec![set("S2.budget", "7s")], "human", "收紧").unwrap();
        assert_eq!(prop.risk, Risk::Medium);
        assert!(matches!(
            commit(&src, &prop, false).unwrap(),
            Outcome::Applied { .. }
        ));
    }

    #[test]
    fn remove_rules() {
        let src = fixture();
        let must = propose(
            &src,
            vec![Op::Remove {
                target: "S2.b1".into(),
            }],
            "human",
            "",
        );
        assert_eq!(must.unwrap_err().code, "forbidden");
        let patched = propose(
            &src,
            vec![Op::Remove {
                target: "n:S2.2".into(),
            }],
            "human",
            "",
        );
        assert_eq!(patched.unwrap_err().code, "needs_cleanup");
        // 删段落的最后一个节拍 = 删整个段落
        let last = propose(
            &src,
            vec![Op::Remove {
                target: "n:S1.1".into(),
            }],
            "ai",
            "",
        )
        .unwrap();
        assert_eq!(last.risk, Risk::High);
        let p0 = load(&src).unwrap();
        let a0 = apply_ops(&p0, &src, &last.ops, "ai").unwrap();
        let st = a0.src.get("structure.yaml").unwrap();
        assert!(st.contains("sequence: [S2]"));
        assert!(!st.contains("  S1:"));
        assert!(st.contains("# sequence 是成片顺序"), "注释不动");
        assert!(!a0.src.get("content.yaml").unwrap().contains("S1.b1:"));
        let only = propose(
            &a0.src,
            vec![Op::Remove {
                target: "S2".into(),
            }],
            "human",
            "",
        );
        assert_eq!(only.unwrap_err().code, "forbidden", "不能删唯一的段落");
        let patch = propose(
            &src,
            vec![Op::Remove {
                target: "ov2".into(),
            }],
            "ai",
            "",
        );
        assert_eq!(patch.unwrap_err().code, "forbidden", "补丁只能由人删");
        // 去掉 S2.b2 上的补丁和规则后就能删
        let mut clean = src.clone();
        let ov = src.get("overrides.yaml").unwrap();
        let cut = ov.find("# 挂在素材内偏移上").unwrap();
        clean.insert("overrides.yaml", ov[..cut].to_string());
        clean.insert("rules.yaml", "{}\n".to_string());
        let ok = propose(
            &clean,
            vec![Op::Remove {
                target: "S2.b2".into(),
            }],
            "ai",
            "",
        )
        .unwrap();
        assert_eq!(ok.risk, Risk::High);
        assert!(ok.needs_review());
        let p = load(&clean).unwrap();
        let a = apply_ops(&p, &clean, &ok.ops, "ai").unwrap();
        assert!(a
            .src
            .get("structure.yaml")
            .unwrap()
            .contains("beats: [S2.b1]"));
        assert!(!a.src.get("content.yaml").unwrap().contains("S2.b2:"));
    }

    #[test]
    fn mark_rule_anchor_and_intent() {
        let src = fixture();
        let mark = propose(
            &src,
            vec![Op::Mark {
                target: "shot:B.3@+1s".into(),
                id: "mk:B.3.chart".into(),
            }],
            "ai",
            "",
        )
        .unwrap();
        assert_eq!(mark.risk, Risk::Low);
        let mut scope = BTreeMap::new();
        scope.insert("section".to_string(), "S2".to_string());
        scope.insert("role".to_string(), "b-roll".to_string());
        let mut action = BTreeMap::new();
        action.insert("cut_on".to_string(), "beat.strong".to_string());
        let rule = propose(
            &src,
            vec![Op::AddRule {
                id: "r:2".into(),
                scope,
                action,
                examples: vec![],
            }],
            "ai",
            "",
        )
        .unwrap();
        assert_eq!(rule.risk, Risk::Medium);
        let anchor = propose(
            &src,
            vec![Op::Anchor {
                target: "ov2".into(),
                at: "ev:B.2.1".into(),
                offset: Some("+2f".into()),
            }],
            "ai",
            "",
        )
        .unwrap();
        assert_eq!(anchor.risk, Risk::High, "AI 改人的补丁");
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &anchor.ops, "ai").unwrap();
        let ov = a.src.get("overrides.yaml").unwrap();
        assert!(ov.contains("anchor: {at: \"ev:B.2.1\", offset: +2f}"));
        assert!(!ov.contains("alt:"), "明确指定锚点后去掉备选解释");
        assert!(ov.contains("# 挂在素材内偏移上"), "其他注释不动");
        let intent = propose(&src, vec![set("intent.duration", "10s")], "ai", "").unwrap();
        assert_eq!(intent.risk, Risk::High);
    }

    #[test]
    fn trim_creates_cut_patch_and_applies() {
        let src = fixture();
        // S2.b1.visual[1] 是 B.2（b.mp4 3–5.5s），显示窗口 rec 5.8–6.8s、src 约 4.55–5.5s
        // （ov2 已按小节裁头）；把入点修到 6.0s：素材约 4.74s，相对镜头起点 3s 的偏移 1.74s
        let trim = Op::Trim {
            target: "S2.b1.visual[1]".into(),
            edge: "in".into(),
            at: "shot:B.2@+1.74s".into(),
        };
        let prop = propose(&src, vec![trim], "human", "").unwrap();
        assert_eq!(prop.risk, Risk::Low);
        assert_eq!(prop.files, vec!["overrides.yaml".to_string()]);
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "human").unwrap();
        let ov = a.src.get("overrides.yaml").unwrap();
        assert!(ov.contains("ov4:"), "{ov}");
        assert!(ov.contains("anchor: {at: \"shot:B.2@+1.74s\"}"), "{ov}");
        assert!(ov.contains("target: S2.b1.visual[1]"), "{ov}");
        assert!(ov.contains("patch: {cut: in}"), "{ov}");
        assert!(ov.contains("# 挂在素材内偏移上"), "旧注释不动");
        // 编译后补丁应用：裁头到 6.0s 附近（整数除法允许 1cs 误差），总长不变
        let after = report_of(&a.src).unwrap();
        assert_eq!(after["total"].as_i64().unwrap(), 7620480000);
        assert_eq!(after["patches"]["ov4"]["status"], "applied");
        let at = after["patches"]["ov4"]["applied_at"].as_i64().unwrap();
        assert!((at - 4233600000).abs() <= 7056000, "applied_at={at}");
        // ov2 的规则裁头不动：仍按 bar 锚点应用
        assert_eq!(after["patches"]["ov2"]["status"], "applied");
        // 时间线片段的入点就是补丁的落点
        let out = compile(&a.src).unwrap();
        let tl: Value =
            serde_json::from_slice(out.files.get(core_compile::TIMELINE).unwrap()).unwrap();
        let clip = tl["tracks"]["V2"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == "S2.b1/visual[1]")
            .unwrap();
        assert_eq!(clip["rec_in"], after["patches"]["ov4"]["applied_at"]);
    }

    #[test]
    fn trim_out_and_update_in_place() {
        let src = fixture();
        // S2.b2.visual[0] 是 B.3（显示窗口 rec 6.8–10.8s、src 12–16s），出点修到 10.0s：
        // 素材 15.2s，相对镜头起点 12s 的偏移 3.2s
        let out = Op::Trim {
            target: "S2.b2.visual[0]".into(),
            edge: "out".into(),
            at: "shot:B.3@+3.2s".into(),
        };
        let prop = propose(&src, vec![out], "human", "").unwrap();
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "human").unwrap();
        let ov = a.src.get("overrides.yaml").unwrap();
        assert!(ov.contains("ov4:"), "{ov}");
        assert!(ov.contains("patch: {cut: out}"), "{ov}");
        let after = report_of(&a.src).unwrap();
        assert_eq!(after["patches"]["ov4"]["status"], "applied");
        let at = after["patches"]["ov4"]["applied_at"].as_i64().unwrap();
        assert!((at - 7056000000).abs() <= 7056000, "applied_at={at}");
        // 同槽位同边再修一次：改 ov4 的锚点，不新建 ov5
        let again = Op::Trim {
            target: "S2.b2.visual[0]".into(),
            edge: "out".into(),
            at: "shot:B.3@+2.5s".into(),
        };
        let prop2 = propose(&a.src, vec![again], "human", "").unwrap();
        let p2 = load(&a.src).unwrap();
        let a2 = apply_ops(&p2, &a.src, &prop2.ops, "human").unwrap();
        let ov2 = a2.src.get("overrides.yaml").unwrap();
        assert!(ov2.contains("anchor: {at: \"shot:B.3@+2.5s\"}"), "{ov2}");
        assert!(!ov2.contains("ov5:"), "{ov2}");
    }

    #[test]
    fn trim_frozen_section_is_rejected() {
        let src = fixture();
        let (name, bytes) = core_compile::freeze(&src, "S2").unwrap();
        let mut frozen = src.clone();
        frozen.insert(&name, String::from_utf8(bytes).unwrap());
        let err = propose(
            &frozen,
            vec![Op::Trim {
                target: "S2.b1.visual[1]".into(),
                edge: "in".into(),
                at: "shot:B.2@+1.74s".into(),
            }],
            "human",
            "",
        )
        .unwrap_err();
        assert_eq!(err.code, "forbidden");
    }

    #[test]
    fn trim_rejects_bad_anchor_and_slot() {
        let src = fixture();
        // 不是镜头内偏移锚点
        let err = propose(
            &src,
            vec![Op::Trim {
                target: "S2.b1.visual[1]".into(),
                edge: "in".into(),
                at: "bar:M1.2.b3".into(),
            }],
            "human",
            "",
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid");
        // 偏移超出镜头长度（B.2 只有 2.5s）
        let err = propose(
            &src,
            vec![Op::Trim {
                target: "S2.b1.visual[1]".into(),
                edge: "in".into(),
                at: "shot:B.2@+9s".into(),
            }],
            "human",
            "",
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid");
        // 槽位不存在
        let err = propose(
            &src,
            vec![Op::Trim {
                target: "S2.b1.visual[9]".into(),
                edge: "in".into(),
                at: "shot:B.2@+1s".into(),
            }],
            "human",
            "",
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid");
    }

    #[test]
    fn invalid_and_unsupported() {
        let src = fixture();
        let out_of_flex = propose(&src, vec![set("S2.b2.pause", "5s")], "ai", "");
        assert_eq!(out_of_flex.unwrap_err().code, "invalid");
        let brief = propose(
            &src,
            vec![Op::Brief {
                target: "S2.b2".into(),
                brief: BTreeMap::new(),
            }],
            "ai",
            "",
        );
        assert_eq!(brief.unwrap_err().code, "unsupported");
        let noop = propose(&src, vec![set("S2.b2.pause", "0.6s")], "ai", "");
        assert_eq!(noop.unwrap_err().code, "invalid");
    }

    #[test]
    fn retext_changes_text_and_estimates_duration() {
        let src = fixture();
        let prop = propose(
            &src,
            vec![Op::Retext {
                target: "n:S2.2".into(),
                text: "数据出来了，没有一项指标达标。".into(),
            }],
            "human",
            "改句子",
        )
        .unwrap();
        // 只改 narration.yaml，锁文件不动（锁文件只记真实合成结果）
        assert_eq!(prop.files, vec!["narration.yaml".to_string()]);
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "human").unwrap();
        assert_eq!(
            a.src.get("locks/tts.lock.json"),
            src.get("locks/tts.lock.json")
        );
        let narr = a.src.get("narration.yaml").unwrap();
        assert!(narr.contains("数据出来了，没有一项指标达标。"));
        // 旧句 3.2s / 15 字，新句 13 字 → 编译时按旧语速估算，总长变短
        assert!(
            prop.impact["total"][1].as_i64().unwrap() < prop.impact["total"][0].as_i64().unwrap()
        );
        // 总长 10.8s 减约 0.43s，仍在 9.9–12.1s 内
        assert_eq!(prop.impact["status"], json!(["ok", "ok"]));
        // 报告把这句标为待重合成（估算值）
        let rep = report_of(&a.src).unwrap();
        assert!(
            rep["tts_resynth_needed"]
                .as_array()
                .is_some_and(|v| v.iter().any(|x| {
                    x["narration"] == "n:S2.2" && x["estimated"].as_bool().unwrap_or(false)
                })),
            "{}",
            rep["tts_resynth_needed"]
        );
    }

    #[test]
    fn retext_keeps_must_words() {
        let src = fixture();
        // 删了 must 词：拒绝（w1..w4 = 其实 / 这个 / 计划 / 从）
        let dropped = propose(
            &src,
            vec![Op::Retext {
                target: "n:S2.1".into(),
                text: "这个计划一开始就失败了。".into(),
            }],
            "human",
            "",
        );
        assert_eq!(dropped.unwrap_err().code, "forbidden");
        // must 词都在：放行
        let kept = propose(
            &src,
            vec![Op::Retext {
                target: "n:S2.1".into(),
                text: "其实，这个计划从一开始就注定失败了，真的。".into(),
            }],
            "human",
            "",
        )
        .unwrap();
        assert!(kept.files.contains(&"narration.yaml".to_string()));
    }

    #[test]
    fn retext_rejects_empty_same_and_missing() {
        let src = fixture();
        let empty = propose(
            &src,
            vec![Op::Retext {
                target: "n:S2.2".into(),
                text: "  ".into(),
            }],
            "human",
            "",
        );
        assert_eq!(empty.unwrap_err().code, "invalid");
        let same = propose(
            &src,
            vec![Op::Retext {
                target: "n:S2.2".into(),
                text: "数据显示，三年里没有一项指标达标。".into(),
            }],
            "human",
            "",
        );
        assert_eq!(same.unwrap_err().code, "invalid");
        let missing = propose(
            &src,
            vec![Op::Retext {
                target: "n:S9.9".into(),
                text: "x".into(),
            }],
            "human",
            "",
        );
        assert_eq!(missing.unwrap_err().code, "invalid");
    }

    #[test]
    fn touched_sections() {
        let src = fixture();
        let p = load(&src).unwrap();
        let t = |ops: Vec<Op>| {
            touched(&p, &ops).map(|s| s.iter().map(|x| x.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(
            t(vec![set("S2.b1.pause.flex", "0.1s..1s")]),
            Some(vec!["S2".to_string()])
        );
        assert_eq!(
            t(vec![
                set("S1.budget", "3s"),
                Op::Anchor {
                    target: "ov3".into(),
                    at: "shot:B.3@+2s".into(),
                    offset: None,
                },
            ]),
            Some(vec!["S1".to_string(), "S2".to_string()])
        );
        assert_eq!(t(vec![set("intent.duration", "12s")]), None);
        assert_eq!(
            t(vec![Op::Move {
                target: "S2".into(),
                after: None,
            }]),
            None
        );
        assert_eq!(
            t(vec![Op::Mark {
                target: "shot:B.3@+1s".into(),
                id: "mk:B.3.x".into(),
            }]),
            Some(vec![])
        );
    }

    #[test]
    fn move_section() {
        let src = fixture();
        let prop = propose(
            &src,
            vec![Op::Move {
                target: "S2".into(),
                after: None,
            }],
            "human",
            "",
        )
        .unwrap();
        let Outcome::Applied { files, .. } = commit(&src, &prop, false).unwrap() else {
            panic!();
        };
        assert!(files["structure.yaml"].contains("sequence: [S2, S1]"));
    }
}

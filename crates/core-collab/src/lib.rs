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

pub mod gen_ref;
pub mod generate;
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
/// `needs_cleanup`（要先处理依赖它的东西）/ `unsupported`（能力还没接通；
/// 文案要说清具体缺什么，不说“这一轮还不支持”）/ `stale`（版本过期）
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
    /// 半径内 Generate（TTS）的成本预估：字数与估算时长；MiMo 未公布单价，
    /// price 为 null（见 `gen_estimate`）。只在变更集含 Generate tts 时出现，
    /// 由 propose() 算，模型只读不写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gen_estimate: Option<Value>,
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
    // 音乐电平：`<节拍>.music.level`，如 `S3.b1.music.level`，值如 `-12dB`。
    // 粒度到每次音乐使用（原则 5：电平的主人是这次音乐使用；原则 7：粒度固定，
    // 改一处不连带改另一处）。只改混音意图，不改时长、结构与文本（风险低）。
    // 校验（原则 4：聪明放系统里——系统替人挡下非法电平）：值须过 parse_db_level；
    // 该节拍没有音乐时拒绝；节拍在冻结段时拒绝（与 Retext 同款守卫）。
    if let Some(beat) = target.strip_suffix(".music.level") {
        let bid = beat_of(p, k, beat)?;
        beat_not_frozen(p, k, &bid)?;
        if p.beats[&bid].music.is_none() {
            return Err(rej(
                k,
                "invalid",
                format!("节拍 {bid} 没有音乐，设不了电平"),
                Some("先给该节拍加上音乐（music 块），或改有音乐的节拍"),
            ));
        }
        let v = need_value(k, value, "音乐电平")?;
        parse_db_level(v).map_err(|e| rej(k, "invalid", e, None))?;
        edit_field(
            files,
            k,
            "content.yaml",
            &["beats", beat, "music"],
            "level",
            &q(v),
        )?;
        return Ok(Risk::Low);
    }
    // 字幕断行点：`n:S5.2.breaks`，值是逗号分隔的字符偏移（如 "5,12"），
    // 空值 = 清除（回到自动断行）。只改字幕呈现，不改音频与时长（风险低）。
    // 校验（原则 4：聪明放系统里——系统替人挡下非法的断行）：断点须在词边界上，
    // 每行不超过单行上限；过不了就拒绝，不让坏断行进工程。
    if let Some(nid_s) = target.strip_suffix(".breaks") {
        let nid = NarrationId::parse(nid_s).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
        let n = p
            .narration
            .get(&nid)
            .ok_or_else(|| rej(k, "invalid", format!("旁白 {nid} 不存在"), None))?;
        for (bid, beat) in &p.beats {
            if beat.voice.as_ref().is_some_and(|v| v.narration == nid) {
                beat_not_frozen(p, k, bid)?;
            }
        }
        let spoken = spoken_text(&n.text);
        let spoken_len = spoken.chars().count();
        let boundaries = word_boundaries(&spoken);
        let mut breaks: Vec<usize> = Vec::new();
        if let Some(v) = value {
            for part in v.split(',') {
                let b: usize = part.trim().parse().map_err(|_| {
                    rej(
                        k,
                        "invalid",
                        format!("断行点 `{}` 不是数字", part.trim()),
                        Some("应写成 5,12 这样（口语文本里的字符偏移）"),
                    )
                })?;
                breaks.push(b);
            }
            breaks.sort_unstable();
            breaks.dedup();
        }
        for b in &breaks {
            if *b == 0 || *b >= spoken_len || !boundaries.contains(b) {
                return Err(rej(
                    k,
                    "invalid",
                    format!("断行点 {b} 落在词中间或超出范围"),
                    Some("断点只能在词边界上（1..口语字数 之间）"),
                ));
            }
        }
        for line in subtitle_lines(&spoken, &breaks) {
            if line.chars().count() > MAX_SUBTITLE_CHARS {
                return Err(rej(
                    k,
                    "invalid",
                    format!(
                        "断行后仍有 {} 字的行，超过单行上限 {MAX_SUBTITLE_CHARS} 字",
                        line.chars().count()
                    ),
                    Some("多加几个断点，或改短句子"),
                ));
            }
        }
        let value_str = if breaks.is_empty() {
            "[]".to_string()
        } else {
            format!(
                "[{}]",
                breaks
                    .iter()
                    .map(|b| b.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        edit_field(
            files,
            k,
            "narration.yaml",
            &[nid.as_str()],
            "breaks",
            &value_str,
        )?;
        return Ok(Risk::Low);
    }
    Err(rej(
        k,
        "invalid",
        format!("不认识的目标 {target}"),
        Some("可以改：S2.b1.pause、S2.b1.pause.flex、S2.budget、intent.duration、intent.duration.tol、n:S2.1.breaks、S3.b1.music.level"),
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

/// flicks → 厘秒（四舍五入），只用于展示与成本预估。
fn to_cs(flicks: i64) -> i64 {
    (flicks * 100 + FLICKS_PER_SECOND / 2) / FLICKS_PER_SECOND
}

/// `Generate` 半径外的拒绝文案：说清具体缺哪条管线（原则 8：拒绝要一次说清，
/// 别让人猜；原则 4：系统明确知道缺什么，就直说）。
///
/// C-M3（D16/D82）：image / video / music 不再走这里——它们有库查找包，
/// 找不到时由库查找返回“库里没有”+ 召回统计（见 `library_miss_message`），
/// 绝不再出现“没有图片/视频/配乐生成管线”字样。这里只剩两档：chart
///（分支 B：geo-base 插件未接入）与未知 kind（列出已接通的 kind）。
fn generate_missing(kind: &str) -> String {
    match canonical_kind(kind) {
        Some("chart") => "生成图表：geo-base 确定型生成插件未接入。图表/地图暂不支持生成；可先用图片库查找找一张现成的图。"
            .to_string(),
        _ => format!(
            "生成 {kind}：没有对应的包；目前已接通 tts（改声音）、image / video / music（库查找），chart 未接入。"
        ),
    }
}

/// kind 归一化（设计 §4.1 的别名表）：image 含 img / picture / photo，
/// music 含 bgm / soundtrack；chart 含 diagram / graph。未知 kind 返回 None。
fn canonical_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "tts" => Some("tts"),
        "image" | "img" | "picture" | "photo" => Some("image"),
        "video" => Some("video"),
        "music" | "bgm" | "soundtrack" => Some("music"),
        "chart" | "diagram" | "graph" => Some("chart"),
        _ => None,
    }
}

/// 只有 reserved 包的 kind 的拒绝文案（设计 §4.1(c) 档、D16）：槽位已留、
/// 等谁接通一次说清。当前注册表里没有纯 reserved 的 kind（image / video /
/// music 都有已接通的库查找包），这条是防御性的——注册表将来多出纯 reserved
/// kind 时直接走这里，不用再改分发。
fn reserved_message(kind: &str, pkg: &generate::Package) -> String {
    let name = match pkg.id {
        "gen-flux3-klein" => "FLUX 3 Klein",
        "gen-wan3" => "Wan 3.0",
        "gen-lyria3-pro" => "Lyria 3 Pro",
        other => other,
    };
    format!("生成 {kind}：{name}槽位已留，暂未接通；等以后接通后再生成。")
}

/// 库查找找不到时的文案（设计 §4.1(a) 档、D16/D17）：“库里没有”+ 召回统计
///（查了什么、已搜几条、top-N 是多少、几条被硬过滤拦下），不许只给一句“没有”。
/// 两种缺口的文案不混用：库里没有货是这条；配乐库索引未建成是另一条
///（见 `apply_generate_library` 里的 D13 文案）。
fn library_miss_message(
    kind: &str,
    query: &str,
    searched: usize,
    top_n: usize,
    filtered: usize,
) -> String {
    match kind {
        "image" => format!(
            "库里没有匹配的图片：已按“{query}”在图片库里找过（已搜 {searched} 条），top-{top_n} 里没有可用的（{filtered} 条被授权/风险/景别硬过滤拦下）。换个描述再找，或等以后接生图服务商（FLUX 3 Klein 槽位已留）。"
        ),
        "video" => format!(
            "库里没有匹配的视频：已按“{query}”在视频库里找过（已搜 {searched} 条），top-{top_n} 里没有可用的（{filtered} 条被授权/风险/景别硬过滤拦下）。换个描述再找，或等以后接生视频服务商（Wan 3.0 槽位已留）。"
        ),
        _ => format!(
            "库里没有匹配的配乐：已按“{query}”在配乐库里找过（已搜 {searched} 条），top-{top_n} 里没有可用的（{filtered} 条被时长/BPM/风险/风格硬过滤拦下）。换个情绪/时长再找，或等以后接 AI 配乐服务商（Lyria 3 Pro 槽位已留）。"
        ),
    }
}

/// 归一化匹配文本：只留字母数字，ASCII 转小写（与 resynth 的 norm_chars 同口径）。
/// 库查找的命中判定只用确定性包含匹配，不编相似度阈值（排序/向量召回是 C-M2
/// recall 的事，这里只做“库里有没有”的有无判定；原则④）。
fn norm_text(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// 景别归一化（与 `clip ingest::normalize_scale` 同款映射；core-collab 不依赖
/// clip crate，这里是 10 行的确定性映射，不另起口径）。远/全/中/近/特写 → 0..=4。
fn scale_index(s: &str) -> Option<usize> {
    match s.trim() {
        "远" | "远景" => Some(0),
        "全" | "全景" => Some(1),
        "中" | "中景" => Some(2),
        "近" | "近景" => Some(3),
        "特写" => Some(4),
        _ => None,
    }
}

/// 镜头库查找的结果（C-M3 适配层，纯函数，只读 `p.media.shots` +
/// `p.media.provenance`）。
struct ShotLookup {
    /// 按 ShotId 排序的候选（确定性顺序，原则⑦）。
    candidates: Vec<ShotId>,
    /// 已搜条数（召回统计用）。
    searched: usize,
    /// 被硬过滤拦下的条数（授权失效 + 风险未知 + 景别明确冲突）。
    filtered: usize,
}

/// 镜头库查找：`authorized == Some(false)` 硬过滤（C-M2 D1 口径复用）；
/// provenance 表里 risk 为 unknown、或整行缺失（= 未知）硬过滤（C-M3 D32/D36
/// 同款：与 `clip find` 同一口径——unknown 默认不进干净库召回；Generate 侧
/// 不设 `--include-unknown` 的等价开关）；景别明确冲突（超出相邻一档，
/// C-M2 D29/D30 同款容差）硬过滤；其余按 subject 在描述文本里的确定性包含匹配。
/// 只服务 video kind——图片不走这里（U3 定夺后落地：图片读独立的
/// `media/images.yaml`，见 `lookup_images`）。
///
/// 原则④⑦：硬过滤是系统先定合法性（哪条镜头能进候选），再谈相关度；过滤
/// 规则是确定函数，不依赖调用方是否记得过滤——`lookup_shots` 自己滤，
/// 调用方（`apply_generate` / `gen_estimate`）不再另做一层。
fn lookup_shots(p: &Project, subject: &str, framing: Option<&str>) -> ShotLookup {
    let q = norm_text(subject);
    let want_scale = framing.and_then(scale_index);
    let mut candidates = Vec::new();
    let mut filtered = 0usize;
    let mut searched = 0usize;
    for (id, shot) in &p.media.shots {
        searched += 1;
        if shot.authorized == Some(false) {
            filtered += 1;
            continue;
        }
        // 风险档从索引 provenance 表按 src 读（与 `lookup_images` 同款）；
        // unknown 或缺行 = 未知，默认不进干净库召回（D32/D36）。
        let risk_unknown = match p.media.provenance.get(&shot.src) {
            Some(row) => {
                let r = row.risk.trim();
                r.is_empty() || r.eq_ignore_ascii_case("unknown")
            }
            None => true,
        };
        if risk_unknown {
            filtered += 1;
            continue;
        }
        if let (Some(want), Some(got)) = (
            want_scale,
            shot.desc.get("景别").and_then(|s| scale_index(s)),
        ) {
            if want.abs_diff(got) > 1 {
                filtered += 1;
                continue;
            }
        }
        if q.is_empty() {
            continue;
        }
        let hay: String = ["主体", "动作", "环境", "景别"]
            .iter()
            .filter_map(|k| shot.desc.get(*k))
            .map(|v| norm_text(v))
            .collect();
        if hay.contains(&q) {
            candidates.push(id.clone());
        }
    }
    ShotLookup {
        candidates,
        searched,
        filtered,
    }
}

/// 图片库查找的结果（C-M3 适配层，纯函数，只读 `p.media.images` +
/// `p.media.provenance`；U3 定夺后落地：图片不复用 `recall()` 的 ShotView，
/// 读独立的 `media/images.yaml` + provenance 表）。
struct ImageLookup {
    /// 按 ImageId 排序的候选（确定性顺序，原则⑦）。
    candidates: Vec<ImageId>,
    /// 已搜条数（召回统计用）。
    searched: usize,
    /// 被硬过滤拦下的条数（授权失效 + 风险未知 + 景别明确冲突 + 缺描述）。
    filtered: usize,
}

/// 图片库查找（U3）：`authorized == Some(false)` 硬过滤；provenance 表里
/// risk 为 unknown、或整行缺失（= 未知）硬过滤（C-M3 收集口径：unknown
/// 默认不进干净库召回）；景别明确冲突（超出相邻一档，C-M2 D29/D30 同款
/// 容差）硬过滤；缺描述（无主体）不进候选（D71 同款）；其余按 subject
/// 在描述文本里的确定性包含匹配。
///
/// 注意：风险过滤在图片路与镜头路都做（C-M3 D32/D36 同款口径；镜头池的
/// risk 过滤由修复员按 parent 决定补上——此前只滤 authorized 的旧口径是缺口，
/// 见 `lookup_shots`）。
fn lookup_images(p: &Project, subject: &str, framing: Option<&str>) -> ImageLookup {
    let q = norm_text(subject);
    let want_scale = framing.and_then(scale_index);
    let mut candidates = Vec::new();
    let mut filtered = 0usize;
    let mut searched = 0usize;
    for (id, img) in &p.media.images {
        searched += 1;
        if img
            .desc
            .get("主体")
            .map(|s| s.trim())
            .unwrap_or("")
            .is_empty()
        {
            filtered += 1;
            continue;
        }
        if img.authorized == Some(false) {
            filtered += 1;
            continue;
        }
        // 风险档从索引 provenance 表按 src 读（B 路 `merge_provenance` 写入）；
        // unknown 或缺行 = 未知，默认不进干净库召回。
        let risk_unknown = match p.media.provenance.get(&img.src) {
            Some(row) => {
                let r = row.risk.trim();
                r.is_empty() || r.eq_ignore_ascii_case("unknown")
            }
            None => true,
        };
        if risk_unknown {
            filtered += 1;
            continue;
        }
        if let (Some(want), Some(got)) = (
            want_scale,
            img.desc.get("景别").and_then(|s| scale_index(s)),
        ) {
            if want.abs_diff(got) > 1 {
                filtered += 1;
                continue;
            }
        }
        if q.is_empty() {
            continue;
        }
        let hay: String = ["主体", "动作", "环境", "景别"]
            .iter()
            .filter_map(|k| img.desc.get(*k))
            .map(|v| norm_text(v))
            .collect();
        if hay.contains(&q) {
            candidates.push(id.clone());
        }
    }
    ImageLookup {
        candidates,
        searched,
        filtered,
    }
}

/// 配乐库查找的结果（C-M3 适配层，纯函数，只读 `p.media.music` +
/// `p.media.provenance`）。
struct MusicLookup {
    /// 候选（确定性排序：BPM 离区间中点越近越前，再按 MusicId 升序；原则⑦）。
    candidates: Vec<MusicId>,
    searched: usize,
    /// 被硬过滤拦下的条数（时长 + BPM 区间 + 风险未知 + 小节数 + tags）。
    filtered: usize,
}

/// 配乐槽位需求（设计 D55：BPM 区间 + 时长 + risk 档 + 风格/情绪 tags）。
/// 唯一实现归 core-collab 的 `lookup_music`（原则⑤：同一事实只有一个主人；
/// clip 侧 `music_select.rs` 是重复实现，已删——它没有任何生产调用方，
/// 且两份实现已漂移：clip 侧是完整 D55，core-collab 侧此前只有时长过滤）。
#[derive(Clone, Debug, Default)]
struct MusicNeed {
    /// BPM 区间（含端点）；`None` = 不限。
    bpm_min: Option<u32>,
    bpm_max: Option<u32>,
    /// 最小时长（秒）；`None` = 不限。
    min_duration_s: Option<f64>,
    /// 最小小节数（`fit: bars` 槽位复核，D62 同款口径）；0 = 不限。
    min_bars: u32,
    /// 风格/情绪 tags：全部命中才可用（空 = 不限）。
    tags: Vec<String>,
    /// 是否显式包含 `risk=unknown`（默认 false，D32 同款；Generate 侧
    /// 不设等价开关，恒为 false）。
    include_unknown: bool,
}

/// 音乐总长（秒）：`bars × 4 × 60/bpm + first_bar`（与 ingest 的推导口径一致；
/// `IndexMusic` 无独立 duration 字段，不另存，见设计 §7.4.1）。
/// `bpm == 0` 时返回 0.0（不合法的 BPM 不编时长——这样的条目过不了任何
/// 大于 0 的最小时长门）。
// 工作区禁浮点运算，这里窄 allow：时长只用于比较与展示，不进求解（同 tools.rs `duration_s` 的口径）。
#[allow(clippy::float_arithmetic)]
fn music_duration_secs(m: &Music) -> f64 {
    if m.bpm == 0 {
        return 0.0;
    }
    let beat = 60.0 / m.bpm as f64;
    m.bars as f64 * 4.0 * beat + to_cs(m.first_bar.0) as f64 / 100.0
}

/// 配乐检索（设计 D55）：独立的确定性筛选——BPM 区间 + 时长 ≥ 槽位需求 +
/// risk 档过滤（默认 clean / attribution，D32 同款）+ 风格/情绪 tags 匹配；
/// 不走 `recall()`。命中零 token（原则②③：数值比较，不调模型）。
///
/// 排序：有 BPM 区间时按离区间中点越近越前，再按 ID 升序；无区间时保持
/// ID 升序——不编中点 0.0（中点不存在时硬造一个 0.0 会把 top-1 悄悄改成
/// BPM 最小那条，原则⑦：不编假数字）。
// 工作区禁浮点运算，这里窄 allow：BPM 中点与距离只用于排序键，不进求解。
#[allow(clippy::float_arithmetic)]
fn lookup_music(p: &Project, need: &MusicNeed) -> MusicLookup {
    let mid: Option<f64> = match (need.bpm_min, need.bpm_max) {
        (Some(lo), Some(hi)) => Some((f64::from(lo) + f64::from(hi)) / 2.0),
        (Some(lo), None) => Some(f64::from(lo)),
        (None, Some(hi)) => Some(f64::from(hi)),
        (None, None) => None,
    };
    let mut scored: Vec<(f64, MusicId)> = Vec::new();
    let mut filtered = 0usize;
    let mut searched = 0usize;
    for (id, m) in &p.media.music {
        searched += 1;
        // 风险档从索引 provenance 表按 src 读；unknown 或缺行 = 未知，
        // 默认不进干净库召回（D32/D36 同款，与 `lookup_shots` / `lookup_images` 一致）。
        let risk_unknown = match p.media.provenance.get(&m.src) {
            Some(row) => {
                let r = row.risk.trim();
                r.is_empty() || r.eq_ignore_ascii_case("unknown")
            }
            None => true,
        };
        if !need.include_unknown && risk_unknown {
            filtered += 1;
            continue;
        }
        if let Some(lo) = need.bpm_min {
            if m.bpm < lo {
                filtered += 1;
                continue;
            }
        }
        if let Some(hi) = need.bpm_max {
            if m.bpm > hi {
                filtered += 1;
                continue;
            }
        }
        if let Some(min) = need.min_duration_s {
            if music_duration_secs(m) < min {
                filtered += 1;
                continue;
            }
        }
        if m.bars < need.min_bars {
            filtered += 1;
            continue;
        }
        // 风格/情绪 tags 存在 provenance.tags（U12 落点）；全部命中才可用。
        let tags: &[String] = match p.media.provenance.get(&m.src) {
            Some(row) => &row.tags,
            None => &[],
        };
        if !need.tags.iter().all(|want| tags.iter().any(|t| t == want)) {
            filtered += 1;
            continue;
        }
        let dist = mid.map_or(0.0, |mid_v| (f64::from(m.bpm) - mid_v).abs());
        scored.push((dist, id.clone()));
    }
    match mid {
        Some(_) => scored.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        }),
        // 无 BPM 区间时不编中点：保持 ID 升序。
        None => scored.sort_by(|a, b| a.1.cmp(&b.1)),
    }
    MusicLookup {
        candidates: scored.into_iter().map(|(_, id)| id).collect(),
        searched,
        filtered,
    }
}

/// Generate 配乐的槽位需求（设计 D55）：调用方只传 spec 已有的维度。
/// BPM 区间设计未定 spec 键（music spec 只有 mood/style/duration/instrumental，
/// 无 `bpm` 键），不限；tags 不接线（D110：mood/style 是自由文本，provenance tags
/// 是来源受控分类，匹配语义无法用确定函数定义；`music_need` 的 tags 恒为空，
/// tags 筛选只供直接调 `lookup_music` 的调用方）；`include_unknown` 恒为 false
/// ——Generate 侧不设显式包含开关（与 `lookup_shots` 同款口径）。
fn music_need(min_duration_s: Option<f64>) -> MusicNeed {
    MusicNeed {
        min_duration_s,
        ..Default::default()
    }
}

/// 解析 music 的 duration spec：`"30-120"`（区间，取下限为最小时长）
/// 或 `"60"`（最少 60 秒）。
fn parse_min_duration(spec: &str) -> Result<f64, String> {
    let t = spec.trim();
    let parse = |s: &str| {
        s.trim()
            .parse::<f64>()
            .map_err(|_| format!("时长 `{spec}` 应写成秒数（如 60）或区间（如 30-120）"))
    };
    match t.split_once('-') {
        Some((a, b)) => {
            let lo = parse(a)?;
            let hi = parse(b)?;
            if lo < 0.0 || hi < lo {
                return Err(format!("时长区间 `{spec}` 不合法：下限须 ≥ 0 且不大于上限"));
            }
            Ok(lo)
        }
        None => {
            let v = parse(t)?;
            if v < 0.0 {
                return Err(format!("时长 `{spec}` 不合法：须 ≥ 0"));
            }
            Ok(v)
        }
    }
}

/// 解析 video 的 dur spec（秒数，如 `"6"` / `"6s"`；缺省 6 秒，见 §3.4 示例）。
/// 解析失败返回缺省值——dry-run 预估不因一个写不规范的时长而拒绝，
/// 实际时长适配以库条目为准（原则⑦：预估是预估，不替执行做决定）。
fn parse_video_dur_secs(spec: &BTreeMap<String, String>) -> f64 {
    spec.get("dur")
        .and_then(|d| {
            d.trim()
                .strip_suffix('s')
                .unwrap_or(d.trim())
                .parse::<f64>()
                .ok()
        })
        .filter(|v| *v > 0.0)
        .unwrap_or(6.0)
}

/// spec 里的保留键（设计 D20/D21，管线级字段，不进包）：style / variants / pick。
/// `pick` 缺省 1，`variants` 缺省生成 3 / 查找 5；`pick` 为 0 或非数字报 invalid。
fn spec_variants(
    k: usize,
    spec: &BTreeMap<String, String>,
    default: usize,
) -> Result<usize, Reject> {
    match spec.get("variants") {
        None => Ok(default),
        Some(v) => v
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| {
                rej(
                    k,
                    "invalid",
                    format!("variants `{v}` 不合法，应为正整数（缺省查找 5 / 生成 3）"),
                    None,
                )
            }),
    }
}

fn spec_pick(k: usize, spec: &BTreeMap<String, String>) -> Result<usize, Reject> {
    match spec.get("pick") {
        None => Ok(1),
        Some(v) => v
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| {
                rej(
                    k,
                    "invalid",
                    format!("pick `{v}` 不合法，应为正整数（1-based，缺省 1）"),
                    None,
                )
            }),
    }
}

/// `gen:` id（设计 §4.4 口径）：image/video 为 `gen:img.S2.1` /
/// `gen:vid.S2.1`（节拍 `S2.b1` → `S2.1`），music 为 `gen:mus.S2`
///（段落 id）。同一 id 已被占用时加 `.2`、`.3`… 后缀保唯一
///（ID 永久有效、不复用，设计 §3.1；多个条目可指向同一槽位，
/// 以最新一条为准——U4 落地时由锁步骤定夺）。
fn gen_id_for(kind: &str, slot: &str, taken: &std::collections::BTreeSet<String>) -> String {
    let prefix = match kind {
        "image" => "img",
        "video" => "vid",
        "music" => "mus",
        _ => kind,
    };
    let base = if kind == "music" {
        format!("gen:mus.{slot}")
    } else {
        let stem = visual_target(slot)
            .map(|(b, _)| b.replace(".b", "."))
            .unwrap_or_else(|| slot.to_string());
        format!("gen:{prefix}.{stem}")
    };
    if !taken.contains(&base) {
        return base;
    }
    let mut n = 2;
    loop {
        let cand = format!("{base}.{n}");
        if !taken.contains(&cand) {
            return cand;
        }
        n += 1;
    }
}

/// `generators.yaml` 的文件名（设计 §4.4、D22：Generate 写这里与
/// `content.yaml` 的引用，不写锁文件、不调网络、不生成字节）。
/// 引用由 `clip execute` 在锁定成功时写进 `content.yaml`（D88 写侧），
/// Generate 本身不写 content.yaml——未锁定引用 load 即拒绝，当场写会让
/// Generate 之后、execute 之前的工程整体无法加载。
const GENERATORS_FILE: &str = "generators.yaml";

/// serde_yaml_ng 的 Value（与 serde_json::Value 区分开：本文件里的 `Value` 是 JSON 值）。
type YamlValue = serde_yaml_ng::Value;

fn yaml_str(s: &str) -> YamlValue {
    YamlValue::String(s.to_string())
}

fn yaml_map(pairs: Vec<(&str, YamlValue)>) -> YamlValue {
    let mut m = serde_yaml_ng::Mapping::new();
    for (k, v) in pairs {
        m.insert(YamlValue::String(k.to_string()), v);
    }
    YamlValue::Mapping(m)
}

/// 读 `generators.yaml`（容错：文件缺失或损坏时当空表，不报错——
/// 损坏的生成记录由人修，不阻塞一次新的 Generate）。
fn read_generators(files: &Files) -> (Vec<YamlValue>, Vec<YamlValue>) {
    let text = files.get(GENERATORS_FILE).map(String::as_str).unwrap_or("");
    if text.trim().is_empty() {
        return (Vec::new(), Vec::new());
    }
    let Ok(v) = serde_yaml_ng::from_str::<YamlValue>(text) else {
        return (Vec::new(), Vec::new());
    };
    let gens = v
        .get("generators")
        .and_then(|g| g.as_sequence())
        .cloned()
        .unwrap_or_default();
    let phs = v
        .get("placeholders")
        .and_then(|p| p.as_sequence())
        .cloned()
        .unwrap_or_default();
    (gens, phs)
}

/// 写 `generators.yaml`：整文件重写（机器文件，无注释可保；映射按插入顺序，
/// 同一输入逐字节相同，原则⑦）。
fn write_generators(files: &mut Files, gens: &[YamlValue], phs: &[YamlValue]) {
    let v = yaml_map(vec![
        (
            "format",
            YamlValue::Number(serde_yaml_ng::Number::from(1u64)),
        ),
        ("generators", YamlValue::Sequence(gens.to_vec())),
        ("placeholders", YamlValue::Sequence(phs.to_vec())),
    ]);
    let text = serde_yaml_ng::to_string(&v).unwrap_or_default();
    files.insert(GENERATORS_FILE.to_string(), text);
}

/// 未解决的占位卡（设计 D27 的出口检查用）：读 `generators.yaml` 文本的
/// `placeholders` 表，返回全部条目（state 为 generating / library_miss /
/// stale_ref 的都是未解决；已锁定的条目不在表里）。
/// 纯函数、容错读：缺表、缺字段、单条损坏时跳过该条，不报错。
pub fn placeholders_unresolved(generators_yaml: &str) -> Vec<generate::Placeholder> {
    let Ok(v) = serde_yaml_ng::from_str::<YamlValue>(generators_yaml) else {
        return Vec::new();
    };
    let Some(items) = v.get("placeholders").and_then(|p| p.as_sequence()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for it in items {
        let Some(m) = it.as_mapping() else {
            continue;
        };
        let get_s = |k: &str| {
            m.get(YamlValue::String(k.to_string()))
                .and_then(|x| x.as_str())
                .map(str::to_string)
        };
        let (
            Some(id),
            Some(kind),
            Some(state_s),
            Some(spec_summary),
            Some(package),
            Some(created_by),
            Some(fallback),
        ) = (
            get_s("id"),
            get_s("kind"),
            get_s("state"),
            get_s("spec_summary"),
            get_s("package"),
            get_s("created_by"),
            get_s("fallback"),
        )
        else {
            continue;
        };
        let state = match state_s.as_str() {
            "generating" => generate::PlaceholderState::Generating,
            "library_miss" => generate::PlaceholderState::LibraryMiss,
            "stale_ref" => generate::PlaceholderState::StaleRef,
            _ => continue,
        };
        let (progress_done, progress_total) = match m
            .get(YamlValue::String("progress".to_string()))
            .and_then(|x| x.as_sequence())
        {
            Some(seq) if seq.len() == 2 => (
                seq[0].as_u64().unwrap_or(0) as u32,
                seq[1].as_u64().unwrap_or(1) as u32,
            ),
            _ => (0, 1),
        };
        let (amount, formula, confidence, executable) = match m
            .get(YamlValue::String("est_cost".to_string()))
            .and_then(|x| x.as_mapping())
        {
            Some(cm) => {
                let amt = cm
                    .get(YamlValue::String("amount".to_string()))
                    .and_then(|x| x.as_f64());
                let f = cm
                    .get(YamlValue::String("formula".to_string()))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let conf = match cm
                    .get(YamlValue::String("confidence".to_string()))
                    .and_then(|x| x.as_str())
                {
                    Some("estimate_only") => generate::CostConfidence::EstimateOnly,
                    _ => generate::CostConfidence::Exact,
                };
                let exe = cm
                    .get(YamlValue::String("executable".to_string()))
                    .and_then(|x| x.as_bool())
                    .unwrap_or(true);
                (amt, f, conf, exe)
            }
            None => (
                Some(0.0),
                "库内命中零 token、零费用".to_string(),
                generate::CostConfidence::Exact,
                true,
            ),
        };
        out.push(generate::Placeholder {
            id,
            kind,
            state,
            spec_summary,
            package,
            progress: Some((progress_done, progress_total)),
            est_cost: generate::CostEstimate {
                amount,
                // C-M3 的成本币种只有 USD（见 `zero_cost` 与 §3.4 公式表）。
                currency: "USD",
                formula,
                confidence,
                executable,
            },
            reason: get_s("reason").unwrap_or_default(),
            created_by,
            fallback,
        });
    }
    out
}

/// voices.yaml 里的声音包（只读校验用的三个字段；完整定义见 `clip resynth`）。
struct VoicePackLite {
    provider: String,
    voice: Option<String>,
    rate: Option<f64>,
}

fn voices_of(files: &Files, k: usize) -> Result<BTreeMap<String, VoicePackLite>, Reject> {
    let text = files.get("voices.yaml").map(String::as_str).unwrap_or("");
    let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(text)
        .map_err(|e| rej(k, "invalid", format!("voices.yaml 解析失败：{e}"), None))?;
    let mut out = BTreeMap::new();
    if let Some(m) = v.as_mapping() {
        for (name, pack) in m {
            let Some(name) = name.as_str() else {
                continue;
            };
            let provider = pack
                .get("provider")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            out.insert(
                name.to_string(),
                VoicePackLite {
                    provider,
                    voice: pack
                        .get("voice")
                        .and_then(|x| x.as_str())
                        .map(str::to_string),
                    rate: pack.get("rate").and_then(|x| x.as_f64()),
                },
            );
        }
    }
    Ok(out)
}

/// Generate 的 slot 解成旁白：旁白 id（`n:S1.1`）或段落 id（`S1`，该段全部旁白）。
/// 顺序确定（段落内按节拍顺序，同一旁白只出现一次）。
fn generate_narrations(p: &Project, slot: &str) -> Vec<NarrationId> {
    if let Ok(nid) = NarrationId::parse(slot) {
        if p.narration.contains_key(&nid) {
            return vec![nid];
        }
        return Vec::new();
    }
    if let Ok(sid) = SectionId::parse(slot) {
        let mut out: Vec<NarrationId> = Vec::new();
        if let Some(sec) = p.sections.get(&sid) {
            for b in &sec.beats {
                if let Some(v) = p.beats.get(b).and_then(|bt| bt.voice.as_ref()) {
                    if !out.contains(&v.narration) {
                        out.push(v.narration.clone());
                    }
                }
            }
        }
        return out;
    }
    Vec::new()
}

/// 这些旁白所在的段落（Generate 的冻结检查与 touched 用）。
fn sections_of_narrations(p: &Project, nids: &[NarrationId]) -> Vec<SectionId> {
    let mut out: Vec<SectionId> = Vec::new();
    for (sid, sec) in &p.sections {
        if sec.beats.iter().any(|b| {
            p.beats
                .get(b)
                .and_then(|bt| bt.voice.as_ref())
                .is_some_and(|v| nids.contains(&v.narration))
        }) && !out.contains(sid)
        {
            out.push(sid.clone());
        }
    }
    out
}

/// 写画面简述（阶段 5 M1，设计 §5.10）：只存意义，不存时间码、不存镜头 ID
/// （原则 1：决策是意义，时间码是执行结果；原则 5：镜头归属是媒体索引的事实，
/// brief 不复制它）。格式由程序校验（原则 4），镜头另用 swap 从 query 的候选里选。
fn apply_brief(
    p: &Project,
    files: &mut Files,
    k: usize,
    target: &str,
    brief: &BTreeMap<String, String>,
) -> Result<Risk, Reject> {
    let (beat, idx) = match visual_target(target) {
        Some((b, i)) => (b.to_string(), i),
        None => (target.to_string(), 0),
    };
    let bid = beat_of(p, k, &beat)?;
    beat_not_frozen(p, k, &bid)?;
    if idx >= p.beats[&bid].visual.len() {
        return Err(rej(k, "invalid", format!("{bid} 没有 visual[{idx}]"), None));
    }
    validate_brief(brief).map_err(|e| rej(k, "invalid", e, None))?;
    let mut d = doc(files, "content.yaml");
    let vi = d.find(&["beats", beat.as_str(), "visual"]).ok_or_else(|| {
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
    let nested: Vec<(String, String)> = brief.iter().map(|(a, b)| (q(a), q(b))).collect();
    map_set(&mut m, "brief", &format_map(&nested));
    d.set_item(j, &format_map(&m));
    put(files, "content.yaml", &d);
    Ok(Risk::Medium)
}

/// 改声音（阶段 5 M1，Generate 最小实现）：只接阶段 3 M3 已验证的 resynth 管线
/// （TTS 这一半）。只改 narration.yaml 的 voice 引用，不写锁文件、不调网络
/// （原则 5：锁文件只记真实合成结果，变更集不写锁；原则 1：换声音是意图决策，
/// 合成是执行——合成另跑 `clip resynth`）。
fn apply_generate(
    p: &Project,
    files: &mut Files,
    k: usize,
    kind: &str,
    spec: &BTreeMap<String, String>,
    slot: &str,
    by: &str,
) -> Result<Risk, Reject> {
    // C-M3（D16/D29）：分发按包注册表查，不再由 `kind != "tts"` 硬编码守门。
    // tts 的现有校验链（声音包存在、provider 是 mimo、有 voice、rate 为 1.0、
    // slot 存在、未冻结、不是重复改动）在下面一字不动，只是不再由这一行守门。
    match canonical_kind(kind) {
        None => {
            return Err(rej(
                k,
                "unsupported",
                generate_missing(kind),
                Some("Generate 目前接通的 kind：tts、image、video、music；chart 未接入"),
            ));
        }
        Some("chart") => {
            return Err(rej(
                k,
                "unsupported",
                generate_missing(kind),
                Some("[1] 用库查找找图 [2] 改用 TTS/图片 [3] 取消"),
            ));
        }
        Some(c) if c != "tts" => {
            let pkg = generate::package_for_kind(c)
                .ok_or_else(|| rej(k, "unsupported", generate_missing(kind), None))?;
            if pkg.status == generate::PackageStatus::Reserved {
                return Err(rej(
                    k,
                    "unsupported",
                    reserved_message(kind, pkg),
                    Some("先用库查找（image / video / music）找现成的素材，或等生成服务商接通"),
                ));
            }
            if pkg.status == generate::PackageStatus::Stub {
                return Err(rej(
                    k,
                    "unsupported",
                    format!("生成 {kind}：包 {} 是替身，未接真实调用", pkg.id),
                    None,
                ));
            }
            return apply_generate_library(p, files, k, c, pkg, spec, slot, by);
        }
        _ => {}
    }
    let voice = spec.get("voice").ok_or_else(|| {
        rej(
            k,
            "invalid",
            "Generate tts 要在 spec 里写 voice（声音包名，如 narrator_b）",
            None,
        )
    })?;
    let packs = voices_of(files, k)?;
    let pack = packs.get(voice).ok_or_else(|| {
        rej(
            k,
            "invalid",
            format!("声音包 {voice} 未在 voices.yaml 里定义"),
            Some("先用 view 看 voices.yaml 里有哪些声音包"),
        )
    })?;
    if pack.provider != "mimo" {
        if pack.provider == "stub" {
            return Err(rej(
                k,
                "unsupported",
                format!("声音包 {voice} 是替身（provider stub），未接真实 TTS"),
                Some("先把 voices.yaml 里的 provider 改成 mimo"),
            ));
        }
        return Err(rej(
            k,
            "invalid",
            format!(
                "声音包 {voice} 的 provider 是 {}，只支持 mimo",
                pack.provider
            ),
            None,
        ));
    }
    if pack.voice.is_none() {
        return Err(rej(
            k,
            "invalid",
            format!("声音包 {voice} 里没有 voice（MiMo 预设音色名）"),
            None,
        ));
    }
    if let Some(r) = pack.rate {
        if r.to_bits() != 1.0f64.to_bits() {
            return Err(rej(
                k,
                "invalid",
                format!("声音包 {voice} 的 rate 是 {r}，MiMo 预设调用不支持调速，rate 须为 1.0"),
                None,
            ));
        }
    }
    let nids = generate_narrations(p, slot);
    if nids.is_empty() {
        return Err(rej(
            k,
            "invalid",
            format!("slot {slot} 不存在：应写旁白（如 n:S1.1）或段落（如 S1）"),
            Some("先用 view 看现有的旁白和段落"),
        ));
    }
    for sid in sections_of_narrations(p, &nids) {
        not_frozen(p, k, &sid)?;
    }
    if nids.iter().all(|n| p.narration[n].voice == *voice) {
        return Err(rej(k, "invalid", format!("已经是 {voice}，没改动"), None));
    }
    for nid in &nids {
        edit_field(
            files,
            k,
            "narration.yaml",
            &[nid.as_str()],
            "voice",
            &q(voice),
        )?;
    }
    Ok(Risk::Medium)
}

/// image / video / music 的 `Generate`（C-M3，库优先 + AI 槽位预留）。
///
/// 只做意图决策（原则①、D22）：跑一次只读的本地库查找（不调网络、不生成字节、
/// 不写锁文件），把结果写进 `generators.yaml`（源描述是事实）与一条占位记录
///（与正式资产共用同一 `gen:` id，D26）。真正的锁定由执行命令（`clip resynth`
/// 的通用化版本）做；`content.yaml` 对应槽位的 `{gen: …}` 引用由 execute 在锁定
/// 成功时写（D88 写侧）——Generate 当场写行不通：U4 读侧已定，未锁定引用在
/// `load()` 阶段直接拒绝编译，写进去会让 propose 末尾的 `load(&out)` 校验失败、
/// 工程在 execute 之前整体无法加载。`content.yaml` 槽位保持原样（旧 shot/cue 不动）。
///
/// 未命中不是错误（设计 §11.1 的 `library_lookup_miss_reports_empty` 与
/// A2 的“未找到”口径）：op 照常接受，条目记 `library_miss`、占位卡记
/// `library_miss`，文案一次说清缺什么与还能怎么办。§4.1 表里“找不到时仍为
/// unsupported”一行与这两处口径冲突——本实现按“不是错误”走（§11.1/A2/§6.1
/// 三处一致），冲突点已记入 C 路汇报，待 parent 定夺。
///
/// D89：同槽位重复 Generate：本次命中时，未锁定的旧条目被取代（`status` 改
/// `superseded`、占位卡删除）；已锁定条目不动；本次未命中时不取代。
#[allow(clippy::too_many_arguments)] // 与 apply_add_beat 同款：动词入口参数多是既有形态。
fn apply_generate_library(
    p: &Project,
    files: &mut Files,
    k: usize,
    kind: &str,
    pkg: &generate::Package,
    spec: &BTreeMap<String, String>,
    slot: &str,
    by: &str,
) -> Result<Risk, Reject> {
    // (b) spec 校验（设计 §4.3(b) 表）。
    // 注意 `style` 一键两义（设计本身的碰撞，如实写出）：image/video 的
    // `style` 是风格包引用（@theme，D20：库查找不应用，见下）；music 的
    // `style` 是音乐风格（内容，与 mood 二选一必填）。
    let style_pack = spec
        .get("style")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let variants = spec_variants(k, spec, 5)?;
    let pick = spec_pick(k, spec)?;
    let (query, framing, min_duration): (String, Option<String>, Option<f64>) = match kind {
        "music" => {
            let mood = spec.get("mood").map(|s| s.trim()).filter(|s| !s.is_empty());
            let style = style_pack;
            if mood.is_none() && style.is_none() {
                if spec.contains_key("subject") {
                    return Err(rej(
                        k,
                        "invalid",
                        "Generate music 不能用画面描述找配乐：spec 里写了 subject，却没写 mood 或 style",
                        Some("把画面描述改写成情绪（如“轻快”）或风格（如“钢琴”）再找：spec 写 mood 或 style，二选一"),
                    ));
                }
                return Err(rej(
                    k,
                    "invalid",
                    "Generate music 要在 spec 里写 mood（情绪）或 style（风格），二选一",
                    Some("例如 spec: {mood: 轻快} 或 {style: 钢琴}"),
                ));
            }
            let min_dur = match spec.get("duration") {
                Some(d) => Some(parse_min_duration(d).map_err(|e| rej(k, "invalid", e, None))?),
                None => None,
            };
            (
                mood.or(style).unwrap_or_default().to_string(),
                None,
                min_dur,
            )
        }
        _ => {
            let subject = spec
                .get("subject")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty());
            let Some(subject) = subject else {
                return Err(rej(
                    k,
                    "invalid",
                    format!("Generate {kind} 要在 spec 里写 subject（画面主体，如“废弃的工厂”）"),
                    Some("画面简述优先写四字段 {景别，主体，动作，环境}，只写一句话也接受"),
                ));
            };
            let framing = match spec.get("framing") {
                None => None,
                Some(f) => {
                    if scale_index(f).is_none() {
                        return Err(rej(
                            k,
                            "invalid",
                            format!(
                                "景别 `{f}` 不合法，应为 远/全/中/近/特写（或远景/中景等双字写法）"
                            ),
                            None,
                        ));
                    }
                    Some(f.trim().to_string())
                }
            };
            (subject.to_string(), framing, None)
        }
    };
    // (c) slot 只认目标（D19）：image/video 是节拍 visual 槽位，
    // music 是段落 id；aspect/dur 约束在 spec 里，不进 slot。
    match kind {
        "music" => {
            let sid = section_id(p, k, slot)?;
            not_frozen(p, k, &sid)?;
        }
        _ => {
            let (beat, idx) = visual_target(slot).ok_or_else(|| {
                rej(
                    k,
                    "invalid",
                    format!("slot `{slot}` 应写节拍 visual 槽位，如 S2.b1.visual[1]"),
                    Some("先用 view 看现有的节拍与 visual 槽位"),
                )
            })?;
            let bid = beat_of(p, k, beat)?;
            beat_not_frozen(p, k, &bid)?;
            if idx >= p.beats[&bid].visual.len() {
                return Err(rej(k, "invalid", format!("{bid} 没有 visual[{idx}]"), None));
            }
        }
    }
    // (d) D13 的运行时 stub 判定：配乐库索引未建成（`p.media.music` 为空）
    // 时 `lib-music` 是 stub，报“配乐库还没建成索引”，不报“库里没有”——
    // 两种缺口的文案不许混用（D16）。
    if kind == "music" && p.media.music.is_empty() {
        return Err(rej(
            k,
            "unsupported",
            "配乐库还没建成索引：先跑配乐入库，再找。",
            Some("先跑 clip ingest 把配乐入库，再找"),
        ));
    }
    // 只读本地库查找（不调网络、不生成字节、不写锁文件）。
    let (hit_id, hit_summary, searched, filtered) = match kind {
        "music" => {
            let found = lookup_music(p, &music_need(min_duration));
            let top: Vec<&MusicId> = found.candidates.iter().take(variants).collect();
            if top.is_empty() {
                (None, String::new(), found.searched, found.filtered)
            } else {
                if pick > top.len() {
                    return Err(rej(
                        k,
                        "invalid",
                        format!(
                            "pick {pick} 越界：候选只有 {} 条（variants {variants}）",
                            top.len()
                        ),
                        Some("pick 是 1-based 下标，缺省 1；超出候选数请改小"),
                    ));
                }
                let id = top[pick - 1];
                let m = &p.media.music[id];
                (
                    Some(id.to_string()),
                    format!(
                        "{} BPM，{} 小节，约 {:.0} 秒",
                        m.bpm,
                        m.bars,
                        music_duration_secs(m)
                    ),
                    found.searched,
                    found.filtered,
                )
            }
        }
        "image" => {
            // U3：图片走独立图片库（`media/images.yaml` + provenance），
            // 不复用镜头池、不走 `recall()` 的 ShotView。
            let found = lookup_images(p, &query, framing.as_deref());
            let top: Vec<&ImageId> = found.candidates.iter().take(variants).collect();
            if top.is_empty() {
                (None, String::new(), found.searched, found.filtered)
            } else {
                if pick > top.len() {
                    return Err(rej(
                        k,
                        "invalid",
                        format!(
                            "pick {pick} 越界：候选只有 {} 条（variants {variants}）",
                            top.len()
                        ),
                        Some("pick 是 1-based 下标，缺省 1；超出候选数请改小"),
                    ));
                }
                let id = top[pick - 1];
                let img = &p.media.images[id];
                let summary = match (img.desc.get("景别"), img.desc.get("主体")) {
                    (Some(s), Some(b)) => format!("{s}·{b}"),
                    (Some(s), None) => s.clone(),
                    (None, Some(b)) => b.clone(),
                    _ => String::new(),
                };
                (
                    Some(id.to_string()),
                    summary,
                    found.searched,
                    found.filtered,
                )
            }
        }
        _ => {
            let found = lookup_shots(p, &query, framing.as_deref());
            let top: Vec<&ShotId> = found.candidates.iter().take(variants).collect();
            if top.is_empty() {
                (None, String::new(), found.searched, found.filtered)
            } else {
                if pick > top.len() {
                    return Err(rej(
                        k,
                        "invalid",
                        format!(
                            "pick {pick} 越界：候选只有 {} 条（variants {variants}）",
                            top.len()
                        ),
                        Some("pick 是 1-based 下标，缺省 1；超出候选数请改小"),
                    ));
                }
                let id = top[pick - 1];
                let shot = &p.media.shots[id];
                let summary = match (shot.desc.get("景别"), shot.desc.get("主体")) {
                    (Some(s), Some(b)) => format!("{s}·{b}"),
                    (Some(s), None) => s.clone(),
                    (None, Some(b)) => b.clone(),
                    _ => String::new(),
                };
                (
                    Some(id.to_string()),
                    summary,
                    found.searched,
                    found.filtered,
                )
            }
        }
    };
    // 写两处中的第一处：`generators.yaml` 新增一条（D22）。
    let (mut gens, mut phs) = read_generators(files);
    let taken: std::collections::BTreeSet<String> = gens
        .iter()
        .filter_map(|g| g.get("id").and_then(|x| x.as_str()).map(str::to_string))
        .collect();
    let gen_id = gen_id_for(kind, slot, &taken);
    // spec 只存内容（D20：style/variants/pick 是管线级字段，写成条目一级字段）。
    let mut content_spec = spec.clone();
    content_spec.remove("style");
    content_spec.remove("variants");
    content_spec.remove("pick");
    let spec_value = {
        let mut m = serde_yaml_ng::Mapping::new();
        for (kk, vv) in &content_spec {
            m.insert(YamlValue::String(kk.clone()), YamlValue::String(vv.clone()));
        }
        YamlValue::Mapping(m)
    };
    let status = if hit_id.is_some() {
        "library_hit"
    } else {
        "library_miss"
    };
    let fingerprint = generate::fingerprint(
        kind,
        &query,
        &format!(
            "framing={}\nvariants={variants}\npick={pick}",
            framing.clone().unwrap_or_default()
        ),
        pkg.id,
        None,
    );
    let note = if kind != "music" && style_pack.is_some() {
        YamlValue::String("库查找不应用风格包".to_string())
    } else {
        YamlValue::Null
    };
    // D89：同槽位重复 Generate：本次命中时，未锁定的旧条目被取代——
    // status 改 `superseded`、占位卡删除（否则旧占位卡永远拦住 D27 出口）；
    // 已锁定条目不动；本次未命中时不取代（没挑出东西就没资格取代旧挑选）。
    // D101：取代只针对活条目（library_hit/library_miss）——`discarded` 是终态，
    // 不重写成 superseded；`superseded` 本身也不用再取代。
    if status == "library_hit" {
        let mut superseded: Vec<String> = Vec::new();
        for g in gens.iter_mut() {
            let Some(m) = g.as_mapping_mut() else {
                continue;
            };
            let same_slot = m
                .get(YamlValue::String("slot".to_string()))
                .and_then(|v| v.as_str())
                == Some(slot);
            let locked = m
                .get(YamlValue::String("lock_ref".to_string()))
                .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()));
            let live = m
                .get(YamlValue::String("status".to_string()))
                .and_then(|v| v.as_str())
                .is_some_and(|s| s == "library_hit" || s == "library_miss");
            if same_slot && !locked && live {
                m.insert(
                    YamlValue::String("status".to_string()),
                    yaml_str("superseded"),
                );
                if let Some(id) = m
                    .get(YamlValue::String("id".to_string()))
                    .and_then(|v| v.as_str())
                {
                    superseded.push(id.to_string());
                }
            }
        }
        if !superseded.is_empty() {
            phs.retain(|ph| {
                let id = ph
                    .as_mapping()
                    .and_then(|m| m.get(YamlValue::String("id".to_string())))
                    .and_then(|v| v.as_str());
                !id.is_some_and(|id| superseded.iter().any(|s| s == id))
            });
        }
    }
    gens.push(yaml_map(vec![
        ("id", yaml_str(&gen_id)),
        ("kind", yaml_str(kind)),
        ("spec", spec_value),
        ("style", style_pack.map_or(YamlValue::Null, yaml_str)),
        ("slot", yaml_str(slot)),
        (
            "variants",
            YamlValue::Number(serde_yaml_ng::Number::from(variants as u64)),
        ),
        (
            "pick",
            YamlValue::Number(serde_yaml_ng::Number::from(pick as u64)),
        ),
        ("package", yaml_str(pkg.id)),
        ("fingerprint", yaml_str(&fingerprint)),
        (
            "cost_estimate",
            yaml_map(vec![
                (
                    "amount",
                    YamlValue::Number(serde_yaml_ng::Number::from(0.0f64)),
                ),
                ("currency", yaml_str("USD")),
                ("formula", yaml_str("库内命中零 token、零费用")),
            ]),
        ),
        ("lock_ref", YamlValue::Null),
        (
            "candidate",
            hit_id.clone().map_or(YamlValue::Null, |c| yaml_str(&c)),
        ),
        ("status", yaml_str(status)),
        ("note", note),
    ]));
    // 占位卡（D26/D27）：与正式资产共用同一 gen: id；命中时 state 为
    // generating（查找已跑完、待锁定——占位卡的含义是“这条 gen 还不是已锁资产”，
    // 不是“正在生成字节”）；未命中时 state 为 library_miss。
    let spec_summary = match kind {
        "music" => match spec.get("duration") {
            Some(d) => format!("{query}，{d}"),
            None => query.clone(),
        },
        _ => match &framing {
            Some(f) => format!("{query}，{f}"),
            None => query.clone(),
        },
    };
    let (state, reason) = if let Some(hit) = &hit_id {
        (
            generate::PlaceholderState::Generating,
            format!("命中 {hit}（{hit_summary}），待锁定"),
        )
    } else {
        (
            generate::PlaceholderState::LibraryMiss,
            library_miss_message(kind, &query, searched, variants, filtered),
        )
    };
    let ph = generate::Placeholder {
        id: gen_id,
        kind: kind.to_string(),
        state,
        spec_summary,
        package: pkg.id.to_string(),
        progress: Some((1, 1)),
        est_cost: generate::zero_cost(),
        reason,
        created_by: by.to_string(),
        fallback: "继续剪辑其他部分".to_string(),
    };
    let ph_value = serde_yaml_ng::to_value(&ph).unwrap_or(YamlValue::Null);
    phs.push(ph_value);
    write_generators(files, &gens, &phs);
    Ok(Risk::Medium)
}

/// 新建段落（阶段 5 T3-03 粗剪）：在 structure.yaml 里加一段（空节拍列表），
/// 并把它放进 sequence。`after` 缺省 = 追加到末尾（原则 7：位置规则写死，
/// 不按“智能位置”猜）。新建段落不可能已冻结，无需冻结守卫。
/// 风险中（结构变化，AI 须人审阅，与 AddRule/Move/Swap 同档）。
fn apply_add_section(
    p: &Project,
    files: &mut Files,
    k: usize,
    id: &str,
    role: &str,
    after: &Option<String>,
) -> Result<Risk, Reject> {
    let sid = SectionId::parse(id).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
    if role.trim().is_empty() {
        return Err(rej(k, "invalid", "段落 role 不能为空", None));
    }
    if let Some(a) = after {
        if a == id {
            return Err(rej(k, "invalid", "不能插在自己后面", None));
        }
    }
    // 存在性按演进中的 structure.yaml 校验（原则 5）：同变更集里前面刚建的
    // 段落不在原始工程 p 里，只在 files 里——只查 p 会误判“已存在/不存在”。
    let mut d = doc(files, "structure.yaml");
    if d.find(&["sections", id]).is_some() || p.sections.contains_key(&sid) {
        return Err(rej(k, "invalid", format!("段落 {sid} 已经存在"), None));
    }
    if let Some(a) = after {
        let seq_i = d
            .find(&["sequence"])
            .ok_or_else(|| rej(k, "invalid", "structure.yaml 里找不到 sequence", None))?;
        let items = parse_seq(&d.inline_value(seq_i).unwrap_or_default()).ok_or_else(|| {
            rej(
                k,
                "invalid",
                "structure.yaml 的 sequence 不是行内列表，请手动修改",
                None,
            )
        })?;
        if !items.iter().any(|x| unquote(x) == a.as_str()) {
            return Err(rej(
                k,
                "invalid",
                format!("段落 {a} 不存在"),
                Some("先用 view 看现有的段落"),
            ));
        }
    }
    let sec_i = match d.find(&["sections"]) {
        Some(i) => i,
        None => d.insert(None, "sections", ""),
    };
    let r = d.insert(Some(sec_i), id, "");
    d.insert(Some(r), "role", &q(role));
    d.insert(Some(r), "beats", "[]");
    put(files, "structure.yaml", &d);
    let name = sid.to_string();
    edit_seq(files, k, &["sequence"], |items| {
        let at = match after {
            None => items.len(),
            Some(a) => items
                .iter()
                .position(|x| unquote(x) == a.as_str())
                .map_or(items.len(), |i| i + 1),
        };
        items.insert(at, q(&name));
    })?;
    Ok(Risk::Medium)
}

/// 新建节拍（阶段 5 T3-03 粗剪）：在 content.yaml 里加一拍（行内写法，与
/// overlay 新加节拍同款，Swap/Anchor 的行内分支能读），同时把它挂进所属段落
/// 的 beats 列表。两处写在同一个操作里（原则 5：节拍归属只有一个主人——
/// structure 的 beats 列表与 content 的节拍定义必须同时出现，缺一个加载就报错）。
/// 校验（原则 4：系统替人挡下写不合法的工程）：段落须存在且未冻结；节拍 ID
/// 须以段落 ID 开头、未被占用；旁白/镜头须存在；fit/len 按加载器同款规则校验；
/// 停顿 after 须落在 flex 区间内。旁白重复引用不拒绝（加载器允许；重复是不是
/// 错由断言层 NarrationCoverage 判定，动词只保证数据合法）。
/// 风险中（新内容，AI 须人审阅，与 Swap 同档）。
#[allow(clippy::too_many_arguments)]
fn apply_add_beat(
    p: &Project,
    files: &mut Files,
    k: usize,
    id: &str,
    section: &str,
    after: &Option<String>,
    narration: &Option<String>,
    shot: &Option<String>,
    role: &Option<String>,
    fit: &Option<String>,
    len: &Option<String>,
    pause_after: &Option<String>,
    pause_flex: &Option<String>,
) -> Result<Risk, Reject> {
    let sid = SectionId::parse(section).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
    // 段落存在性按演进中的 structure.yaml 校验（原则 5，同 apply_add_section）：
    // 同变更集里前面刚建的段落只在 files 里。冻结只查原始工程 p（冻结文件
    // 不由创建操作改，新建段落不可能已冻结）。
    let sd = doc(files, "structure.yaml");
    if sd.find(&["sections", section]).is_none() {
        return Err(rej(
            k,
            "invalid",
            format!("段落 {sid} 不存在"),
            Some("先用 add_section 新建段落"),
        ));
    }
    not_frozen(p, k, &sid)?;
    let bid = BeatId::parse(id).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
    if !bid.as_str().starts_with(&format!("{sid}.")) {
        return Err(rej(
            k,
            "invalid",
            format!("节拍 {bid} 不属于段落 {sid}（节拍 ID 必须以所属段落 ID 开头）"),
            None,
        ));
    }
    // 重复按演进中的 content.yaml 校验（同变更集里刚建的节拍只在 files 里）。
    let cd = doc(files, "content.yaml");
    if cd.find(&["beats", id]).is_some() || p.beats.contains_key(&bid) {
        return Err(rej(k, "invalid", format!("节拍 {bid} 已经存在"), None));
    }
    if let Some(a) = after {
        // after 指向的节拍须已在该段的 beats 列表里（按演进中的 structure.yaml 查）。
        let beats_i = sd.find(&["sections", section, "beats"]).ok_or_else(|| {
            rej(
                k,
                "invalid",
                format!("structure.yaml 里找不到 sections.{section}.beats"),
                None,
            )
        })?;
        let items = parse_seq(&sd.inline_value(beats_i).unwrap_or_default())
            .ok_or_else(|| rej(k, "invalid", "该段的 beats 不是行内列表，请手动修改", None))?;
        if !items.iter().any(|x| unquote(x) == a.as_str()) {
            return Err(rej(
                k,
                "invalid",
                format!("节拍 {a} 不在段落 {sid} 里，插不到它后面"),
                Some("先用 view 看该段现有的节拍"),
            ));
        }
    }
    let nid = match narration {
        Some(n) => {
            let nid = NarrationId::parse(n).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
            if !p.narration.contains_key(&nid) {
                return Err(rej(
                    k,
                    "invalid",
                    format!("旁白 {nid} 不存在"),
                    Some("先用 view 看现有的旁白"),
                ));
            }
            Some(nid)
        }
        None => None,
    };
    let shot_id = match shot {
        Some(s) => {
            let shot_id = ShotId::parse(s).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
            if !p.media.shots.contains_key(&shot_id) {
                return Err(rej(
                    k,
                    "invalid",
                    format!("镜头 {shot_id} 不在素材索引中"),
                    Some("用 query 列出候选镜头"),
                ));
            }
            Some(shot_id)
        }
        None => None,
    };
    let fit_v = match fit.as_deref() {
        None => None,
        Some(f @ ("rigid" | "fill" | "bars" | "fixed")) => Some(f),
        Some(other) => {
            return Err(rej(
                k,
                "invalid",
                format!("未知的 fit `{other}`"),
                Some("可选：rigid、fill、bars、fixed"),
            ));
        }
    };
    let len_v = match (fit_v, len) {
        (Some("fixed"), None) => {
            return Err(rej(
                k,
                "invalid",
                "fit: fixed 必须写 len",
                Some("例如 len: 3.2s"),
            ));
        }
        (Some("fixed"), Some(l)) => {
            let t = parse_duration(l, None).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
            if t <= Tick::ZERO {
                return Err(rej(k, "invalid", "len 必须为正", None));
            }
            Some(l.clone())
        }
        (_, Some(l)) => {
            return Err(rej(
                k,
                "invalid",
                format!(
                    "len 只能和 fit: fixed 一起用（给了 len: {l}，fit 却是 {}）",
                    fit_v.unwrap_or("fill")
                ),
                None,
            ));
        }
        (_, None) => None,
    };
    // 停顿默认值写死在动词定义里（原则 5：默认值只有一个主人）：
    // after 0.4s / flex 0.2s..0.8s，夹具多数节拍用的就是这个值。
    let pause_after_v = pause_after.as_deref().unwrap_or("0.4s");
    let pause_flex_v = pause_flex.as_deref().unwrap_or("0.2s..0.8s");
    let after_t =
        parse_duration(pause_after_v, None).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
    let (lo, hi) =
        parse_range(pause_flex_v, None).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
    if lo < Tick::ZERO || after_t < lo || after_t > hi {
        return Err(rej(
            k,
            "invalid",
            "停顿 after 必须落在 flex 区间内，且不能为负",
            None,
        ));
    }
    let mut parts: Vec<(String, String)> = Vec::new();
    if let Some(n) = &nid {
        parts.push((
            "voice".to_string(),
            format_map(&[
                ("narration".to_string(), q(n.as_str())),
                ("fit".to_string(), "rigid".to_string()),
            ]),
        ));
    }
    if let Some(s) = &shot_id {
        let mut vis: Vec<(String, String)> = vec![
            ("shot".to_string(), q(s.as_str())),
            ("role".to_string(), q(role.as_deref().unwrap_or("a-roll"))),
        ];
        if let Some(f) = fit_v {
            vis.push(("fit".to_string(), f.to_string()));
        }
        if let Some(l) = &len_v {
            vis.push(("len".to_string(), q(l)));
        }
        parts.push(("visual".to_string(), format_seq(&[format_map(&vis)])));
    }
    parts.push((
        "pause".to_string(),
        format_map(&[
            ("after".to_string(), q(pause_after_v)),
            ("flex".to_string(), q(pause_flex_v)),
        ]),
    ));
    let beat_line = format_map(&parts);
    let mut d = doc(files, "content.yaml");
    let beats_i = match d.find(&["beats"]) {
        Some(i) => i,
        None => d.insert(None, "beats", ""),
    };
    d.insert(Some(beats_i), id, &beat_line);
    put(files, "content.yaml", &d);
    edit_seq(files, k, &["sections", section, "beats"], |items| {
        let at = match after {
            None => items.len(),
            Some(a) => items
                .iter()
                .position(|x| unquote(x) == a.as_str())
                .map_or(items.len(), |i| i + 1),
        };
        items.insert(at, q(id));
    })?;
    Ok(Risk::Medium)
}

/// 半径内 Generate（TTS）的成本预估（原则 4：成本由程序算，不让模型编数字；
/// 原则 8：生成前先看到代价再决定）。字数按口语文本切词，时长按锁文件旧句长
/// （同文本、同 rate，换声音不改时长）；MiMo 限时免费、官方未公布单价，
/// 换算不成人民币，price 为 null 并明说，不编单价。
///
/// C-M3（D29）：本函数是 tts 分支的原样，形状与 `price: null` 口径一字不动；
/// 只含 tts op 的变更集仍返回这个顶层形状（现有单测与考试的
/// `GenEstimate` 检查都读顶层 `slots`，见 `exam.rs`）。
fn tts_gen_estimate(p: &Project, ops: &[Op]) -> Option<Value> {
    let mut slots: Vec<String> = Vec::new();
    let mut sentences: Vec<Value> = Vec::new();
    let mut total_words = 0i64;
    let mut total_dur_cs = 0i64;
    for op in ops {
        let Op::Generate { kind, slot, .. } = op else {
            continue;
        };
        if kind.as_str() != "tts" {
            continue;
        }
        slots.push(slot.clone());
        for nid in generate_narrations(p, slot) {
            let Some(n) = p.narration.get(&nid) else {
                continue;
            };
            let spoken = spoken_text(&n.text);
            let words = split_words(&spoken);
            let dur_cs = p.tts.get(&nid).map(|t| to_cs(t.dur.0));
            total_words += words.len() as i64;
            total_dur_cs += dur_cs.unwrap_or(0);
            sentences.push(json!({
                "id": nid.as_str(),
                "words": words.len(),
                "est_dur_cs": dur_cs,
            }));
        }
    }
    if slots.is_empty() {
        return None;
    }
    Some(json!({
        "kind": "tts",
        "slots": slots,
        "sentences": sentences,
        "total_words": total_words,
        "total_est_dur_cs": total_dur_cs,
        "price": null,
        "note": "MiMo 限时免费、官方未公布单价，无法换算成人民币；预估只给字数与时长",
    }))
}

/// 微美元金额格式化：去尾零（720000 → "0.72"，27000 → "0.027"）。整数运算。
fn fmt_micro_usd(micro: i64) -> String {
    let dollars = micro / 1_000_000;
    let frac = micro % 1_000_000;
    if frac == 0 {
        return dollars.to_string();
    }
    let s = format!("{dollars}.{frac:06}");
    s.trim_end_matches('0').to_string()
}

/// reserved 生成包的预留预估（设计 §3.4 的成本公式，D28：只给预留预估，
/// `confidence: estimate_only`、`executable: false`，不计入可执行总价）。
/// 数值按公式算，不编单价：image 默认 1K 档、variants 缺省 3（生成）；
/// video 默认 720p、dur 缺省 6 秒、重抽系数 2；music 正式价 $0.08/首。
/// 返回整数微美元（1 美元 = 1_000_000），公式文本里仍写人类可读的美元数。
// 工作区禁浮点运算，这里窄 allow：video 一支把 spec 的秒数（f64）换算成微美元只有
// 一次乘法加取整，其余分支全是整数；金额一出本函数即为整数，不再做浮点运算。
#[allow(clippy::float_arithmetic)]
fn reserved_estimate(kind: &str, spec: &BTreeMap<String, String>) -> (i64, String) {
    match kind {
        "image" => {
            let variants = spec
                .get("variants")
                .and_then(|v| v.trim().parse::<usize>().ok())
                .filter(|n| *n > 0)
                .unwrap_or(3);
            let micro = 9_000 * variants as i64;
            (
                micro,
                format!(
                    "1K $0.009/张 × variants {} = ${}",
                    variants,
                    fmt_micro_usd(micro)
                ),
            )
        }
        "video" => {
            let secs = parse_video_dur_secs(spec);
            let micro = (secs * 120_000.0).round() as i64;
            (
                micro,
                format!(
                    "720p $0.06/秒 × {} 秒 × 重抽系数 2 = ${}（不含 5.5% 购 credit 手续费）",
                    secs,
                    fmt_micro_usd(micro)
                ),
            )
        }
        _ => (80_000, "正式价 $0.08/首 × 1 首（预览期 $0）".to_string()),
    }
}

/// reserved 包在 dry-run 里的说明（设计 §6.2 示例的 detail 写法）。
fn reserved_detail(kind: &str) -> &'static str {
    match kind {
        "image" => "生图服务商未接通（FLUX 3 Klein 槽位已留）；当前走库查找，库里没有匹配的图片",
        "video" => "生视频服务商未接通（Wan 3.0 槽位已留）；当前走库查找，库里没有匹配的视频",
        _ => "AI 配乐服务商未接通（Lyria 3 Pro 槽位已留）；当前走库查找，库里没有匹配的配乐",
    }
}

/// Generate 的成本预估（C-M3，D28/D29）。
///
/// 形状（最终版，见 C 路汇报）：
/// - 只含 tts op 时：返回 `tts_gen_estimate` 的旧顶层形状，一字不动；
/// - 含 image / video / music op 时：返回新形状
///   `{items, total_executable_cost, total_reserved_estimate}`，其中 tts 项
///   是旧形状对象原样嵌进 `items`，库查找项为
///   `{kind, slot, status: library_hit | library_miss, detail, cost: {amount_micro_usd: 0,
///   currency: USD, formula: "库内命中零 token、零费用", confidence: exact}}`，
///   未命中时另附一项 reserved 预留预估（`status: reserved`、`confidence:
///   estimate_only`、`executable: false`，不计入可执行总价）；
/// - 无任何 Generate op 时仍返回 `None`。
///
/// 金额一律整数微美元（`amount_micro_usd`，1 美元 = 1_000_000）：提案历史
/// 走 `canon::to_bytes`，浮点数会被拒（`clip propose` 在写历史时报
/// internal 错误），所以 0.72 美元存 720000、0.027 美元存 27000，公式
/// 文本里仍写人类可读的美元数。
/// 总价只汇总“可执行且已知”的成本（D28）：库查找 0 计入、TTS 单价未知
///（null）不计入并附注、reserved 预留另列不混进可执行总价。
fn gen_estimate(p: &Project, ops: &[Op]) -> Option<Value> {
    let gens: Vec<(&String, &BTreeMap<String, String>, &String)> = ops
        .iter()
        .filter_map(|op| match op {
            Op::Generate { kind, spec, slot } => Some((kind, spec, slot)),
            _ => None,
        })
        .collect();
    if gens.is_empty() {
        return None;
    }
    let has_non_tts = gens
        .iter()
        .any(|(kind, _, _)| canonical_kind(kind) != Some("tts"));
    if !has_non_tts {
        return tts_gen_estimate(p, ops);
    }
    let mut items: Vec<Value> = Vec::new();
    let mut total_reserved: i64 = 0;
    let mut has_unknown = false;
    if gens
        .iter()
        .any(|(kind, _, _)| canonical_kind(kind) == Some("tts"))
    {
        if let Some(tts) = tts_gen_estimate(p, ops) {
            items.push(tts);
            has_unknown = true;
        }
    }
    for (kind, spec, slot) in &gens {
        let Some(canon) = canonical_kind(kind) else {
            continue;
        };
        if canon == "tts" || canon == "chart" {
            continue;
        }
        let (status, detail, hit) = match canon {
            "music" => {
                let min_dur = spec
                    .get("duration")
                    .and_then(|d| parse_min_duration(d).ok());
                let found = lookup_music(p, &music_need(min_dur));
                let variants = spec
                    .get("variants")
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .filter(|n| *n > 0)
                    .unwrap_or(5);
                let top: Vec<&MusicId> = found.candidates.iter().take(variants).collect();
                let query = spec
                    .get("mood")
                    .or_else(|| spec.get("style"))
                    .cloned()
                    .unwrap_or_default();
                match top.first() {
                    Some(id) => {
                        let m = &p.media.music[id];
                        (
                            "library_hit",
                            format!(
                                "命中 {id}（{} BPM，{} 小节，约 {:.0} 秒）",
                                m.bpm,
                                m.bars,
                                music_duration_secs(m)
                            ),
                            true,
                        )
                    }
                    None => (
                        "library_miss",
                        library_miss_message(
                            canon,
                            &query,
                            found.searched,
                            variants,
                            found.filtered,
                        ),
                        false,
                    ),
                }
            }
            "image" => {
                // U3：图片走独立图片库（`media/images.yaml` + provenance），
                // 不复用镜头池、不走 `recall()` 的 ShotView。
                let subject = spec.get("subject").cloned().unwrap_or_default();
                let framing = spec.get("framing").map(String::as_str);
                let found = lookup_images(p, &subject, framing);
                let variants = spec
                    .get("variants")
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .filter(|n| *n > 0)
                    .unwrap_or(5);
                let top: Vec<&ImageId> = found.candidates.iter().take(variants).collect();
                match top.first() {
                    Some(id) => {
                        let img = &p.media.images[id];
                        let summary = match (img.desc.get("景别"), img.desc.get("主体")) {
                            (Some(s), Some(b)) => format!("{s}·{b}"),
                            (Some(s), None) => s.clone(),
                            (None, Some(b)) => b.clone(),
                            _ => String::new(),
                        };
                        ("library_hit", format!("命中 {id}（{summary}）"), true)
                    }
                    None => (
                        "library_miss",
                        library_miss_message(
                            canon,
                            &subject,
                            found.searched,
                            variants,
                            found.filtered,
                        ),
                        false,
                    ),
                }
            }
            _ => {
                let subject = spec.get("subject").cloned().unwrap_or_default();
                let framing = spec.get("framing").map(String::as_str);
                let found = lookup_shots(p, &subject, framing);
                let variants = spec
                    .get("variants")
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .filter(|n| *n > 0)
                    .unwrap_or(5);
                let top: Vec<&ShotId> = found.candidates.iter().take(variants).collect();
                match top.first() {
                    Some(id) => {
                        let shot = &p.media.shots[id];
                        let summary = match (shot.desc.get("景别"), shot.desc.get("主体")) {
                            (Some(s), Some(b)) => format!("{s}·{b}"),
                            (Some(s), None) => s.clone(),
                            (None, Some(b)) => b.clone(),
                            _ => String::new(),
                        };
                        ("library_hit", format!("命中 {id}（{summary}）"), true)
                    }
                    None => (
                        "library_miss",
                        library_miss_message(
                            canon,
                            &subject,
                            found.searched,
                            variants,
                            found.filtered,
                        ),
                        false,
                    ),
                }
            }
        };
        items.push(json!({
            "kind": canon,
            "slot": slot,
            "status": status,
            "detail": detail,
            "cost": {"amount_micro_usd": 0, "currency": "USD", "formula": "库内命中零 token、零费用", "confidence": "exact"},
        }));
        if !hit {
            let (amount, formula) = reserved_estimate(canon, spec);
            total_reserved += amount;
            items.push(json!({
                "kind": canon,
                "slot": slot,
                "status": "reserved",
                "detail": reserved_detail(canon),
                "cost": {"amount_micro_usd": amount, "currency": "USD", "formula": formula, "confidence": "estimate_only", "executable": false},
            }));
        }
    }
    let mut exec_total = json!({"amount_micro_usd": 0, "currency": "USD"});
    if has_unknown {
        exec_total["note"] = json!("TTS 单价未知，未计入总价");
    }
    Some(json!({
        "items": items,
        "total_executable_cost": exec_total,
        "total_reserved_estimate": {"amount_micro_usd": total_reserved, "currency": "USD", "note": "预留预估（未接通，不计入可执行总价）"},
    }))
}

/// 一组操作会改到哪些段落（用于租约检查）。`None` = 影响全片（意图、段落顺序、全片规则）
/// 或者判断不了：这种情况下任何别人的租约都会挡住它。
pub fn touched(p: &Project, ops: &[Op]) -> Option<std::collections::BTreeSet<SectionId>> {
    let mut out = std::collections::BTreeSet::new();
    for op in ops {
        let hit: Option<Vec<SectionId>> = match op {
            Op::Set { target, .. } => {
                if target.starts_with("intent.") {
                    return None;
                }
                match target.strip_suffix(".budget") {
                    Some(sec) => SectionId::parse(sec).ok().map(|s| vec![s]),
                    None => target
                        .split(".pause")
                        .next()
                        .and_then(|b| section_of_beat_str(p, b))
                        .map(|s| vec![s]),
                }
            }
            Op::Swap { target, .. } => visual_target(target)
                .and_then(|(b, _)| section_of_beat_str(p, b))
                .map(|s| vec![s]),
            Op::Trim { target, .. } => visual_target(target)
                .and_then(|(b, _)| section_of_beat_str(p, b))
                .map(|s| vec![s]),
            Op::Remove { target } => {
                if let Ok(s) = SectionId::parse(target) {
                    Some(vec![s])
                } else if target.starts_with("n:") {
                    beat_of_narration(p, target)
                        .and_then(|b| section_of(p, &b).cloned())
                        .map(|s| vec![s])
                } else {
                    section_of_beat_str(p, target).map(|s| vec![s])
                }
            }
            Op::Retext { target, .. } => beat_of_narration(p, target)
                .and_then(|b| section_of(p, &b).cloned())
                .map(|s| vec![s]),
            Op::Mark { .. } => Some(Vec::new()),
            Op::Anchor { target, .. } => OverrideId::parse(target)
                .ok()
                .and_then(|o| p.overrides.get(&o))
                .and_then(|o| section_of(p, &o.beat).cloned())
                .map(|s| vec![s]),
            Op::AddRule { scope, .. } => {
                if let Some(sec) = scope.get("section") {
                    SectionId::parse(sec).ok().map(|s| vec![s])
                } else if let Some(b) = scope.get("beat") {
                    section_of_beat_str(p, b).map(|s| vec![s])
                } else {
                    return None;
                }
            }
            // AddSection 新建段落：新段落还不存在，影响全片（原则 5：新建的东西
            // 没有旧的归属可算，只能按全片计）。
            Op::AddSection { .. } => return None,
            // AddBeat 新建节拍：影响它所属的段落（段落须已存在，否则全片）。
            Op::AddBeat { section, .. } => match SectionId::parse(section) {
                Ok(s) if p.sections.contains_key(&s) => Some(vec![s]),
                _ => return None,
            },
            // Brief 只改一个节拍（或一个画面槽位）的简述：影响该节拍所在段落
            // （原则 5：brief 的主人就是那个 visual 项，不扩散）。
            Op::Brief { target, .. } => {
                let beat = visual_target(target)
                    .map(|(b, _)| b.to_string())
                    .unwrap_or_else(|| target.clone());
                section_of_beat_str(p, &beat).map(|s| vec![s])
            }
            // Generate 改旁白的声音引用：影响用到这些旁白的段落
            // （原则 5：voice 引用归 narration.yaml，波及范围由引用关系算出来）。
            Op::Generate { slot, .. } => {
                let nids = generate_narrations(p, slot);
                if nids.is_empty() {
                    return None;
                }
                Some(sections_of_narrations(p, &nids))
            }
            // 重合成一句：影响用到这句旁白的段落；不带目标 = 全片
            Op::Resynth { target: Some(t) } => beat_of_narration(p, t)
                .and_then(|b| section_of(p, &b).cloned())
                .map(|s| vec![s]),
            _ => return None,
        };
        out.extend(hit?);
    }
    Some(out)
}

/// Swap 的槽位守卫（D99）：Swap 只换 `shot:` 槽位。
/// - 槽位写了 `gen:` → 拒绝：画面由已锁定的 Generate 条目决定（原则⑤），
///   Swap 只写 `shot:` 会与 `gen:` 混写（D90 三选一）；要换画面先
///   `clip discard <gen-id>` 丢弃旧条目，再重新 Generate；
/// - 槽位写了 `image:`（无 `shot:`）→ 拒绝：图片槽位不能换成镜头，
///   `shot:` 与 `image:` 只能写一个；要换画面用 Generate image 重新找图，
///   或手动把槽位改成 `shot:`；
/// - 槽位已混写（`shot:` 与 `gen:` 都有，非法态）→ 同样拒绝，不碰它。
fn guard_swap_slot(m: &[(String, String)], k: usize, target: &str) -> Result<(), Reject> {
    let has = |key: &str| m.iter().any(|(kk, _)| unquote(kk) == key);
    if has("gen") {
        let gen = m
            .iter()
            .find(|(kk, _)| unquote(kk) == "gen")
            .map(|(_, v)| unquote(v))
            .unwrap_or_default();
        return Err(rej(
            k,
            "invalid",
            format!(
                "{target} 是 gen 槽位（{gen}），不能 Swap 成镜头：画面由已锁定的 Generate 条目决定"
            ),
            Some("先 `clip discard <gen-id>` 丢弃旧条目，再重新 Generate"),
        ));
    }
    if has("image") && !has("shot") {
        return Err(rej(
            k,
            "invalid",
            format!("{target} 是图片槽位，不能 Swap 成镜头（shot 与 image 只能写一个）"),
            Some("要换画面请用 Generate image 重新找图，或手动把槽位改成 shot:"),
        ));
    }
    Ok(())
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
            if let Some(vi) = d.find(&["beats", beat, "visual"]) {
                // 块式写法：visual 是单独的键，下面是列表项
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
                guard_swap_slot(&m, k, target)?;
                map_set(&mut m, "shot", &q(shot));
                d.set_item(j, &format_map(&m));
            } else {
                // 行内写法：overlay 新加的节拍整行是 flow 映射
                // （patch_yaml 写新映射键时用行内式），visual 列表嵌在这一行里，
                // 解析后改 shot 再写回整行。原则 7：动词的行为不该随 YAML 写法变。
                let bi = d.find(&["beats", beat]).ok_or_else(|| {
                    rej(k, "invalid", format!("content.yaml 里找不到 {beat}"), None)
                })?;
                let inline = d.inline_value(bi).ok_or_else(|| {
                    rej(
                        k,
                        "invalid",
                        format!("{beat} 不是行内写法，请手动修改"),
                        None,
                    )
                })?;
                let mut beat_map = parse_map(&inline).ok_or_else(|| {
                    rej(
                        k,
                        "invalid",
                        format!("{beat} 不是行内写法 {{visual: …}}，请手动修改"),
                        None,
                    )
                })?;
                let visual = beat_map
                    .iter()
                    .find(|(kk, _)| unquote(kk) == "visual")
                    .map(|(_, vv)| vv.clone())
                    .ok_or_else(|| rej(k, "invalid", format!("{beat} 没有 visual"), None))?;
                let mut seq = parse_seq(&visual).ok_or_else(|| {
                    rej(
                        k,
                        "invalid",
                        format!("{beat}.visual 不是列表写法，请手动修改"),
                        None,
                    )
                })?;
                let item = seq.get(idx).ok_or_else(|| {
                    rej(
                        k,
                        "invalid",
                        format!("content.yaml 里找不到 {target}"),
                        None,
                    )
                })?;
                let mut m = parse_map(item).ok_or_else(|| {
                    rej(
                        k,
                        "invalid",
                        format!("{target} 不是行内写法 {{shot: …}}，请手动修改"),
                        None,
                    )
                })?;
                guard_swap_slot(&m, k, target)?;
                map_set(&mut m, "shot", &q(shot));
                seq[idx] = format_map(&m);
                map_set(&mut beat_map, "visual", &format_seq(&seq));
                d.set_inline(bi, &format_map(&beat_map))
                    .map_err(|e| rej(k, "invalid", e, None))?;
            }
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
            if let Some(i) = d.find(&[target, "anchor"]) {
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
            } else {
                // 行内写法：overlay 新加的补丁整行是 flow 映射，
                // anchor 嵌在这一行里，解析后改 anchor 再写回整行。原则 7。
                let pi = d.find(&[target]).ok_or_else(|| {
                    rej(
                        k,
                        "invalid",
                        format!("overrides.yaml 里找不到 {target}"),
                        None,
                    )
                })?;
                let inline = d.inline_value(pi).ok_or_else(|| {
                    rej(
                        k,
                        "invalid",
                        format!("{target} 不是行内写法，请手动修改"),
                        None,
                    )
                })?;
                let mut patch_map = parse_map(&inline).ok_or_else(|| {
                    rej(
                        k,
                        "invalid",
                        format!("{target} 不是行内写法 {{anchor: …}}，请手动修改"),
                        None,
                    )
                })?;
                map_set(&mut patch_map, "anchor", &format_map(&items));
                patch_map.retain(|(kk, _)| unquote(kk) != "alt");
                d.set_inline(pi, &format_map(&patch_map))
                    .map_err(|e| rej(k, "invalid", e, None))?;
            }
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
            // D92：Trim 拒绝图片槽位——静帧没有媒体窗口可修整；改时长用
            // fit: fixed + len。
            if p.beats[&bid].visual[idx].image.is_some() {
                return Err(rej(
                    k,
                    "invalid",
                    format!("{target} 是图片槽位：静帧没有媒体窗口可修整"),
                    Some("改时长用 fit: fixed + len"),
                ));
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
        Op::AddSection { id, role, after } => apply_add_section(p, files, k, id, role, after),
        Op::AddBeat {
            id,
            section,
            after,
            narration,
            shot,
            role,
            fit,
            len,
            pause_after,
            pause_flex,
        } => apply_add_beat(
            p,
            files,
            k,
            id,
            section,
            after,
            narration,
            shot,
            role,
            fit,
            len,
            pause_after,
            pause_flex,
        ),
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
        Op::Brief { target, brief } => apply_brief(p, files, k, target, brief),
        Op::Generate { kind, spec, slot } => apply_generate(p, files, k, kind, spec, slot, by),
        Op::Answer { .. } => Err(rej(
            k,
            "invalid",
            "内部错误：answer 应该在 propose 时展开成具体操作",
            None,
        )),
        Op::Resynth { target } => {
            if let Some(t) = target {
                let nid =
                    NarrationId::parse(t).map_err(|e| rej(k, "invalid", e.to_string(), None))?;
                if !p.narration.contains_key(&nid) {
                    return Err(rej(
                        k,
                        "invalid",
                        format!("旁白 {t} 不存在"),
                        Some("用 view {} 看已有的旁白句"),
                    ));
                }
                if let Some(b) = beat_of_narration(p, t) {
                    beat_not_frozen(p, k, &b)?;
                }
            }
            Ok(Risk::Low)
        }
    }
}

/// 重合成这类“效果操作”不改源文件，只在 commit 时由 CLI 层执行（D-29）。
pub fn is_effect(op: &Op) -> bool {
    matches!(op, Op::Resynth { .. })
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
    let effects = ops.iter().filter(|o| is_effect(o)).count();
    if effects > 0 && effects < ops.len() {
        return Err(Reject::global(
            "invalid",
            "重合成要单独一个变更集，不能和别的改动放在一起",
            Some("先提交文字或结构上的改动，再单独提出重合成"),
        ));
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
    if changed.is_empty() && effects == 0 {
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
    let gen_estimate = gen_estimate(&p, &ops);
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
        gen_estimate,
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
    fn set_music_level_on_flow_style_beat() {
        // T1-04：S2.b1 的 music 是行内写法，Set level 应改写进同一行内映射，
        // 且加载后读到 -12。
        let src = fixture();
        let prop = propose(&src, vec![set("S2.b1.music.level", "-12dB")], "ai", "").unwrap();
        assert_eq!(prop.risk, Risk::Low);
        assert_eq!(prop.files, vec!["content.yaml".to_string()]);
        assert!(!prop.needs_review());
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "ai").unwrap();
        let after = load(&a.src).unwrap();
        let bid = BeatId::parse("S2.b1").unwrap();
        assert_eq!(after.beats[&bid].music.as_ref().unwrap().level, Some(-12));
        let text = a.src.get("content.yaml").unwrap();
        // q() 会给以 `-` 开头的值加引号（防 YAML 误读），加载后仍是 -12dB
        assert!(
            text.contains("level: \"-12dB\""),
            "行内 music 块里应有 level：{text}"
        );
    }

    #[test]
    fn set_music_level_rejects_invalid_and_musicless_beat() {
        let src = fixture();
        for bad in ["5dB", "-70dB", "abc", "-12"] {
            assert!(
                propose(&src, vec![set("S2.b1.music.level", bad)], "ai", "").is_err(),
                "{bad} 应被拒绝"
            );
        }
        // S1.b1 没有音乐
        assert!(propose(&src, vec![set("S1.b1.music.level", "-12dB")], "ai", "").is_err());
        // 不存在的节拍
        assert!(propose(&src, vec![set("S9.b9.music.level", "-12dB")], "ai", "").is_err());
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
    fn swap_on_flow_style_beat() {
        // overlay（patch_yaml）新加的节拍整行是 flow 映射；Swap 要能改它。
        // 原则 7：动词的行为不该随 YAML 写法变。
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../golden/fixtures/explainer");
        let mut src = SourceSet::read_dir(&dir).unwrap();
        let content = src.get("content.yaml").unwrap().to_string();
        let patched = yedit::patch_yaml(
            &content,
            &serde_yaml_ng::from_str(
                "beats:\n  S4.b5:\n    visual:\n      - {shot: \"shot:B.4\", role: b-roll, fit: fixed, len: 6s}\n    music: {cue: M2, fit: bars}\n    pause: {after: 0s, flex: 0s..0s}\n",
            )
            .unwrap(),
        )
        .unwrap();
        assert!(
            patched.contains("S4.b5: {"),
            "新节拍应写成行内式：{patched}"
        );
        src.insert("content.yaml", patched);
        let structure = src.get("structure.yaml").unwrap().to_string();
        let patched = yedit::patch_yaml(
            &structure,
            &serde_yaml_ng::from_str(
                "sections:\n  S4:\n    beats: [S4.b1, S4.b2, S4.b3, S4.b4, S4.b5]\n",
            )
            .unwrap(),
        )
        .unwrap();
        src.insert("structure.yaml", patched);
        let prop = propose(
            &src,
            vec![Op::Swap {
                target: "S4.b5.visual[0]".into(),
                shot: "shot:B.11".into(),
            }],
            "ai",
            "",
        )
        .unwrap();
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "ai").unwrap();
        let after = a.src.get("content.yaml").unwrap();
        assert!(after.contains("\"shot:B.11\""), "{after}");
        assert!(after.contains("S4.b1:"), "其余节拍不动：{after}");
    }

    #[test]
    fn swap_guard_rejects_gen_and_image_slots() {
        // D99：gen 槽位与图片槽位不能 Swap 成镜头（守卫本身，纯函数级）。
        let gen = parse_map("{gen: \"gen:vid.S2.2\", role: b-roll, fit: fill}").unwrap();
        let e = guard_swap_slot(&gen, 0, "S2.b2.visual[0]").unwrap_err();
        assert!(e.message.contains("gen 槽位"), "{}", e.message);
        assert!(
            e.fix.as_deref().unwrap_or("").contains("clip discard"),
            "{:?}",
            e.fix
        );
        let img = parse_map("{image: img:sea, role: b-roll, fit: fill}").unwrap();
        let e = guard_swap_slot(&img, 0, "S2.b2.visual[0]").unwrap_err();
        assert!(e.message.contains("图片槽位"), "{}", e.message);
        // 混写（shot + gen）同样拒绝，不碰。
        let mixed = parse_map("{shot: \"shot:B.3\", gen: \"gen:vid.S2.2\", role: b-roll}").unwrap();
        assert!(guard_swap_slot(&mixed, 0, "S2.b2.visual[0]").is_err());
        // 普通 shot 槽位放行。
        let shot = parse_map("{shot: \"shot:B.3\", role: b-roll, fit: fill}").unwrap();
        assert!(guard_swap_slot(&shot, 0, "S2.b2.visual[0]").is_ok());
    }

    #[test]
    fn anchor_on_flow_style_patch() {
        // overlay 新加的补丁整行是 flow 映射；Anchor 要能改它的 anchor。原则 7。
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../golden/fixtures/explainer");
        let mut src = SourceSet::read_dir(&dir).unwrap();
        let text = src.get("overrides.yaml").unwrap().to_string();
        let patched = yedit::patch_yaml(
            &text,
            &serde_yaml_ng::from_str(
                "ov99:\n  anchor: {at: \"shot:B.4@+0s\", offset: 0f}\n  target: S4.b1.visual[0]\n  patch: {cut: in}\n  by: human\n",
            )
            .unwrap(),
        )
        .unwrap();
        assert!(patched.contains("ov99: {"), "新补丁应写成行内式：{patched}");
        src.insert("overrides.yaml", patched);
        let prop = propose(
            &src,
            vec![Op::Anchor {
                target: "ov99".into(),
                at: "bar:M2.2.b1".into(),
                offset: None,
            }],
            "ai",
            "",
        )
        .unwrap();
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "ai").unwrap();
        let after = a.src.get("overrides.yaml").unwrap();
        assert!(after.contains("bar:M2.2.b1"), "{after}");
        assert!(!after.contains("shot:B.4@+0s"), "旧锚点应已换掉：{after}");
        assert!(after.contains("ov10:"), "其余补丁不动：{after}");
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
        // 空 brief 通不过校验（缺 景别），不是 unsupported
        let brief = propose(
            &src,
            vec![Op::Brief {
                target: "S2.b2".into(),
                brief: BTreeMap::new(),
            }],
            "ai",
            "",
        );
        assert_eq!(brief.unwrap_err().code, "invalid");
        // C-M3：image 有库查找包了，不再报“没有图片生成管线”；spec 不全时是
        // invalid（缺 subject），不是 unsupported。
        let gen = propose(
            &src,
            vec![Op::Generate {
                kind: "image".into(),
                spec: BTreeMap::new(),
                slot: "S2.b1".into(),
            }],
            "ai",
            "",
        );
        let err = gen.unwrap_err();
        assert_eq!(err.code, "invalid");
        assert!(err.message.contains("subject"), "{}", err.message);
        assert!(!err.message.contains("图片生成管线"), "{}", err.message);
        assert!(!err.message.contains("这一轮还不支持"), "{}", err.message);
        let noop = propose(&src, vec![set("S2.b2.pause", "0.6s")], "ai", "");
        assert_eq!(noop.unwrap_err().code, "invalid");
    }

    fn brief_map() -> BTreeMap<String, String> {
        [
            ("景别".to_string(), "近".to_string()),
            ("主体".to_string(), "手".to_string()),
            ("动作".to_string(), "拧紧螺丝".to_string()),
            ("环境".to_string(), "车间".to_string()),
        ]
        .into_iter()
        .collect()
    }

    #[test]
    fn brief_writes_brief_and_validates() {
        let src = fixture();
        let prop = propose(
            &src,
            vec![Op::Brief {
                target: "S2.b2".into(),
                brief: brief_map(),
            }],
            "human",
            "写简述",
        )
        .unwrap();
        assert_eq!(prop.files, vec!["content.yaml".to_string()]);
        assert_eq!(prop.risk, Risk::Medium);
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "human").unwrap();
        let content = a.src.get("content.yaml").unwrap();
        assert!(content.contains("brief:"), "{content}");
        assert!(content.contains("景别"), "{content}");
        let p2 = load(&a.src).unwrap();
        assert_eq!(
            p2.beats[&BeatId::parse("S2.b2").unwrap()].visual[0].brief,
            Some(brief_map())
        );
        // 景别不在 5 档里：拒绝
        let mut bad = brief_map();
        bad.insert("景别".into(), "超大全景".into());
        let err = propose(
            &src,
            vec![Op::Brief {
                target: "S2.b2".into(),
                brief: bad,
            }],
            "human",
            "",
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid");
        // 缺主体：拒绝
        let mut bad = brief_map();
        bad.remove("主体");
        let err = propose(
            &src,
            vec![Op::Brief {
                target: "S2.b2".into(),
                brief: bad,
            }],
            "human",
            "",
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid");
    }

    /// 夹具 voices.yaml 里加一个 narrator_b（mimo / 苏打），供 Generate 测试用。
    fn with_narrator_b(mut src: SourceSet) -> SourceSet {
        src.insert(
            "voices.yaml",
            "narrator: {provider: mimo, voice: 茉莉, rate: 1.0}\nnarrator_b: {provider: mimo, voice: 苏打, rate: 1.0}\n"
                .to_string(),
        );
        src
    }

    /// 给夹具补一张测试图片：`media/images.yaml` 写 img:factory（远/工厂/静止/
    /// 黄昏，授权 true）+ 索引 provenance 表补 risk: clean 行。
    /// U3：图片走独立图片库，不进 shots 表；黄金夹具本身不动，用内存覆盖。
    fn with_test_images(mut src: SourceSet) -> SourceSet {
        src.insert(
            "media/images.yaml",
            "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    w: 1920\n    h: 1080\n    authorized: true\n".to_string(),
        );
        let idx = src.get("media/index.yaml").unwrap().to_string();
        src.insert(
            "media/index.yaml",
            format!(
                "{idx}\nprovenance:\n  media/pixabay/factory.jpg: {{source_url: \"https://pixabay.com/photos/factory\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}}\n"
            ),
        );
        src
    }

    /// 给夹具 index.yaml 追加 provenance 表（内存内，不动 golden 夹具文件）：
    /// rows 是 (src, risk, tags)；只为风险过滤测试供干净档素材。
    fn with_provenance(mut src: SourceSet, rows: &[(&str, &str, &[&str])]) -> SourceSet {
        let idx = src.get("media/index.yaml").unwrap().to_string();
        let mut prov = String::from("\nprovenance:\n");
        for (src_path, risk, tags) in rows {
            let tags_yaml = format!("[{}]", tags.join(", "));
            prov.push_str(&format!(
                "  {src_path}: {{source_platform: pixabay, license: pixabay, risk: {risk}, tags: {tags_yaml}}}\n"
            ));
        }
        src.insert("media/index.yaml", format!("{idx}{prov}"));
        src
    }

    /// 配乐筛选单测用的索引：镜头/事件沿用夹具原文，音乐表换成调用方给的
    /// YAML 片段，再追加 provenance 表；只为 `lookup_music` 的纯函数单测服务。
    fn music_lookup_src(music_yaml: &str, provenance_yaml: &str) -> SourceSet {
        let mut src = fixture();
        let idx = src.get("media/index.yaml").unwrap().to_string();
        // 夹具音乐表只有 M1 一行，整行换成调用方给的音乐表。
        let old = "  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}";
        assert!(idx.contains(old), "夹具音乐表形状变了，先同步本 helper");
        let idx = idx.replacen(old, music_yaml, 1);
        src.insert(
            "media/index.yaml",
            format!("{idx}\nprovenance:\n{provenance_yaml}"),
        );
        src
    }

    fn gen_tts(slot: &str, voice: &str) -> Op {
        Op::Generate {
            kind: "tts".into(),
            spec: [("voice".to_string(), voice.to_string())]
                .into_iter()
                .collect(),
            slot: slot.into(),
        }
    }

    #[test]
    fn generate_tts_changes_voice_and_estimates() {
        let src = with_narrator_b(fixture());
        let prop = propose(&src, vec![gen_tts("S1", "narrator_b")], "human", "换声音").unwrap();
        assert_eq!(prop.files, vec!["narration.yaml".to_string()]);
        assert_eq!(prop.risk, Risk::Medium);
        // 成本预估：S1 只有 n:S1.1，11 字、锁时长 2.4s；没有单价，price 为 null
        let est = prop.gen_estimate.as_ref().expect("应有成本预估");
        assert_eq!(est["slots"], json!(["S1"]));
        assert_eq!(est["total_words"], 11);
        assert_eq!(est["total_est_dur_cs"], 240);
        assert!(est["price"].is_null(), "{est}");
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "human").unwrap();
        let narr = a.src.get("narration.yaml").unwrap();
        assert!(narr.contains("narrator_b"), "{narr}");
        // 只改了 S1 的 voice 引用，voices.yaml 未动，锁文件未动
        assert_eq!(a.src.get("voices.yaml"), src.get("voices.yaml"));
        assert_eq!(
            a.src.get("locks/tts.lock.json"),
            src.get("locks/tts.lock.json")
        );
        let p2 = load(&a.src).unwrap();
        assert_eq!(
            p2.narration[&NarrationId::parse("n:S1.1").unwrap()].voice,
            "narrator_b"
        );
        assert_eq!(
            p2.narration[&NarrationId::parse("n:S2.1").unwrap()].voice,
            "narrator"
        );
        // 已经是这个声音：拒绝（没改动）
        let same = propose(&src, vec![gen_tts("n:S1.1", "narrator")], "human", "");
        assert_eq!(same.unwrap_err().code, "invalid");
        // 声音包不存在：拒绝
        let missing = propose(&src, vec![gen_tts("S1", "nobody")], "human", "");
        assert_eq!(missing.unwrap_err().code, "invalid");
        // spec 里没写 voice：拒绝
        let no_voice = propose(
            &src,
            vec![Op::Generate {
                kind: "tts".into(),
                spec: BTreeMap::new(),
                slot: "S1".into(),
            }],
            "human",
            "",
        );
        assert_eq!(no_voice.unwrap_err().code, "invalid");
    }

    #[test]
    fn generate_rejects_stub_pack() {
        let mut src = fixture();
        src.insert(
            "voices.yaml",
            "narrator: {provider: mimo, voice: 茉莉, rate: 1.0}\nstub_v: {provider: stub, voice: 占位, rate: 1.0}\n"
                .to_string(),
        );
        let err = propose(&src, vec![gen_tts("S1", "stub_v")], "human", "").unwrap_err();
        assert_eq!(err.code, "unsupported");
        assert!(err.message.contains("替身"), "{}", err.message);
    }

    #[test]
    fn generate_rejects_other_kinds_with_specific_reason() {
        let src = fixture();
        // chart：分支 B（D82），文案全文 + 下一步菜单（菜单在 fix 里），
        // 不含旧文案“没有图表生成管线”，不产生任何产物文件。
        for kind in ["chart", "diagram", "graph"] {
            let err = propose(
                &src,
                vec![Op::Generate {
                    kind: kind.into(),
                    spec: BTreeMap::new(),
                    slot: "S1".into(),
                }],
                "human",
                "",
            )
            .unwrap_err();
            assert_eq!(err.code, "unsupported", "{kind}");
            assert!(
                err.message.contains("geo-base 确定型生成插件未接入。"),
                "{kind}: {}",
                err.message
            );
            assert!(
                !err.message.contains("没有图表生成管线"),
                "{kind}: {}",
                err.message
            );
            assert!(
                err.fix
                    .as_deref()
                    .unwrap_or("")
                    .contains("[1] 用库查找找图"),
                "{kind}: {:?}",
                err.fix
            );
        }
        // 未知 kind：列出已接通的 kind，不含旧文案。
        let err = propose(
            &src,
            vec![Op::Generate {
                kind: "hologram".into(),
                spec: BTreeMap::new(),
                slot: "S1".into(),
            }],
            "human",
            "",
        )
        .unwrap_err();
        assert_eq!(err.code, "unsupported");
        assert!(err.message.contains("没有对应的包"), "{}", err.message);
        assert!(err.message.contains("已接通 tts"), "{}", err.message);
        assert!(
            err.message.contains("image / video / music"),
            "{}",
            err.message
        );
        assert!(
            !err.message.contains("没有对应的生成管线"),
            "{}",
            err.message
        );
        // image/video/music 不再报“没有管线”：spec 不全时是 invalid（缺 subject），
        // spec 全时进库查找（命中或“库里没有”，见下两个测试）。
        for (kind, needle) in [
            ("video", "没有视频生成管线"),
            ("music", "没有配乐生成管线"),
            ("image", "没有图片生成管线"),
        ] {
            let err = propose(
                &src,
                vec![Op::Generate {
                    kind: kind.into(),
                    spec: BTreeMap::new(),
                    slot: "S1".into(),
                }],
                "human",
                "",
            )
            .unwrap_err();
            assert_eq!(err.code, "invalid", "{kind}");
            assert!(!err.message.contains(needle), "{kind}: {}", err.message);
        }
    }

    fn gen_spec(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn gen_op(kind: &str, spec: BTreeMap<String, String>, slot: &str) -> Op {
        Op::Generate {
            kind: kind.into(),
            spec,
            slot: slot.into(),
        }
    }

    #[test]
    fn generate_image_library_hit_writes_generators_yaml() {
        let src = with_test_images(fixture());
        let prop = propose(
            &src,
            vec![gen_op(
                "image",
                gen_spec(&[("subject", "工厂")]),
                "S2.b1.visual[1]",
            )],
            "human",
            "找一张工厂图",
        )
        .unwrap();
        // 只写 generators.yaml；content.yaml 的 {gen: …} 引用暂缓（U4 未解决，
        // 见 apply_generate_library 的注记），旧 shot 不动。
        assert_eq!(prop.files, vec!["generators.yaml".to_string()]);
        assert_eq!(prop.risk, Risk::Medium);
        let gens = prop.gen_estimate.as_ref().expect("应有成本预估")["items"]
            .as_array()
            .expect("新形状应有 items");
        assert_eq!(gens.len(), 1);
        assert_eq!(gens[0]["kind"], "image");
        assert_eq!(gens[0]["status"], "library_hit");
        assert_eq!(gens[0]["cost"]["amount_micro_usd"], 0);
        assert_eq!(gens[0]["cost"]["confidence"], "exact");
        assert!(gens[0]["detail"]
            .as_str()
            .unwrap()
            .contains("命中 img:factory"));
        // 提案里 generators.yaml 的内容：条目 + 占位卡共用同一 gen: id。
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "human").unwrap();
        let text = a.src.get("generators.yaml").unwrap();
        assert!(text.contains("gen:img.S2.1"), "{text}");
        assert!(text.contains("img:factory"), "{text}");
        assert!(text.contains("lib-image"), "{text}");
        assert!(text.contains("generating"), "{text}");
        assert!(!text.contains("没有图片生成管线"), "{text}");
        let phs = placeholders_unresolved(text);
        assert_eq!(phs.len(), 1);
        assert_eq!(phs[0].id, "gen:img.S2.1");
        assert_eq!(phs[0].state, generate::PlaceholderState::Generating);
        assert_eq!(phs[0].package, "lib-image");
        // content.yaml 未动（U4：引用写入暂缓）。
        assert_eq!(a.src.get("content.yaml"), src.get("content.yaml"));
    }

    #[test]
    fn generate_library_miss_is_not_an_error() {
        let src = fixture();
        let prop = propose(
            &src,
            vec![gen_op(
                "video",
                gen_spec(&[("subject", "火星表面行走")]),
                "S2.b2.visual[0]",
            )],
            "human",
            "找一段火星视频",
        )
        .unwrap();
        assert_eq!(prop.files, vec!["generators.yaml".to_string()]);
        let est = prop.gen_estimate.as_ref().expect("应有成本预估");
        let items = est["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "{est}");
        assert_eq!(items[0]["status"], "library_miss");
        let detail = items[0]["detail"].as_str().unwrap();
        assert!(detail.contains("库里没有匹配的视频"), "{detail}");
        assert!(detail.contains("火星表面行走"), "{detail}");
        assert!(detail.contains("已搜 4 条"), "{detail}");
        assert_eq!(items[0]["cost"]["amount_micro_usd"], 0);
        // 未命中另附 reserved 预留预估（Wan 3.0：720p $0.06/秒 × 6 秒 × 2）。
        assert_eq!(items[1]["status"], "reserved");
        assert_eq!(items[1]["cost"]["amount_micro_usd"], 720000);
        assert_eq!(items[1]["cost"]["confidence"], "estimate_only");
        assert_eq!(items[1]["cost"]["executable"], false);
        assert_eq!(est["total_executable_cost"]["amount_micro_usd"], 0);
        assert_eq!(est["total_reserved_estimate"]["amount_micro_usd"], 720000);
        // 占位卡记 library_miss，与正式资产共用同一 gen: id。
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "human").unwrap();
        let text = a.src.get("generators.yaml").unwrap();
        let phs = placeholders_unresolved(text);
        assert_eq!(phs.len(), 1);
        assert_eq!(phs[0].id, "gen:vid.S2.2");
        assert_eq!(phs[0].state, generate::PlaceholderState::LibraryMiss);
        assert!(
            phs[0].reason.contains("库里没有匹配的视频"),
            "{}",
            phs[0].reason
        );
        assert!(!text.contains("没有视频生成管线"), "{text}");
    }

    #[test]
    fn generate_video_unknown_risk_filtered_from_clean_recall() {
        // 修复一的 live 复现用例：夹具无 provenance（risk 缺省 unknown），
        // `clip find "工厂"` 默认返回空，Generate 的 video 路此前却命中 shot:B.2。
        // 修复后 video 路与 find 同一口径：unknown 默认不进干净库召回。
        let src = fixture();
        let prop = propose(
            &src,
            vec![gen_op(
                "video",
                gen_spec(&[("subject", "工厂")]),
                "S2.b2.visual[0]",
            )],
            "human",
            "",
        )
        .unwrap();
        let items = prop.gen_estimate.as_ref().unwrap()["items"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["status"], "library_miss");
        let detail = items[0]["detail"].as_str().unwrap();
        assert!(detail.contains("库里没有匹配的视频"), "{detail}");
        assert!(detail.contains("已搜 4 条"), "{detail}");
    }

    #[test]
    fn generate_video_clean_risk_still_hits() {
        // 对照：同一条镜头给了 clean 档 provenance 后，video 路照常命中。
        let src = with_provenance(fixture(), &[("media/b.mp4", "clean", &[])]);
        let prop = propose(
            &src,
            vec![gen_op(
                "video",
                gen_spec(&[("subject", "工厂")]),
                "S2.b2.visual[0]",
            )],
            "human",
            "",
        )
        .unwrap();
        let items = prop.gen_estimate.as_ref().unwrap()["items"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(items[0]["status"], "library_hit");
        assert!(items[0]["detail"]
            .as_str()
            .unwrap()
            .contains("命中 shot:B.2"));
    }

    #[test]
    fn generate_image_unknown_risk_filtered_from_clean_recall() {
        // U3：两张图都写“工厂”，一张 clean、一张没 provenance 行（= 未知）。
        // 干净召回只应看到 clean 的那张：pick 2 越界（候选只有 1 条）。
        let mut src = with_test_images(fixture());
        src.insert(
            "media/images.yaml",
            "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    authorized: true\n  \"img:factory_old\":\n    src: media/unknown/factory_old.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    authorized: true\n".to_string(),
        );
        let prop = propose(
            &src,
            vec![gen_op(
                "image",
                gen_spec(&[("subject", "工厂")]),
                "S2.b1.visual[1]",
            )],
            "human",
            "",
        )
        .unwrap();
        let items = prop.gen_estimate.as_ref().unwrap()["items"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(items[0]["status"], "library_hit");
        assert!(items[0]["detail"]
            .as_str()
            .unwrap()
            .contains("命中 img:factory"));
        let err = propose(
            &src,
            vec![gen_op(
                "image",
                gen_spec(&[("subject", "工厂"), ("pick", "2")]),
                "S2.b1.visual[1]",
            )],
            "human",
            "",
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid");
        assert!(err.message.contains("候选只有 1 条"), "{}", err.message);
    }

    #[test]
    fn generate_image_no_images_yaml_is_miss_not_error() {
        // 旧工程没有 media/images.yaml：图片查找是 miss（已搜 0 条），
        // 不是错误；load 不报错（文件可选）。
        let src = fixture();
        let prop = propose(
            &src,
            vec![gen_op(
                "image",
                gen_spec(&[("subject", "工厂")]),
                "S2.b1.visual[1]",
            )],
            "human",
            "",
        )
        .unwrap();
        let items = prop.gen_estimate.as_ref().unwrap()["items"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["status"], "library_miss");
        let detail = items[0]["detail"].as_str().unwrap();
        assert!(detail.contains("库里没有匹配的图片"), "{detail}");
        assert!(detail.contains("已搜 0 条"), "{detail}");
        // 未命中附 FLUX 预留预估：1K $0.009 × 3 张。
        assert_eq!(items[1]["status"], "reserved");
        assert_eq!(items[1]["cost"]["amount_micro_usd"], 27000);
    }

    #[test]
    fn generate_music_hit_and_duration_filter() {
        // M1 无 provenance 时 risk 缺省 unknown、默认不进干净库召回（D32/D55）；
        // 本单测要验时长边界，给 M1 补 clean 档（内存内，不动 golden 夹具）。
        let src = with_provenance(fixture(), &[("media/m1.wav", "clean", &[])]);
        // M1：120 BPM、16 小节，约 32 秒；duration 30-120 命中，60-120 未命中。
        let hit = propose(
            &src,
            vec![gen_op(
                "music",
                gen_spec(&[("mood", "轻快"), ("duration", "30-120")]),
                "S2",
            )],
            "human",
            "",
        )
        .unwrap();
        let items = hit.gen_estimate.as_ref().unwrap()["items"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["status"], "library_hit");
        assert!(items[0]["detail"].as_str().unwrap().contains("命中 M1"));
        assert_eq!(items[0]["cost"]["amount_micro_usd"], 0);
        let miss = propose(
            &src,
            vec![gen_op(
                "music",
                gen_spec(&[("mood", "轻快"), ("duration", "60-120")]),
                "S2",
            )],
            "human",
            "",
        )
        .unwrap();
        let items = miss.gen_estimate.as_ref().unwrap()["items"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(items[0]["status"], "library_miss");
        assert!(items[0]["detail"]
            .as_str()
            .unwrap()
            .contains("库里没有匹配的配乐"));
        // music 未命中附 Lyria 预留预估：正式价 $0.08/首。
        assert_eq!(items[1]["status"], "reserved");
        assert_eq!(items[1]["cost"]["amount_micro_usd"], 80000);
        assert_eq!(
            miss.gen_estimate.as_ref().unwrap()["total_reserved_estimate"]["amount_micro_usd"],
            80000
        );
        // 用画面描述找音乐：拒绝并提示改写查询。
        let bad = propose(
            &src,
            vec![gen_op(
                "music",
                gen_spec(&[("subject", "废弃的工厂")]),
                "S2",
            )],
            "human",
            "",
        )
        .unwrap_err();
        assert_eq!(bad.code, "invalid");
        assert!(
            bad.message.contains("不能用画面描述找配乐"),
            "{}",
            bad.message
        );
        assert!(bad.fix.as_deref().unwrap_or("").contains("改写成情绪"));
        // mood/style 都没写：同样 invalid。
        let none = propose(
            &src,
            vec![gen_op("music", gen_spec(&[("duration", "30-120")]), "S2")],
            "human",
            "",
        )
        .unwrap_err();
        assert_eq!(none.code, "invalid");
    }

    #[test]
    fn generate_music_unknown_risk_filtered_from_clean_recall() {
        // 配乐版同款口径（D55/D32）：夹具 M1 无 provenance（risk 缺省 unknown），
        // Generate 的 music 路默认不进干净库召回；与 video 路的修复同一天落地。
        let src = fixture();
        let prop = propose(
            &src,
            vec![gen_op(
                "music",
                gen_spec(&[("mood", "轻快"), ("duration", "30-120")]),
                "S2",
            )],
            "human",
            "",
        )
        .unwrap();
        let items = prop.gen_estimate.as_ref().unwrap()["items"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["status"], "library_miss");
        assert!(items[0]["detail"]
            .as_str()
            .unwrap()
            .contains("库里没有匹配的配乐"));
        assert_eq!(items[1]["status"], "reserved");
    }

    #[test]
    fn lookup_music_filters_bpm_duration_risk_tags() {
        // 平移自已删的 clip 侧 music_select.rs 同名单测（D55 唯一实现归
        // core-collab 的 `lookup_music`，覆盖不得丢）。
        // M1 120BPM/60 秒/clean/[calm, piano]；M2 90BPM/约 58.7 秒/clean/[calm]；
        // M3 120BPM/20 秒/clean/[calm, piano]；M4 120BPM/60 秒/attribution/
        // [calm, piano]；M5 120BPM/60 秒/risk 行写 unknown/[calm, piano]；
        // M6 120BPM/60 秒/无 provenance 行（缺省 unknown、tags 为空，D46）。
        let p = load(&music_lookup_src(
            "  M1: {src: media/m1.mp3, bpm: 120, meter: 4, first_bar: 0s, bars: 30}\n  M2: {src: media/m2.mp3, bpm: 90, meter: 4, first_bar: 0s, bars: 22}\n  M3: {src: media/m3.mp3, bpm: 120, meter: 4, first_bar: 0s, bars: 10}\n  M4: {src: media/m4.mp3, bpm: 120, meter: 4, first_bar: 0s, bars: 30}\n  M5: {src: media/m5.mp3, bpm: 120, meter: 4, first_bar: 0s, bars: 30}\n  M6: {src: media/m6.mp3, bpm: 120, meter: 4, first_bar: 0s, bars: 30}",
            "  media/m1.mp3: {source_platform: pixabay, license: pixabay, risk: clean, tags: [calm, piano]}\n  media/m2.mp3: {source_platform: pixabay, license: pixabay, risk: clean, tags: [calm]}\n  media/m3.mp3: {source_platform: pixabay, license: pixabay, risk: clean, tags: [calm, piano]}\n  media/m4.mp3: {source_platform: incompetech, license: cc-by, attribution: Kevin MacLeod, risk: attribution, tags: [calm, piano]}\n  media/m5.mp3: {source_platform: pixabay, license: unknown, risk: unknown, tags: [calm, piano]}\n",
        ))
        .unwrap();
        let need = MusicNeed {
            bpm_min: Some(100),
            bpm_max: Some(140),
            min_duration_s: Some(30.0),
            min_bars: 0,
            tags: vec!["calm".to_string(), "piano".to_string()],
            include_unknown: false,
        };
        let found = lookup_music(&p, &need);
        let ids: Vec<&str> = found.candidates.iter().map(|id| id.as_str()).collect();
        // M2 BPM 出区间、M3 时长不够、M5/M6 unknown 默认排除；M4 attribution 可用。
        assert_eq!(ids, vec!["M1", "M4"]);
        assert_eq!(found.searched, 6);
        assert_eq!(found.filtered, 4);
        let need = MusicNeed {
            include_unknown: true,
            ..need
        };
        let found = lookup_music(&p, &need);
        let ids: Vec<&str> = found.candidates.iter().map(|id| id.as_str()).collect();
        // M5 显式包含后回来；M6 缺行导致 tags 为空，tags 关过不了。
        assert_eq!(ids, vec!["M1", "M4", "M5"]);
        // min_bars 边界：M2（22 小节）与 M3（10 小节）不够 25 小节。
        let need = MusicNeed {
            min_bars: 25,
            ..Default::default()
        };
        let found = lookup_music(&p, &need);
        let ids: Vec<&str> = found.candidates.iter().map(|id| id.as_str()).collect();
        assert_eq!(ids, vec!["M1", "M4"]);
        // 全放行：缺行的 M6 也回来（缺行 = unknown，不是丢弃，D46）。
        // 无 BPM 区间时保持 ID 升序，不编中点。
        let need = MusicNeed {
            include_unknown: true,
            ..Default::default()
        };
        let found = lookup_music(&p, &need);
        let ids: Vec<&str> = found.candidates.iter().map(|id| id.as_str()).collect();
        assert_eq!(ids, vec!["M1", "M2", "M3", "M4", "M5", "M6"]);
    }

    #[test]
    fn lookup_music_sorts_by_bpm_closeness_to_midpoint_then_id() {
        // 平移自已删的 clip 侧 music_select.rs 同名单测；BPM 取值按本仓口径
        // 调过（110 不整除拍长、load 会拒，改用 112；中点仍是 120）。
        let p = load(&music_lookup_src(
            "  M1: {src: media/m1.mp3, bpm: 112, meter: 4, first_bar: 0s, bars: 30}\n  M2: {src: media/m2.mp3, bpm: 140, meter: 4, first_bar: 0s, bars: 30}\n  M3: {src: media/m3.mp3, bpm: 120, meter: 4, first_bar: 0s, bars: 30}",
            "  media/m1.mp3: {source_platform: pixabay, license: pixabay, risk: clean, tags: []}\n  media/m2.mp3: {source_platform: pixabay, license: pixabay, risk: clean, tags: []}\n  media/m3.mp3: {source_platform: pixabay, license: pixabay, risk: clean, tags: []}\n",
        ))
        .unwrap();
        let need = MusicNeed {
            bpm_min: Some(100),
            bpm_max: Some(140),
            ..Default::default()
        };
        let found = lookup_music(&p, &need);
        let ids: Vec<&str> = found.candidates.iter().map(|id| id.as_str()).collect();
        // 中点 120：M3（0）< M1（8）< M2（20）。
        assert_eq!(ids, vec!["M3", "M1", "M2"]);
    }

    #[test]
    fn music_need_never_passes_tags() {
        // D110：Generate 侧 mood/style 是自由文本，不接线到 provenance tags；
        // music_need 的 tags 恒为空（tags 筛选只供直接调 lookup_music 的调用方）。
        let need = music_need(Some(30.0));
        assert!(need.tags.is_empty());
        assert_eq!(need.min_duration_s, Some(30.0));
        assert!(!need.include_unknown);
    }

    #[test]
    fn music_duration_secs_derives_from_bars_and_bpm() {
        // 平移自已删的 clip 侧 music_select.rs 同名单测（bpm==0 返 0.0 的口径一并平移）。
        let m = Music {
            src: "media/a.mp3".to_string(),
            bpm: 120,
            meter: 4,
            first_bar: Tick::ZERO,
            bars: 4,
            beat: Tick::ZERO,
            loudness_lufs: None,
            true_peak_db: None,
        };
        // 120 BPM、4 小节、first_bar 0 → 8 秒。
        assert!((music_duration_secs(&m) - 8.0).abs() < 1e-9);
        let m0 = Music { bpm: 0, ..m };
        assert!(music_duration_secs(&m0).abs() < 1e-9);
    }

    #[test]
    fn generate_pick_out_of_range_is_invalid() {
        let src = with_test_images(fixture());
        // subject “工厂”只有 img:factory 一个候选，pick 2 越界。
        let err = propose(
            &src,
            vec![gen_op(
                "image",
                gen_spec(&[("subject", "工厂"), ("pick", "2")]),
                "S2.b1.visual[1]",
            )],
            "human",
            "",
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid");
        assert!(err.message.contains("pick 2 越界"), "{}", err.message);
        // pick 0 同样 invalid（1-based）。
        let err = propose(
            &src,
            vec![gen_op(
                "image",
                gen_spec(&[("subject", "工厂"), ("pick", "0")]),
                "S2.b1.visual[1]",
            )],
            "human",
            "",
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid");
    }

    #[test]
    fn generate_style_ignored_for_library_lookup() {
        let src = fixture();
        let prop = propose(
            &src,
            vec![gen_op(
                "image",
                gen_spec(&[("subject", "工厂"), ("style", "@theme")]),
                "S2.b1.visual[1]",
            )],
            "human",
            "",
        )
        .unwrap();
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "human").unwrap();
        let text = a.src.get("generators.yaml").unwrap();
        // 库查找不应用风格包（D20），结果里注明，不报错、不静默假装应用。
        assert!(text.contains("库查找不应用风格包"), "{text}");
        assert!(text.contains("@theme"), "{text}");
    }

    #[test]
    fn gen_estimate_none_without_generate() {
        let src = fixture();
        let prop = propose(&src, vec![set("S2.b2.pause", "0.8s")], "human", "").unwrap();
        assert!(prop.gen_estimate.is_none());
    }

    #[test]
    fn gen_estimate_mixed_kinds_nests_tts_unchanged() {
        let src = with_test_images(with_narrator_b(fixture()));
        let prop = propose(
            &src,
            vec![
                gen_tts("S1", "narrator_b"),
                gen_op("image", gen_spec(&[("subject", "工厂")]), "S2.b1.visual[1]"),
            ],
            "human",
            "",
        )
        .unwrap();
        let est = prop.gen_estimate.as_ref().expect("应有成本预估");
        let items = est["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        // tts 项是旧形状原样嵌进 items（price: null 口径保留）。
        assert_eq!(items[0]["kind"], "tts");
        assert_eq!(items[0]["slots"], json!(["S1"]));
        assert_eq!(items[0]["total_words"], 11);
        assert!(items[0]["price"].is_null(), "{}", items[0]);
        assert_eq!(items[1]["kind"], "image");
        assert_eq!(items[1]["status"], "library_hit");
        // TTS 单价未知，未计入可执行总价（附注，不编数字）。
        assert_eq!(
            est["total_executable_cost"]["note"],
            "TTS 单价未知，未计入总价"
        );
        assert_eq!(est["total_reserved_estimate"]["amount_micro_usd"], 0);
    }

    #[test]
    fn locked_asset_survives_provider_change() {
        let src = with_test_images(fixture());
        let p = load(&src).unwrap();
        let first = propose(
            &src,
            vec![gen_op(
                "image",
                gen_spec(&[("subject", "工厂")]),
                "S2.b1.visual[1]",
            )],
            "human",
            "",
        )
        .unwrap();
        let a1 = apply_ops(&p, &src, &first.ops, "human").unwrap();
        let gens_before = a1.src.get("generators.yaml").unwrap().to_string();
        let lock_before = a1.src.get("locks/tts.lock.json").unwrap().to_string();
        // 换服务商配置：加一个声音包、改 narrator 的预设音色（provider 名不在指纹里，
        // D23：换服务商本身不是重新生成的触发条件）。
        let mut src2 = a1.src.clone();
        src2.insert(
            "voices.yaml",
            "narrator: {provider: mimo, voice: 青柠, rate: 1.0}\nnarrator_b: {provider: mimo, voice: 苏打, rate: 1.0}\nnarrator_c: {provider: mimo, voice: 茉莉, rate: 1.0}\n"
                .to_string(),
        );
        let p2 = load(&src2).unwrap();
        let second = propose(
            &src2,
            vec![gen_op(
                "video",
                gen_spec(&[("subject", "报表")]),
                "S2.b2.visual[0]",
            )],
            "human",
            "",
        )
        .unwrap();
        let a2 = apply_ops(&p2, &src2, &second.ops, "human").unwrap();
        let gens_after = a2.src.get("generators.yaml").unwrap();
        // 已锁定的第一条目逐字节不变（换服务商只影响新槽位，D23）；
        // TTS 锁文件同样逐字节不变。
        let v_before: serde_yaml_ng::Value = serde_yaml_ng::from_str(&gens_before).unwrap();
        let v_after: serde_yaml_ng::Value = serde_yaml_ng::from_str(gens_after).unwrap();
        assert_eq!(v_after["generators"][0], v_before["generators"][0]);
        assert_eq!(v_after["generators"].as_sequence().unwrap().len(), 2);
        assert_eq!(a2.src.get("locks/tts.lock.json").unwrap(), &lock_before);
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
    fn resynth_is_an_effect_op() {
        let src = fixture();
        let one = propose(
            &src,
            vec![Op::Resynth {
                target: Some("n:S2.2".into()),
            }],
            "ai",
            "",
        )
        .unwrap();
        assert!(one.files.is_empty(), "重合成不改源文件");
        assert_eq!(
            one.risk,
            Risk::Low,
            "按句数定风险由 CLI 层做；核心只给基础风险"
        );
        let bad = propose(
            &src,
            vec![Op::Resynth {
                target: Some("n:S9.9".into()),
            }],
            "ai",
            "",
        );
        assert_eq!(bad.unwrap_err().code, "invalid");
        let mixed = propose(
            &src,
            vec![Op::Resynth { target: None }, set("S2.b2.pause", "0.8s")],
            "ai",
            "",
        );
        assert!(mixed.unwrap_err().message.contains("单独一个变更集"));
        let p = load(&src).unwrap();
        let t = touched(
            &p,
            &[Op::Resynth {
                target: Some("n:S2.2".into()),
            }],
        )
        .unwrap();
        assert_eq!(t.iter().map(|x| x.to_string()).collect::<Vec<_>>(), ["S2"]);
        assert!(touched(&p, &[Op::Resynth { target: None }]).is_none());
        assert_eq!(
            crate::parse_line("resynth n:S2.2").unwrap(),
            Op::Resynth {
                target: Some("n:S2.2".into())
            }
        );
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
        assert_eq!(
            t(vec![Op::Brief {
                target: "S2.b2".into(),
                brief: brief_map(),
            }]),
            Some(vec!["S2".to_string()])
        );
        assert_eq!(
            t(vec![Op::Generate {
                kind: "tts".into(),
                spec: [("voice".to_string(), "narrator_b".to_string())]
                    .into_iter()
                    .collect(),
                slot: "n:S1.1".into(),
            }]),
            Some(vec!["S1".to_string()])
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

    fn add_section(id: &str, role: &str, after: Option<&str>) -> Op {
        Op::AddSection {
            id: id.into(),
            role: role.into(),
            after: after.map(str::to_string),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_beat(
        id: &str,
        section: &str,
        after: Option<&str>,
        narration: Option<&str>,
        shot: Option<&str>,
        role: Option<&str>,
        fit: Option<&str>,
        len: Option<&str>,
        pause_after: Option<&str>,
        pause_flex: Option<&str>,
    ) -> Op {
        Op::AddBeat {
            id: id.into(),
            section: section.into(),
            after: after.map(str::to_string),
            narration: narration.map(str::to_string),
            shot: shot.map(str::to_string),
            role: role.map(str::to_string),
            fit: fit.map(str::to_string),
            len: len.map(str::to_string),
            pause_after: pause_after.map(str::to_string),
            pause_flex: pause_flex.map(str::to_string),
        }
    }

    #[test]
    fn add_section_appends_and_inserts() {
        // 缺省追加到末尾；after 显式给就插在其后（原则 7：位置规则写死）。
        let src = fixture();
        let prop = propose(&src, vec![add_section("S9", "visual", None)], "ai", "").unwrap();
        assert_eq!(prop.risk, Risk::Medium);
        assert_eq!(prop.files, vec!["structure.yaml".to_string()]);
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "ai").unwrap();
        let text = a.src.get("structure.yaml").unwrap();
        assert!(text.contains("sequence: [S1, S2, S9]"), "{text}");
        assert!(
            text.contains("S9:\n    role: visual\n    beats: []"),
            "{text}"
        );

        let prop = propose(
            &src,
            vec![add_section("S0", "opening", Some("S1"))],
            "ai",
            "",
        )
        .unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "ai").unwrap();
        let text = a.src.get("structure.yaml").unwrap();
        assert!(text.contains("sequence: [S1, S0, S2]"), "{text}");

        // 已存在 / role 为空 / after 不存在，都拒绝
        assert!(propose(&src, vec![add_section("S1", "visual", None)], "ai", "").is_err());
        assert!(propose(&src, vec![add_section("S9", "  ", None)], "ai", "").is_err());
        assert!(propose(
            &src,
            vec![add_section("S9", "visual", Some("S8"))],
            "ai",
            ""
        )
        .is_err());
    }

    #[test]
    fn add_beat_creates_voice_beat_with_defaults() {
        // 只给旁白和镜头：voice rigid、visual 默认 a-roll、fit 不写（加载器默认 fill）、
        // 停顿默认 after 0.4s / flex 0.2s..0.8s；节拍挂进段落 beats 末尾。
        let src = fixture();
        let op = Op::AddBeat {
            id: "S2.b9".into(),
            section: "S2".into(),
            after: None,
            narration: Some("n:S2.2".into()),
            shot: Some("shot:B.3".into()),
            role: None,
            fit: None,
            len: None,
            pause_after: None,
            pause_flex: None,
        };
        let prop = propose(&src, vec![op], "ai", "").unwrap();
        assert_eq!(prop.risk, Risk::Medium);
        assert_eq!(
            prop.files,
            vec!["content.yaml".to_string(), "structure.yaml".to_string()]
        );
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "ai").unwrap();
        let after = load(&a.src).unwrap();
        let bid = BeatId::parse("S2.b9").unwrap();
        let beat = &after.beats[&bid];
        assert_eq!(beat.voice.as_ref().unwrap().narration.as_str(), "n:S2.2");
        assert_eq!(beat.visual.len(), 1);
        assert_eq!(beat.visual[0].shot.as_ref().unwrap().as_str(), "shot:B.3");
        assert_eq!(beat.visual[0].role, Role::ARoll);
        assert_eq!(beat.visual[0].fit, Fit::Fill);
        assert_eq!(beat.pause.after, parse_duration("0.4s", None).unwrap());
        assert_eq!(
            after.sections[&SectionId::parse("S2").unwrap()].beats[2],
            bid
        );
        let text = a.src.get("content.yaml").unwrap();
        assert!(text.contains("S2.b9: {"), "新节拍应写成行内式：{text}");
    }

    #[test]
    fn add_beat_fixed_visual_and_empty_beat() {
        // 纯画面节拍：fit fixed 必须写 len；无旁白无画面时只有停顿，也合法。
        let src = fixture();
        let op = Op::AddBeat {
            id: "S2.b9".into(),
            section: "S2".into(),
            after: None,
            narration: None,
            shot: Some("shot:B.3".into()),
            role: Some("b-roll".into()),
            fit: Some("fixed".into()),
            len: Some("6s".into()),
            pause_after: Some("0.3s".into()),
            pause_flex: Some("0.2s..0.6s".into()),
        };
        let prop = propose(&src, vec![op], "ai", "").unwrap();
        let p = load(&src).unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "ai").unwrap();
        let after = load(&a.src).unwrap();
        let beat = &after.beats[&BeatId::parse("S2.b9").unwrap()];
        assert!(beat.voice.is_none());
        assert_eq!(beat.visual[0].fit, Fit::Fixed);
        assert_eq!(
            beat.visual[0].len,
            Some(parse_duration("6s", None).unwrap())
        );

        let prop = propose(
            &src,
            vec![add_beat(
                "S2.b8", "S2", None, None, None, None, None, None, None, None,
            )],
            "ai",
            "",
        )
        .unwrap();
        let a = apply_ops(&p, &src, &prop.ops, "ai").unwrap();
        let after = load(&a.src).unwrap();
        let beat = &after.beats[&BeatId::parse("S2.b8").unwrap()];
        assert!(beat.voice.is_none() && beat.visual.is_empty());
    }

    #[test]
    fn add_beat_rejects_bad_inputs() {
        let src = fixture();
        // 已存在
        assert!(propose(
            &src,
            vec![add_beat(
                "S2.b1", "S2", None, None, None, None, None, None, None, None
            )],
            "ai",
            ""
        )
        .is_err());
        // 节拍 ID 不以段落 ID 开头
        assert!(propose(
            &src,
            vec![add_beat(
                "S3.b1", "S2", None, None, None, None, None, None, None, None
            )],
            "ai",
            ""
        )
        .is_err());
        // 段落不存在
        assert!(propose(
            &src,
            vec![add_beat(
                "S9.b1", "S9", None, None, None, None, None, None, None, None
            )],
            "ai",
            ""
        )
        .is_err());
        // 旁白不存在
        let op = add_beat(
            "S2.b9",
            "S2",
            None,
            Some("n:S9.9"),
            None,
            None,
            None,
            None,
            None,
            None,
        );
        assert!(propose(&src, vec![op], "ai", "").is_err());
        // 镜头不在索引中
        let op = add_beat(
            "S2.b9",
            "S2",
            None,
            None,
            Some("shot:Z.9"),
            None,
            None,
            None,
            None,
            None,
        );
        assert!(propose(&src, vec![op], "ai", "").is_err());
        // fit 固定却没 len；给了 len 却不是 fixed
        let op = add_beat(
            "S2.b9",
            "S2",
            None,
            None,
            Some("shot:B.3"),
            None,
            Some("fixed"),
            None,
            None,
            None,
        );
        assert!(propose(&src, vec![op], "ai", "").is_err());
        let op = add_beat(
            "S2.b9",
            "S2",
            None,
            None,
            Some("shot:B.3"),
            None,
            None,
            Some("6s"),
            None,
            None,
        );
        assert!(propose(&src, vec![op], "ai", "").is_err());
        // 停顿 after 超出 flex 区间
        let op = add_beat(
            "S2.b9",
            "S2",
            None,
            None,
            None,
            None,
            None,
            None,
            Some("1.5s"),
            None,
        );
        assert!(propose(&src, vec![op], "ai", "").is_err());
        // after 指向别的段落的节拍
        let op = add_beat(
            "S2.b9",
            "S2",
            Some("S1.b1"),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        assert!(propose(&src, vec![op], "ai", "").is_err());
    }

    #[test]
    fn add_beat_into_frozen_section_is_rejected() {
        let mut src = fixture();
        src.insert(
            "frozen/S2.json",
            r#"{"format": 1, "section": "S2", "solver": "test", "dur": 1000000, "clips": []}"#
                .to_string(),
        );
        let err = propose(
            &src,
            vec![add_beat(
                "S2.b9", "S2", None, None, None, None, None, None, None, None,
            )],
            "ai",
            "",
        )
        .unwrap_err();
        assert_eq!(err.code, "forbidden");
    }
}

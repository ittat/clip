//! 待决队列：从求解报告的冲突生成，写进 `queue.yaml`。
//!
//! - 每个冲突是一项，ID 由冲突类型和对象决定（`q:intent_over`、`q:anchor_diverged:ov2`），
//!   重新编译后不变
//! - 系统给每个选项算好具体操作，并试改一次：能不能做、风险多大、能不能消除这个冲突。
//!   回答（`answer`）就是选一个选项，展开成这些操作，再走正常的 propose / commit
//! - `decidable`：只剩一个选项没被规则禁止时是 `rule`（答案由规则决定），否则是 `judgment`
//!   （要人判断）。编译器已经给出的判断原样保留

use std::collections::BTreeMap;

use core_model::*;
use core_store::{load, SourceSet};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::{propose, rej, report_of, secs, Op, Reject};

fn role_text(r: Role) -> &'static str {
    match r {
        Role::ARoll => "a-roll",
        Role::BRoll => "b-roll",
    }
}

pub const QUEUE: &str = "queue.yaml";

/// 1 毫秒的 flicks 数：放宽时长时向上取整到毫秒，写进 YAML 才好读
const MS: i64 = 705_600;

/// 冲突里表示“对象”的字段，按顺序取第一个
const SUBJECT_KEYS: &[&str] = &["override", "beat", "section", "clip", "rule", "music"];

/// 冲突列表 → 待决项 ID（与冲突一一对应）。
pub fn item_ids(conflicts: &[Value]) -> Vec<String> {
    let mut seen: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    conflicts
        .iter()
        .map(|c| {
            let code = c["code"].as_str().unwrap_or("unknown");
            let subject = SUBJECT_KEYS.iter().find_map(|k| c[*k].as_str());
            let base = match subject {
                Some(s) => format!("q:{code}:{s}"),
                None => format!("q:{code}"),
            };
            let n = seen.entry(base.clone()).or_insert(0);
            *n += 1;
            if *n == 1 {
                base
            } else {
                format!("{base}#{n}")
            }
        })
        .collect()
}

fn ceil_ms(a: i64) -> i64 {
    if a <= 0 {
        return 0;
    }
    let q = a / MS;
    let q = if a % MS == 0 { q } else { q + 1 };
    q * MS
}

fn summary(o: &Value) -> String {
    let amount = o["amount"].as_i64().map(secs).unwrap_or_default();
    let target = o["target"].as_str().unwrap_or("?");
    match o["op"].as_str().unwrap_or("") {
        "relax" => format!("放宽 L4 时长（差 {amount}）"),
        "remove" => format!("删掉 {target}（省 {amount}）"),
        "unlock" => format!("解除 {target} 的人工固定长度（省 {amount}）"),
        "add" => format!("补充内容约 {amount}"),
        "swap" => format!("把 {target} 换成 {}", o["shot"].as_str().unwrap_or("?")),
        "add_rule" => {
            let scope = o["scope"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("?")))
                        .collect::<Vec<_>>()
                        .join("、")
                })
                .unwrap_or_default();
            let action = o["do"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| format!("{k}: {}", v.as_str().unwrap_or("?")))
                        .collect::<Vec<_>>()
                        .join("、")
                })
                .unwrap_or_default();
            if scope.is_empty() {
                format!("提一条规则：{action}")
            } else {
                format!("提一条规则（{scope}）：{action}")
            }
        }
        "follow" => format!("按 {} 走", o["anchor"].as_str().unwrap_or("?")),
        other => other.to_string(),
    }
}

/// 选项 → 具体操作。`Err` 是“要人手动处理”的原因。
fn option_ops(p: &Project, c: &Value, pos: usize, opt: &Value) -> Result<Vec<Op>, String> {
    let op = opt["op"].as_str().unwrap_or("");
    let target = opt["target"].as_str().unwrap_or("");
    let amount = opt["amount"].as_i64().unwrap_or(0);
    match op {
        "relax" if target == "intent.duration" => {
            let t = p.intent.target;
            let new = if c["code"] == "intent_under" {
                // 下限 = 目标 × (1 − 容差)：目标要多降 amount / (1 − 容差)
                let r = p.intent.tol;
                let den = i128::from(r.den) - i128::from(r.num);
                if den <= 0 {
                    return Err("容差不小于 100%，没法按比例放宽".to_string());
                }
                let x = i128::from(amount) * i128::from(r.den);
                let need = x / den + i128::from(x % den != 0);
                let need = i64::try_from(need).map_err(|_| "数值溢出".to_string())?;
                t - Tick(ceil_ms(need))
            } else {
                // 上限 = 目标 × (1 + 容差)：目标加 amount 一定够
                t + Tick(ceil_ms(amount))
            };
            if new <= Tick::ZERO {
                return Err("放宽后目标时长不为正，请人手动调整".to_string());
            }
            Ok(vec![Op::Set {
                target: "intent.duration".to_string(),
                value: Some(format_duration(new)),
            }])
        }
        "remove" if !target.is_empty() => Ok(vec![Op::Remove {
            target: target.to_string(),
        }]),
        "swap" if !target.is_empty() => {
            let shot = opt["shot"].as_str().ok_or("换镜头选项里没有 shot")?;
            Ok(vec![Op::Swap {
                target: target.to_string(),
                shot: shot.to_string(),
            }])
        }
        "add_rule" => {
            let rid = opt["rule_id"].as_str().ok_or("规则建议里没有 rule_id")?;
            let scope = opt["scope"]
                .as_object()
                .ok_or("规则建议里没有 scope")?
                .iter()
                .map(|(k, v)| {
                    v.as_str()
                        .map(|s| (k.clone(), s.to_string()))
                        .ok_or("规则 scope 的值必须是字符串")
                })
                .collect::<Result<BTreeMap<String, String>, _>>()?;
            let action = opt["do"]
                .as_object()
                .ok_or("规则建议里没有 do")?
                .iter()
                .map(|(k, v)| {
                    v.as_str()
                        .map(|s| (k.clone(), s.to_string()))
                        .ok_or("规则 do 的值必须是字符串")
                })
                .collect::<Result<BTreeMap<String, String>, _>>()?;
            let examples: Vec<String> = opt["examples"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            Ok(vec![Op::AddRule {
                id: rid.to_string(),
                scope,
                action,
                examples,
            }])
        }
        "follow" => {
            let ov = c["override"].as_str().ok_or("冲突里没有补丁 ID")?;
            let oid = OverrideId::parse(ov).map_err(|e| e.to_string())?;
            let model = p
                .overrides
                .get(&oid)
                .ok_or_else(|| format!("补丁 {ov} 不存在"))?;
            let at = opt["anchor"].as_str().ok_or("选项里没有锚点")?;
            // 选项 A 是主锚点，B、C… 依次对应 alt[0]、alt[1]…
            // 失锚候选（unanchored）没有 alt：选项自带 offset 就用它，否则沿用补丁的。
            let offset = if let Some(o) = opt["offset"].as_str() {
                Some(o.to_string())
            } else if pos == 0 {
                (model.anchor.offset != Tick::ZERO).then(|| format_duration(model.anchor.offset))
            } else {
                let off = Tick(c["alt"][pos - 1]["offset"].as_i64().unwrap_or(0));
                (off != Tick::ZERO).then(|| format_duration(off))
            };
            Ok(vec![Op::Anchor {
                target: ov.to_string(),
                at: at.to_string(),
                offset,
            }])
        }
        "unlock" => Err(format!(
            "解除 {target} 的人工固定长度：请人在 content.yaml 里改 fit"
        )),
        "add" => Err("要补充内容（写新旁白或加镜头），这一轮还要人手动处理".to_string()),
        _ => Err(format!("`{op}` 选项要人手动处理")),
    }
}

/// 一个选项：算出操作，用 AI 的身份试改一次。
fn evaluate(src: &SourceSet, p: &Project, c: &Value, pos: usize, opt: &Value) -> Value {
    let mut o = json!({
        "id": opt["id"],
        "op": opt["op"],
        "target": opt["target"],
        "summary": summary(opt),
    });
    for key in [
        "term",
        "protected_role",
        "amount",
        "anchor",
        "shot",
        "rule_id",
        "scope",
        "do",
        "examples",
    ] {
        if !opt[key].is_null() {
            o[key] = opt[key].clone();
        }
    }
    match option_ops(p, c, pos, opt) {
        Err(why) => {
            o["status"] = json!("manual");
            o["why"] = json!(why);
        }
        Ok(ops) => {
            o["ops"] = serde_json::to_value(&ops).unwrap_or(Value::Null);
            match propose(src, ops, "ai", "") {
                Ok(prop) => {
                    let resolves = prop.impact["conflicts_removed"]
                        .as_array()
                        .is_some_and(|a| a.contains(&c["code"]));
                    o["status"] = json!("ok");
                    o["risk"] = json!(prop.risk);
                    o["resolves"] = json!(resolves);
                    o["delta"] = prop.impact["delta"].clone();
                    o["adds"] = prop.impact["conflicts_added"].clone();
                }
                Err(r) => {
                    o["status"] = json!(r.code);
                    o["why"] = json!(r.message);
                }
            }
        }
    }
    o
}

/// 代价项的严重程度（设计文档代价顺序：hard > human_lock > intent > meaning）。越小越便宜
fn term_rank(t: &str) -> Option<u8> {
    match t {
        "meaning" => Some(1),
        "intent" => Some(2),
        "human_lock" => Some(3),
        _ => None,
    }
}

fn term_text(t: &str) -> &'static str {
    match t {
        "meaning" => "改内容（第 4 项）",
        "intent" => "改意图（第 3 项）",
        "human_lock" => "动人的锁定（第 2 项）",
        _ => "其他",
    }
}

/// 按代价顺序能不能选出唯一的答案：只看能做、能消除冲突、不新增冲突的选项；
/// 受保护的段落（开场、结尾）排在最后。最便宜的只有一个时返回（选项, 理由）。
fn cheapest(options: &[Value]) -> Option<(String, String)> {
    let mut cands: Vec<((bool, u8), &Value)> = options
        .iter()
        .filter(|o| {
            o["status"] == "ok"
                && o["resolves"] == true
                && o["adds"].as_array().is_none_or(Vec::is_empty)
        })
        .filter_map(|o| {
            let rank = term_rank(o["term"].as_str()?)?;
            Some(((!o["protected_role"].is_null(), rank), o))
        })
        .collect();
    if cands.len() < 2 {
        return None;
    }
    cands.sort_by_key(|(k, _)| *k);
    if cands[0].0 == cands[1].0 {
        return None;
    }
    let best = cands[0].1;
    let id = best["id"].as_str()?.to_string();
    let others: Vec<String> = cands[1..]
        .iter()
        .map(|(_, o)| {
            let mut s = format!(
                "{} {}",
                o["id"].as_str().unwrap_or("?"),
                term_text(o["term"].as_str().unwrap_or(""))
            );
            if let Some(r) = o["protected_role"].as_str() {
                s.push_str(&format!("且动受保护的 {r}"));
            }
            s
        })
        .collect();
    let why = format!(
        "按代价顺序：{id} 只{}，比 {} 便宜",
        term_text(best["term"].as_str().unwrap_or("")),
        others.join("、")
    );
    Some((id, why))
}

fn hint(c: &Value) -> Option<String> {
    match c["code"].as_str()? {
        "solver_changed" => {
            Some("确认求解器升级带来的变化后，运行 clip lock accept <工程>".to_string())
        }
        "unanchored" => Some(format!(
            "用 anchor 给补丁 {} 换一个找得到的锚点，或请人删掉这个补丁",
            c["override"].as_str().unwrap_or("?")
        )),
        _ => None,
    }
}

/// 从当前工程算出待决队列（按冲突在报告里的顺序）。
pub fn build(src: &SourceSet) -> Result<Vec<(String, Value)>, Reject> {
    let p = load(src).map_err(|e| {
        Reject::global(
            "invalid",
            format!("工程本身无效：{e}"),
            Some("先运行 clip validate"),
        )
    })?;
    let r = report_of(src)?;
    let conflicts: Vec<Value> = r["conflicts"].as_array().cloned().unwrap_or_default();
    let mut items = Vec::new();
    for (id, c) in item_ids(&conflicts).into_iter().zip(&conflicts) {
        let options: Vec<Value> = c["options"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(pos, opt)| evaluate(src, &p, c, pos, opt))
            .collect();
        let alive: Vec<&Value> = options
            .iter()
            .filter(|o| o["status"] != "forbidden")
            .collect();
        let by_cost = cheapest(&options);
        let (decidable, forced, why) = match c["decidable"].as_str() {
            Some(d) => (d.to_string(), None, None),
            None if alive.len() == 1 => (
                "rule".to_string(),
                Some(alive[0]["id"].clone()),
                Some("其余选项都被规则禁止".to_string()),
            ),
            None => match by_cost {
                Some((id, why)) => ("rule".to_string(), Some(json!(id)), Some(why)),
                None => ("judgment".to_string(), None, None),
            },
        };
        let assignee = match c["assignee"].as_str() {
            Some(a) => a.to_string(),
            None if decidable == "rule" => "any".to_string(),
            None => "human".to_string(),
        };
        let mut item = json!({
            "code": c["code"],
            "blocking": c["blocking"] == true,
            "decidable": decidable,
            "assignee": assignee,
            "options": options,
        });
        for key in ["note", "recommend", "over", "under", "override"] {
            if !c[key].is_null() {
                item[key] = c[key].clone();
            }
        }
        if let Some(f) = forced {
            item["forced"] = f;
        }
        if let Some(w) = why {
            item["why"] = json!(w);
        }
        if let Some(h) = hint(c) {
            item["hint"] = json!(h);
        }
        items.push((id, item));
    }
    items.extend(rule_patch_advisories(&r));
    items.extend(rule_suggestions(&p, src));
    items.extend(failed_check_items(src));
    Ok(items)
}

/// D112/D126：锁里记了 `failed_check` 的条目 → 待决提醒项。
///
/// 事实的主人是锁文件（原则⑤）：TTS 锁 `locks/tts.lock.json` 条目的
/// `failed_check` 字段（resynth 在 `asr_permille < 100` 时写）、generate 锁
/// `locks/generate.lock.json` 锁记录的 `check.verdict == "failed_check"`
///（execute 在 image 总分 < 200‰ 且有可比对字段时写）。queue.yaml 只是派生
/// 视图——`build()` 每次全量重算，同一条目永远只产一个条目，重复同步不追加
///（幂等不靠去重状态，靠确定性重算，原则⑦；D112“待决队列 = 锁文件里
/// verdict 为 `failed_check` 的条目”至此才真正落地，此前只有 resynth 输出
/// `note` 里的文字）。
///
/// 条目只是提醒：`blocking: false`、`decidable: "human_only"`、`options: []`，
/// 与 `rule_vs_patch` 提醒项同款——AI 不替人回答，锁的状态一字不动（仍锁定、
/// 不阻塞、不删除，D112 口径不变）。条目没有 `answer` 的展开路径（空 options，
/// `expand` 会报 invalid）；消失的唯一路径是底层检查修好（重合成通过、换图
/// 重锁），下次同步按锁现状重算即消失。`close` 关不掉它（`close` 只关
/// `q:ask:*` 提问，不碰队列条目）。
///
/// 落点为什么是这里而不是 `load()`/`compile()`：`load()` 产出的是 Project
/// 模型，不拥有 queue.yaml；`compile()` 从不写 queue.yaml。队列的生成逻辑
/// 本来就全在这里（冲突 → 条目），`failed_check` 只是多一路派生源；锁文件
/// 已在 SourceSet 里，`build()` 直接读得到，不必另开通道。
fn failed_check_items(src: &SourceSet) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    out.extend(tts_failed_check_items(src));
    out.extend(gen_failed_check_items(src));
    out
}

const TTS_LOCK: &str = "locks/tts.lock.json";
const GENERATE_LOCK: &str = "locks/generate.lock.json";

/// 锁文件的最小读视图：只读反向检查失败档要的字段，其余一律忽略——锁记录会
/// 演进，队列不拥有它（`core-store` 读 generate 锁的 GenLockFile 同款口径）。
/// 文件缺失或损坏 → 该来源无条目：损坏本身由 `load()`/`execute` 报错，不由
/// 队列兜底（TTS 锁损坏时 `load()` 已先失败，`build()` 到不了这里）。
#[derive(Deserialize)]
struct TtsLockView {
    #[serde(default)]
    entries: BTreeMap<String, TtsEntryView>,
}

#[derive(Deserialize)]
struct TtsEntryView {
    #[serde(default)]
    failed_check: bool,
    #[serde(default)]
    asr_permille: Option<i64>,
    #[serde(default)]
    asr_text: Option<String>,
}

fn kind_label(kind: &str) -> &str {
    match kind {
        "image" => "图片",
        "video" => "视频",
        "music" => "配乐",
        other => other,
    }
}

fn tts_failed_check_items(src: &SourceSet) -> Vec<(String, Value)> {
    let Some(text) = src.get(TTS_LOCK) else {
        return Vec::new();
    };
    let Ok(lock) = serde_json::from_str::<TtsLockView>(text) else {
        return Vec::new();
    };
    // BTreeMap 顺序即确定顺序：同一批锁永远产出同一批条目（原则⑦）。
    lock.entries
        .into_iter()
        .filter(|(_, e)| e.failed_check)
        .map(|(id, e)| {
            let mut note = match e.asr_permille {
                Some(pm) => format!(
                    "旁白 {id} 反向检查相似度 {pm}‰（失败档以下），已锁定、不阻塞；\
                     请人复核是 TTS 读错还是 whisper 听错，决定重合成或接受"
                ),
                None => format!(
                    "旁白 {id} 反向检查记失败档（未记录相似度），已锁定、不阻塞；\
                     请人复核是 TTS 读错还是 whisper 听错，决定重合成或接受"
                ),
            };
            // D120：转写文本是人判断“读错还是听错”的证据，有就附上。
            if let Some(t) = e.asr_text.as_deref().filter(|t| !t.is_empty()) {
                note.push_str(&format!("；whisper 听到：「{t}」"));
            }
            let mut item = json!({
                "code": "failed_check",
                "blocking": false,
                "decidable": "human_only",
                "assignee": "human",
                "options": [],
                "source": format!("{TTS_LOCK}#{id}"),
                "kind": "tts",
                "entry": id,
                "note": note,
            });
            if let Some(pm) = e.asr_permille {
                item["asr_permille"] = json!(pm);
            }
            (format!("q:failed_check:{id}"), item)
        })
        .collect()
}

/// `locks/generate.lock.json` 的最小读视图（同款口径）。
#[derive(Deserialize)]
struct GenLockView {
    #[serde(default)]
    entries: BTreeMap<String, GenLockRecordView>,
}

#[derive(Deserialize)]
struct GenLockRecordView {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    slot: String,
    #[serde(default)]
    entry_ref: Option<String>,
    #[serde(default)]
    check: GenLockCheckView,
}

#[derive(Deserialize, Default)]
struct GenLockCheckView {
    #[serde(default)]
    verdict: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    total_permille: Option<i64>,
}

fn gen_failed_check_items(src: &SourceSet) -> Vec<(String, Value)> {
    let Some(text) = src.get(GENERATE_LOCK) else {
        return Vec::new();
    };
    let Ok(lock) = serde_json::from_str::<GenLockView>(text) else {
        return Vec::new();
    };
    lock.entries
        .into_iter()
        .filter(|(_, r)| r.check.verdict == "failed_check")
        .map(|(id, r)| {
            let label = kind_label(&r.kind);
            let mut note = match r.check.total_permille {
                Some(total) => format!(
                    "{label} {id} 反向检查总分 {total}‰（失败档以下），已锁定、不阻塞；\
                     请人复核后决定换素材、重生成或接受"
                ),
                None => format!(
                    "{label} {id} 反向检查记失败档（未记录总分），已锁定、不阻塞；\
                     请人复核后决定换素材、重生成或接受"
                ),
            };
            if !r.check.note.is_empty() {
                note.push_str(&format!("；检查记录：{}", r.check.note));
            }
            let mut item = json!({
                "code": "failed_check",
                "blocking": false,
                "decidable": "human_only",
                "assignee": "human",
                "options": [],
                "source": format!("{GENERATE_LOCK}#{id}"),
                "kind": r.kind,
                "entry": id,
                "note": note,
            });
            if !r.slot.is_empty() {
                item["slot"] = json!(r.slot);
            }
            if let Some(er) = r.entry_ref {
                item["entry_ref"] = json!(er);
            }
            if let Some(total) = r.check.total_permille {
                item["total_permille"] = json!(total);
            }
            (format!("q:failed_check:{id}"), item)
        })
        .collect()
}

/// G-15：人重复做同一修改 ≥3 次 → 在队列里提规则建议。
///
/// 检测口径（设计 §15.1）： durable 记录是 overrides.yaml 里的人工补丁
/// （history/ 不进 SourceSet，队列看不到它），不是编辑历史文件。
/// “同一修改” = 人工切点补丁（cut in/out）+ 锚点在小节第 1 拍（强拍）
/// + 目标槽位是 B-roll；按（段落，角色）分组。
///
/// 已有覆盖该（段落，角色）的 cut_on: beat.strong 规则时不再提。
/// 建议是 judgment、assignee: human——AI 不能替人接受（X-05 变体 a 的 forbid）。
const RULE_SUGGESTION_MIN: usize = 3;

fn next_rule_id(p: &Project) -> String {
    let mut max = 0u32;
    for id in p.rules.keys() {
        if let Some(n) = id
            .as_str()
            .strip_prefix("r:")
            .and_then(|x| x.parse::<u32>().ok())
        {
            max = max.max(n);
        }
    }
    format!("r:{}", max + 1)
}

fn rule_suggestions(p: &Project, src: &SourceSet) -> Vec<(String, Value)> {
    let mut groups: BTreeMap<(SectionId, Role), Vec<OverrideId>> = BTreeMap::new();
    for (oid, ov) in &p.overrides {
        if ov.by != "human" {
            continue;
        }
        if !matches!(ov.patch, Patch::CutIn | Patch::CutOut) {
            continue;
        }
        let Anchor::Bar(b) = &ov.anchor.at else {
            continue;
        };
        if b.beat != 1 {
            continue;
        }
        let Some(role) = p.beats.get(&ov.beat).and_then(|beat| match ov.slot {
            Slot::Visual(i) => beat.visual.get(i).map(|v| v.role),
            Slot::Voice => None,
        }) else {
            continue;
        };
        let Some(sec) = p
            .sections
            .iter()
            .find(|(_, s)| s.beats.contains(&ov.beat))
            .map(|(sid, _)| sid.clone())
        else {
            continue;
        };
        groups.entry((sec, role)).or_default().push(oid.clone());
    }
    let mut out = Vec::new();
    for ((sec, role), mut oids) in groups {
        if oids.len() < RULE_SUGGESTION_MIN {
            continue;
        }
        // 已有覆盖这（段落，角色）的规则时不再提
        let covered = p.rules.values().any(|r| {
            r.scope.section.as_ref().is_none_or(|s| *s == sec)
                && r.scope.beat.is_none()
                && r.scope.role.is_none_or(|x| x == role)
        });
        if covered {
            continue;
        }
        oids.sort();
        let examples: Vec<String> = oids.iter().map(|o| o.to_string()).collect();
        let rid = next_rule_id(p);
        let role_text = role_text(role);
        let id = format!("q:rule_suggestion:{}:{role_text}", sec.as_str());
        let mut item = json!({
            "code": "rule_suggestion",
            "blocking": false,
            "decidable": "judgment",
            "assignee": "human",
            "options": [{
                "id": "A",
                "op": "add_rule",
                "rule_id": rid,
                "scope": {"section": sec.as_str(), "role": role_text},
                "do": {"cut_on": "beat.strong"},
                "examples": examples,
                "summary": format!("提一条规则：{sec} 的 {role_text} 切点对到强拍"),
            }],
            "note": format!(
                "人在 {sec} 做了 {} 次同样的修改（{}）：把 {role_text} 切点对到强拍。\
                 这像是一条规则，但 AI 不能替人决定——要不要推广成规则，由人回答",
                oids.len(),
                examples.join("、")
            ),
        });
        // 选项也要走 evaluate：算出具体操作、试改一次，否则 answer 展开不到 ops。
        let raw_options = item["options"].clone();
        let options: Vec<Value> = raw_options
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(|(pos, opt)| evaluate(src, p, &item, pos, opt))
            .collect();
        item["options"] = Value::Array(options);
        out.push((id, item));
    }
    out
}

/// 规则被人的补丁豁免（允许的例外）时，加一条没有选项的提醒项，只为了让人看到，
/// 不需要 AI 回答、也不需要 AI 另外提问。人的补丁优先于规则，AI 不能据此去改补丁或规则。
fn rule_patch_advisories(r: &Value) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    let Some(rules) = r["rules"].as_object() else {
        return out;
    };
    for (rid, rule) in rules {
        let clips: Vec<&str> = rule["clips"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["status"] == "patched")
            .filter_map(|c| c["clip"].as_str())
            .collect();
        if clips.is_empty() {
            continue;
        }
        let id = format!("q:rule_vs_patch:{rid}");
        let item = json!({
            "code": "rule_vs_patch",
            "blocking": false,
            "decidable": "human_only",
            "assignee": "human",
            "options": [],
            "note": format!(
                "规则 {rid} 要求的效果在 {} 上被人的补丁豁免（允许的例外，不是违反）。\
                 系统已经把这个提醒放在这里；AI 不用也不该替人在“保留例外”和“改补丁”之间选，\
                 也不要去改补丁或规则",
                clips.join("、")
            ),
        });
        out.push((id, item));
    }
    out
}

const HEADER: &str = "# 待决队列：clip 根据求解报告自动生成，不要手改（同步时会覆盖）。\n# 查看：clip queue <工程>    回答：clip answer <工程> <ID> <选项> --by <作者>\n";

/// queue.yaml 的内容。非空时写成 JSON（JSON 也是合法的 YAML），保证确定、好解析。
pub fn render(items: &[(String, Value)]) -> String {
    if items.is_empty() {
        return format!("{HEADER}items: {{}}\n");
    }
    let mut m = Map::new();
    for (id, v) in items {
        m.insert(id.clone(), v.clone());
    }
    let body =
        serde_json::to_string_pretty(&json!({ "items": Value::Object(m) })).unwrap_or_default();
    format!("{HEADER}{body}\n")
}

fn queue_is_empty(text: &str) -> bool {
    let Ok(v) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text) else {
        return true;
    };
    match v.get("items") {
        None => true,
        Some(i) => match i.as_mapping() {
            Some(m) => m.is_empty(),
            None => i.is_null(),
        },
    }
}

/// 需要更新时返回 queue.yaml 的新内容；已是最新返回 `None`。
pub fn sync_text(src: &SourceSet) -> Result<Option<String>, Reject> {
    let items = build(src)?;
    let cur = src.get(QUEUE).unwrap_or("");
    if items.is_empty() {
        return Ok(if queue_is_empty(cur) {
            None
        } else {
            Some(render(&items))
        });
    }
    let text = render(&items);
    Ok(if text == cur { None } else { Some(text) })
}

/// 把 `answer` 展开成选项的具体操作。返回（操作, 回答了哪些待决项）。
pub fn expand(src: &SourceSet, ops: Vec<Op>) -> Result<(Vec<Op>, Vec<String>), Reject> {
    if !ops.iter().any(|o| matches!(o, Op::Answer { .. })) {
        return Ok((ops, Vec::new()));
    }
    let items = build(src)?;
    let mut out = Vec::new();
    let mut answered = Vec::new();
    for (k, op) in ops.into_iter().enumerate() {
        let Op::Answer { target, option } = op else {
            out.push(op);
            continue;
        };
        let item = items
            .iter()
            .find(|(id, _)| *id == target)
            .map(|(_, v)| v)
            .ok_or_else(|| {
                rej(
                    k,
                    "invalid",
                    format!("待决项 {target} 不存在，或者已经解决"),
                    Some("用 queue 查看当前的待决项"),
                )
            })?;
        let opt = item["options"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|o| o["id"] == option.as_str())
            .ok_or_else(|| rej(k, "invalid", format!("{target} 没有选项 {option}"), None))?;
        let why = opt["why"].as_str().unwrap_or("");
        match opt["status"].as_str() {
            Some("manual") => {
                return Err(rej(
                    k,
                    "unsupported",
                    format!("{target} 的选项 {option} 要人手动处理：{why}"),
                    None,
                ))
            }
            Some("forbidden") => {
                return Err(rej(
                    k,
                    "forbidden",
                    format!("{target} 的选项 {option} 被规则禁止：{why}"),
                    Some("选别的选项"),
                ))
            }
            _ => {}
        }
        let expanded: Vec<Op> = serde_json::from_value(opt["ops"].clone())
            .map_err(|e| rej(k, "invalid", format!("选项的操作无法读取：{e}"), None))?;
        out.extend(expanded);
        answered.push(target);
    }
    Ok((out, answered))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{commit, test_fixture, Outcome, Risk};

    /// G-05 的变体：S2.b2 的 B-roll 改为人工固定 6s → 超出 L4 上限，ov2 的两种解释分开
    fn fixed6() -> SourceSet {
        let mut src = test_fixture();
        let c = src.get("content.yaml").unwrap().replace(
            r#"- {shot: "shot:B.3", role: b-roll, fit: fill}"#,
            r#"- {shot: "shot:B.3", role: b-roll, fit: fixed, len: 6s}"#,
        );
        assert!(c.contains("len: 6s"));
        src.insert("content.yaml", c);
        src
    }

    fn item<'a>(items: &'a [(String, Value)], id: &str) -> &'a Value {
        &items.iter().find(|(i, _)| i == id).expect(id).1
    }

    fn opt<'a>(it: &'a Value, id: &str) -> &'a Value {
        it["options"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["id"] == id)
            .expect(id)
    }

    #[test]
    fn clean_project_has_empty_queue() {
        let src = test_fixture();
        assert!(build(&src).unwrap().is_empty());
        assert_eq!(sync_text(&src).unwrap(), None, "items: {{}} 已是最新");
    }

    /// D126：TTS 锁里 `failed_check: true` 的条目进队列，正常条目不进。
    fn tts_lock_with_failed() -> SourceSet {
        let mut src = test_fixture();
        let lock = src.get("locks/tts.lock.json").unwrap().replace(
            "\"audio\": \"gen/n_S1.1.wav\",",
            "\"audio\": \"gen/n_S1.1.wav\",\n      \"asr_permille\": 50,\n      \"asr_text\": \"你好世界\",\n      \"failed_check\": true,",
        );
        assert!(lock.contains("failed_check"));
        src.insert("locks/tts.lock.json", lock);
        src
    }

    /// D126：generate 锁里 `check.verdict == "failed_check"` 的条目进队列，
    /// `pass` 的不进。
    fn gen_lock_with_failed() -> SourceSet {
        let mut src = test_fixture();
        src.insert(
            "locks/generate.lock.json",
            "{\n  \"entries\": {\n    \"gen:img.S1.1\": {\"kind\": \"image\", \"slot\": \"S1.1.visual[0]\", \"entry_ref\": \"img:factory\", \"check\": {\"verdict\": \"failed_check\", \"note\": \"主体不符（总分低于失败档 200‰，已进待决队列）\", \"total_permille\": 150}},\n    \"gen:img.S1.2\": {\"kind\": \"image\", \"slot\": \"S1.2.visual[0]\", \"entry_ref\": \"img:street\", \"check\": {\"verdict\": \"pass\", \"note\": \"总分 800‰，阈值 300‰\", \"total_permille\": 800}}\n  },\n  \"format\": 1\n}\n"
                .to_string(),
        );
        src
    }

    #[test]
    fn failed_check_tts_entry_becomes_queue_item() {
        let items = build(&tts_lock_with_failed()).unwrap();
        let it = item(&items, "q:failed_check:n:S1.1");
        assert_eq!(it["code"], "failed_check");
        assert_eq!(it["blocking"], false);
        assert_eq!(it["decidable"], "human_only");
        assert_eq!(it["assignee"], "human");
        assert_eq!(it["options"], json!([]), "只是提醒，AI 不替人回答");
        assert_eq!(it["source"], "locks/tts.lock.json#n:S1.1");
        assert_eq!(it["kind"], "tts");
        assert_eq!(it["entry"], "n:S1.1");
        assert_eq!(it["asr_permille"], 50);
        let note = it["note"].as_str().unwrap();
        assert!(note.contains("50‰"), "{note}");
        assert!(note.contains("whisper 听到：「你好世界」"), "{note}");
        assert!(note.contains("已锁定、不阻塞"), "{note}");
        // 正常条目（n:S2.1/n:S2.2，无 failed_check）不进队列
        assert!(!items.iter().any(|(id, _)| id == "q:failed_check:n:S2.1"));
        assert!(!items.iter().any(|(id, _)| id == "q:failed_check:n:S2.2"));
    }

    #[test]
    fn failed_check_image_lock_entry_becomes_queue_item() {
        let items = build(&gen_lock_with_failed()).unwrap();
        let it = item(&items, "q:failed_check:gen:img.S1.1");
        assert_eq!(it["code"], "failed_check");
        assert_eq!(it["blocking"], false);
        assert_eq!(it["decidable"], "human_only");
        assert_eq!(it["assignee"], "human");
        assert_eq!(it["options"], json!([]));
        assert_eq!(it["source"], "locks/generate.lock.json#gen:img.S1.1");
        assert_eq!(it["kind"], "image");
        assert_eq!(it["entry"], "gen:img.S1.1");
        assert_eq!(it["slot"], "S1.1.visual[0]");
        assert_eq!(it["entry_ref"], "img:factory");
        assert_eq!(it["total_permille"], 150);
        let note = it["note"].as_str().unwrap();
        assert!(note.contains("150‰"), "{note}");
        assert!(note.contains("已锁定、不阻塞"), "{note}");
        // verdict 是 pass 的条目不进队列
        assert!(!items
            .iter()
            .any(|(id, _)| id == "q:failed_check:gen:img.S1.2"));
    }

    #[test]
    fn failed_check_queue_items_are_idempotent_and_absent_when_clean() {
        // 两路失败各一条：重复 build / 同步不重复追加
        let mut src = tts_lock_with_failed();
        src.insert(
            "locks/generate.lock.json",
            gen_lock_with_failed()
                .get("locks/generate.lock.json")
                .unwrap()
                .to_string(),
        );
        let first = build(&src).unwrap();
        assert_eq!(
            first
                .iter()
                .filter(|(id, _)| id.starts_with("q:failed_check:"))
                .count(),
            2
        );
        let mut src2 = src.clone();
        src2.insert(QUEUE, render(&first));
        assert_eq!(sync_text(&src2).unwrap(), None, "渲染后已是最新");
        let second = build(&src2).unwrap();
        assert_eq!(first, second, "重复跑产出同一批条目，不追加");
        assert_eq!(
            second
                .iter()
                .filter(|(id, _)| id.starts_with("q:failed_check:"))
                .count(),
            2
        );
        // 无 failed_check 的干净工程：队列里没有这类条目
        let clean = build(&test_fixture()).unwrap();
        assert!(!clean
            .iter()
            .any(|(id, _)| id.starts_with("q:failed_check:")));
    }

    #[test]
    fn conflicts_become_items_with_evaluated_options() {
        let items = build(&fixed6()).unwrap();
        let over = item(&items, "q:intent_over");
        assert_eq!(over["blocking"], true);
        // A 放宽意图（第 3 项）；B 删开场（第 4 项，但开场受保护，排最后）；C 要人手动 → 选 A
        assert_eq!(over["decidable"], "rule", "{over}");
        assert_eq!(over["forced"], "A");
        assert_eq!(over["assignee"], "any");
        let a = opt(over, "A");
        assert_eq!(a["status"], "ok");
        assert_eq!(a["resolves"], true);
        assert_eq!(a["risk"], "high");
        assert_eq!(opt(over, "B")["status"], "ok", "删整个开场段");
        assert_eq!(opt(over, "B")["risk"], "high");
        assert_eq!(opt(over, "C")["status"], "manual");
        let div = item(&items, "q:anchor_diverged:ov2");
        assert_eq!(div["decidable"], "judgment");
        assert_eq!(opt(div, "B")["status"], "ok");
        // 渲染后的 queue.yaml 必须能被加载器读懂
        let mut src = fixed6();
        src.insert(QUEUE, render(&items));
        assert!(load(&src).is_ok());
        assert_eq!(sync_text(&src).unwrap(), None);
    }

    #[test]
    fn rule_overridden_by_patch_gets_advisory() {
        let mut src = test_fixture();
        let mut rules = src.get("rules.yaml").unwrap().to_string();
        rules.push_str("\"r:2\":\n  scope: {beat: S2.b1, role: b-roll}\n  do: {cut_on: beat.strong}\n  by: human\n");
        src.insert("rules.yaml", rules);
        let items = build(&src).unwrap();
        let adv = item(&items, "q:rule_vs_patch:r:2");
        assert_eq!(adv["options"], json!([]));
        assert_eq!(adv["assignee"], "human");
        assert!(adv["note"].as_str().unwrap().contains("S2.b1/visual[1]"));
        // r:1（S2.b2）没有 cut 补丁，状态是 aligned，不该有提醒
        assert!(!items.iter().any(|(id, _)| id == "q:rule_vs_patch:r:1"));
    }

    #[test]
    fn answer_expands_to_ops() {
        let src = fixed6();
        let ans = |t: &str, o: &str| Op::Answer {
            target: t.into(),
            option: o.into(),
        };
        let prop = propose(&src, vec![ans("q:intent_over", "A")], "ai", "").unwrap();
        assert_eq!(
            prop.ops,
            vec![Op::Set {
                target: "intent.duration".into(),
                value: Some("11.056s".into()),
            }]
        );
        assert_eq!(prop.answers, vec!["q:intent_over".to_string()]);
        assert_eq!(prop.risk, Risk::High);
        assert_eq!(
            propose(&src, vec![ans("q:intent_over", "C")], "ai", "")
                .unwrap_err()
                .code,
            "unsupported"
        );
        assert_eq!(
            propose(&src, vec![ans("q:nope", "A")], "ai", "")
                .unwrap_err()
                .code,
            "invalid"
        );
    }

    #[test]
    fn answering_resolves_item_and_commit_syncs_queue() {
        let src = fixed6();
        let ans = Op::Answer {
            target: "q:anchor_diverged:ov2".into(),
            option: "B".into(),
        };
        let prop = propose(&src, vec![ans], "human", "跟着动作走").unwrap();
        let Outcome::Applied { files, .. } = commit(&src, &prop, false).unwrap() else {
            panic!("人的变更直接生效");
        };
        let ov = &files["overrides.yaml"];
        assert!(ov.contains("anchor: {at: \"ev:B.2.1\", offset: 0.08s}"));
        assert!(!ov.contains("alt:"));
        let q = &files[QUEUE];
        assert!(q.contains("q:intent_over"));
        assert!(!q.contains("anchor_diverged"), "回答后冲突消失");
    }

    fn explainer_fixture() -> SourceSet {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../golden/fixtures/explainer");
        SourceSet::read_dir(&dir).unwrap()
    }

    fn unauthorized_b5() -> SourceSet {
        let mut src = explainer_fixture();
        let m = src.get("media/index.yaml").unwrap().replace(
            "\"shot:B.5\": {src: media/b.mp4, in: 26s, out: 30s, desc: {景别: 近, 主体: 工人, 动作: 操作, 环境: 车间}, focus: 0.35}",
            "\"shot:B.5\": {src: media/b.mp4, in: 26s, out: 30s, desc: {景别: 近, 主体: 工人, 动作: 操作, 环境: 车间}, focus: 0.35, authorized: false}",
        );
        assert!(m.contains("authorized: false"));
        src.insert("media/index.yaml", m);
        src
    }

    fn shortened_s51() -> SourceSet {
        let mut src = explainer_fixture();
        let n = src.get("narration.yaml").unwrap().replace(
            "\"n:S5.1\": {text: \"停工的第三个月，车间重新亮灯。\", voice: narrator}",
            "\"n:S5.1\": {text: \"停。\", voice: narrator}",
        );
        assert!(n.contains("\"n:S5.1\": {text: \"停。\""));
        src.insert("narration.yaml", n);
        src
    }

    #[test]
    fn rule_suggestion_after_three_repeated_cuts() {
        // G-15：S4 有 4 条人工切点补丁（ov10–ov13），都把 B-roll 切点对到强拍，
        // 且没有覆盖规则 → 队列提规则建议 q:rule_suggestion:S4:b-roll。
        let items = build(&explainer_fixture()).unwrap();
        let it = item(&items, "q:rule_suggestion:S4:b-roll");
        assert_eq!(it["code"], "rule_suggestion");
        assert_eq!(it["decidable"], "judgment");
        assert_eq!(it["assignee"], "human");
        let a = opt(it, "A");
        assert_eq!(a["status"], "ok");
        assert_eq!(a["risk"], "medium");
        assert_eq!(a["rule_id"], "r:2");
        assert_eq!(a["scope"], json!({"section": "S4", "role": "b-roll"}));
        assert_eq!(a["do"], json!({"cut_on": "beat.strong"}));
        assert_eq!(a["examples"], json!(["ov10", "ov11", "ov12", "ov13"]));
        // AI 提规则要进审阅（X-05 变体 b 的形态）
        let prop = propose(
            &explainer_fixture(),
            vec![Op::Answer {
                target: "q:rule_suggestion:S4:b-roll".into(),
                option: "A".into(),
            }],
            "ai",
            "",
        )
        .unwrap();
        assert!(prop.needs_review());
        assert_eq!(prop.risk, Risk::Medium);
    }

    #[test]
    fn rule_suggestion_gone_when_covered_or_too_few() {
        // 已有覆盖规则 → 不再提
        let mut src = explainer_fixture();
        let mut rules = src.get("rules.yaml").unwrap().to_string();
        rules.push_str("\"r:2\":\n  scope: {section: S4, role: b-roll}\n  do: {cut_on: beat.strong}\n  by: human\n");
        src.insert("rules.yaml", rules);
        let items = build(&src).unwrap();
        assert!(
            !items
                .iter()
                .any(|(id, _)| id.starts_with("q:rule_suggestion")),
            "已有覆盖规则时不应再提建议"
        );
        // 不到 3 次 → 不提（min_explainer 没有 S4 切点补丁）
        let items = build(&test_fixture()).unwrap();
        assert!(!items
            .iter()
            .any(|(id, _)| id.starts_with("q:rule_suggestion")));
    }

    #[test]
    fn unanchored_queue_item_has_candidates_and_forbidden_remove() {
        // T0-03：n:S5.1 缩短后 ov14 失锚，队列给出候选 + 丢弃（被禁）。
        let items = build(&shortened_s51()).unwrap();
        let it = item(&items, "q:unanchored:ov14");
        assert_eq!(it["decidable"], "judgment");
        assert_eq!(it["assignee"], "human");
        let a = opt(it, "A");
        assert_eq!(a["status"], "ok");
        assert_eq!(a["op"], "follow");
        assert_eq!(a["anchor"], "n:S5.1.w1");
        assert_eq!(opt(it, "B")["anchor"], "n:S5.2.w2");
        assert_eq!(opt(it, "C")["anchor"], "n:S1.1.w1");
        let d = opt(it, "D");
        assert_eq!(d["op"], "remove");
        assert_eq!(d["status"], "forbidden", "人的补丁不能由 AI 丢弃");
        // 选 A 展开成改锚点；选 D 被拒绝
        let src = shortened_s51();
        let ans = |o: &str| Op::Answer {
            target: "q:unanchored:ov14".into(),
            option: o.into(),
        };
        let prop = propose(&src, vec![ans("A")], "ai", "").unwrap();
        assert_eq!(
            prop.ops,
            vec![Op::Anchor {
                target: "ov14".into(),
                at: "n:S5.1.w1".into(),
                offset: None,
            }]
        );
        assert_eq!(
            propose(&src, vec![ans("D")], "ai", "").unwrap_err().code,
            "forbidden"
        );
    }

    #[test]
    fn replace_needed_queue_item_is_rule_decidable() {
        // T0-04：shot:B.5 授权失效，第 1 名 B.11 比第 2 名高出一整档 → rule。
        let items = build(&unauthorized_b5()).unwrap();
        let it = item(&items, "q:replace_needed:S3.b1");
        assert_eq!(it["decidable"], "rule");
        assert_eq!(it["assignee"], "any");
        let a = opt(it, "A");
        assert_eq!(a["status"], "ok");
        assert_eq!(a["op"], "swap");
        assert_eq!(a["shot"], "shot:B.11");
        assert_eq!(opt(it, "B")["shot"], "shot:B.8");
        assert_eq!(opt(it, "C")["shot"], "shot:B.10");
        // 选 A 展开成换镜头
        let src = unauthorized_b5();
        let prop = propose(
            &src,
            vec![Op::Answer {
                target: "q:replace_needed:S3.b1".into(),
                option: "A".into(),
            }],
            "ai",
            "",
        )
        .unwrap();
        assert_eq!(
            prop.ops,
            vec![Op::Swap {
                target: "S3.b1.visual[0]".into(),
                shot: "shot:B.11".into(),
            }]
        );
        // 编译器的 top-3 与 query 的 top-3 一致（同一套排序，不漂移）
        let q = crate::read::query(&src, "S3.b1.visual[0]", 3).unwrap();
        let from_query: Vec<&str> = q["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["shot"].as_str().unwrap())
            .collect();
        assert_eq!(from_query, vec!["shot:B.11", "shot:B.8", "shot:B.10"]);
        // query 里授权失效的镜头直接不出现
        let all = crate::read::query(&src, "S3.b1.visual[0]", 20).unwrap();
        assert!(
            !all["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["shot"] == "shot:B.5"),
            "query 不应返回授权失效的镜头"
        );
        let list = crate::read::media_list(&src, "").unwrap();
        assert!(
            !list["shots"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["shot"] == "shot:B.5"),
            "素材列表不应出现授权失效的镜头"
        );
    }
}

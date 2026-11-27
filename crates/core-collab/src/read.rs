//! 读取工具：onboard（上手说明）· view（压缩视图）· query（列候选镜头）。
//!
//! 都是纯函数：输入源文件，输出给人或 AI 读的文本 / JSON。阶段 0 没有渲染器，
//! 所以这里只有文字结构，不抽帧。

use std::collections::BTreeMap;

use core_model::*;
use core_store::{load, SourceSet};
use serde_json::{json, Value};

use crate::queue::item_ids;
use crate::{report_of, secs, version, visual_target, Reject};

fn load_ok(src: &SourceSet) -> Result<Project, Reject> {
    load(src).map_err(|e| {
        Reject::global(
            "invalid",
            format!("工程本身无效：{e}"),
            Some("先运行 clip validate"),
        )
    })
}

fn num(v: &Value) -> i64 {
    v.as_i64().unwrap_or(0)
}

fn yaml(src: &SourceSet, name: &str) -> serde_yaml_ng::Value {
    serde_yaml_ng::from_str(src.get(name).unwrap_or("")).unwrap_or(serde_yaml_ng::Value::Null)
}

/// 旁白原文 → 念出来的字：去掉 `[停0.3]` 这类指令，`{注定|zhu4ding4}` 只留字。
pub fn plain(text: &str) -> String {
    let mut out = String::new();
    // 0 正文 · 1 方括号指令 · 2 注音的字 · 3 注音
    let mut mode = 0u8;
    for c in text.chars() {
        match (mode, c) {
            (0, '[') => mode = 1,
            (1, ']') => mode = 0,
            (0, '{') => mode = 2,
            (2, '|') => mode = 3,
            (2 | 3, '}') => mode = 0,
            (0 | 2, c) => out.push(c),
            _ => {}
        }
    }
    out
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let t: String = s.chars().take(n).collect();
        format!("{t}…")
    }
}

fn cap(s: String, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s;
    }
    let t: String = s.chars().take(max_chars).collect();
    format!("{t}\n…（已截断：用 view --ref <段> 分段看）\n")
}

fn role_text(r: Role) -> &'static str {
    match r {
        Role::ARoll => "a-roll",
        Role::BRoll => "b-roll",
    }
}

fn header(r: &Value, src: &SourceSet) -> String {
    let i = &r["intent"];
    format!(
        "工程 {} · 总长 {} · 目标 {}（{}–{}）· 状态 {}\n",
        version(src),
        secs(num(&r["total"])),
        secs(num(&i["target"])),
        secs(num(&i["min"])),
        secs(num(&i["max"])),
        r["status"].as_str().unwrap_or("?")
    )
}

fn warning_text(w: &Value) -> String {
    let code = w["code"].as_str().unwrap_or("?").to_string();
    let mut rest = w.clone();
    if let Some(m) = rest.as_object_mut() {
        m.remove("code");
    }
    format!("{code} {rest}")
}

fn render(p: &Project, r: &Value, only: Option<&SectionId>, beats: bool, head: String) -> String {
    let mut out = head;
    for sid in &p.sequence {
        if only.is_some_and(|o| o != sid) {
            continue;
        }
        let s = &r["sections"][sid.as_str()];
        let sec = &p.sections[sid];
        let start = num(&s["start"]);
        let dur = num(&s["dur"]);
        let budget = if s["budget_kind"] == "declared" {
            format!("预算 {}", secs(num(&s["budget"])))
        } else {
            "预算由求解得出".to_string()
        };
        let over = match s["over"].as_i64() {
            Some(o) if o > 0 => format!("，超出预算 {}", secs(o)),
            _ => String::new(),
        };
        let frozen = if p.frozen.contains_key(sid) {
            " 【冻结】"
        } else {
            ""
        };
        out.push_str(&format!(
            "{sid} {}  {}–{}（{}） {budget}{over}{frozen}\n",
            sec.role,
            secs(start),
            secs(start + dur),
            secs(dur)
        ));
        if !beats {
            out.push_str(&format!(
                "  {} 个节拍（view --ref {sid} 展开）\n",
                sec.beats.len()
            ));
            continue;
        }
        for bid in &sec.beats {
            let b = &p.beats[bid];
            let rb = &r["beats"][bid.as_str()];
            let bs = start + num(&rb["offset"]);
            let text = b
                .voice
                .as_ref()
                .and_then(|v| p.narration.get(&v.narration))
                .map(|n| plain(&n.text))
                .unwrap_or_default();
            let text = if only.is_some() {
                text
            } else {
                trunc(&text, 18)
            };
            let voice = b
                .voice
                .as_ref()
                .map(|v| format!("{} ", v.narration))
                .unwrap_or_default();
            let vis: Vec<&str> = b.visual.iter().map(|v| v.shot.as_str()).collect();
            let music = b
                .music
                .as_ref()
                .map(|m| format!("  乐 {}", m.cue))
                .unwrap_or_default();
            let pats: Vec<&str> = p
                .overrides
                .iter()
                .filter(|(_, o)| &o.beat == bid)
                .map(|(id, _)| id.as_str())
                .collect();
            let pats = if pats.is_empty() {
                String::new()
            } else {
                format!("  补丁 {}", pats.join(","))
            };
            out.push_str(&format!(
                "  {bid}  {}–{}  {voice}「{text}」  画 {}{music}  停 {}{pats}\n",
                secs(bs),
                secs(bs + num(&rb["dur"])),
                vis.join("|"),
                secs(num(&rb["pause"]))
            ));
            if only.is_some() {
                for (i, v) in b.visual.iter().enumerate() {
                    let rv = &rb["visuals"][i];
                    out.push_str(&format!(
                        "    visual[{i}] {} {}  {}  {}\n",
                        v.shot,
                        role_text(v.role),
                        rv["fill"].as_str().unwrap_or("?"),
                        secs(num(&rv["rec_len"]))
                    ));
                }
                let reasons: Vec<&str> = rb["reasons"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                if !reasons.is_empty() {
                    out.push_str(&format!("    原因：{}\n", reasons.join("；")));
                }
            }
        }
    }
    let conflicts: Vec<Value> = r["conflicts"].as_array().cloned().unwrap_or_default();
    for (id, c) in item_ids(&conflicts).iter().zip(&conflicts) {
        let blocking = if c["blocking"] == true {
            "（阻塞）"
        } else {
            ""
        };
        out.push_str(&format!(
            "待决 {id}{blocking} {}\n",
            c["note"].as_str().unwrap_or("")
        ));
    }
    for w in r["warnings"].as_array().into_iter().flatten() {
        out.push_str(&format!("警告 {}\n", warning_text(w)));
    }
    out.push_str(
        "下一步：view --ref <段> 看细节 · query <槽位> 找镜头 · queue 看待决 · propose 试改\n",
    );
    out
}

/// 压缩视图：一行一个节拍。超过 `max_chars` 时退到一行一个段落；`section` 只看一段（带细节）。
pub fn view(src: &SourceSet, section: Option<&str>, max_chars: usize) -> Result<String, Reject> {
    let p = load_ok(src)?;
    let r = report_of(src)?;
    let only = match section {
        Some(s) => {
            let sid =
                SectionId::parse(s).map_err(|e| Reject::global("invalid", e.to_string(), None))?;
            if !p.sections.contains_key(&sid) {
                return Err(Reject::global(
                    "invalid",
                    format!("段落 {sid} 不存在"),
                    None,
                ));
            }
            Some(sid)
        }
        None => None,
    };
    let head = header(&r, src);
    let full = render(&p, &r, only.as_ref(), true, head.clone());
    if only.is_some() || full.chars().count() <= max_chars {
        return Ok(cap(full, max_chars));
    }
    Ok(cap(render(&p, &r, None, false, head), max_chars))
}

const VERBS: &str = r#"
## 怎么改
先 propose 试改（不落盘，返回影响摘要和风险），满意再 commit。AI 的中、高风险改动提交后要人审阅
操作（JSON 为准；CLI 也接受文本写法，如 `set S2.b1.pause 0.3s`）：
  set      {"op":"set","target":"S2.b1.pause","value":"0.3s"}    目标：<节拍>.pause / .pause.flex · <段>.budget · intent.duration / .tol
  swap     {"op":"swap","target":"S2.b1.visual[0]","shot":"shot:A.2"}
  move     {"op":"move","target":"S2","after":"S1"}              after 为 null 表示移到最前
  remove   {"op":"remove","target":"S2.b2"}                      也可以写旁白 n:S2.2 或段落 S1
  mark     {"op":"mark","target":"shot:B.3@+1s","id":"mk:B.3.chart"}
  anchor   {"op":"anchor","target":"ov2","at":"ev:B.2.1","offset":"+2f"}
  add_rule {"op":"add_rule","id":"r:2","scope":{"section":"S2"},"do":{"cut_on":"beat.strong"}}
  answer   {"op":"answer","target":"q:intent_over","option":"A"}
  暂不支持：retext、brief、generate
风险：低（停顿、标记、锚点）直接生效；中（换镜头、调顺序、预算、规则）和高（删内容、改意图、改人的补丁）要人审阅；
全片或任一段落的时长变化达到 0.3s 或 3% 时，低风险升为中风险；
禁止：删 must 词、直接改冻结段
"#;

/// 上手说明：这个工程是什么、什么不能碰、怎么改、现在有什么待办。
pub fn onboard(src: &SourceSet, pending_reviews: usize) -> Result<String, Reject> {
    let p = load_ok(src)?;
    let r = report_of(src)?;
    let intent = yaml(src, "intent.yaml");
    let goal = intent["goal"].as_str().unwrap_or("（没写目标）");
    let mut out = format!("# {goal}\n");
    out.push_str(&header(&r, src));
    let seq: Vec<String> = p
        .sequence
        .iter()
        .map(|s| format!("{s} {}", p.sections[s].role))
        .collect();
    out.push_str(&format!(
        "{} 个段落（{}），{} 个节拍\n",
        p.sequence.len(),
        seq.join(" → "),
        p.beats.len()
    ));
    out.push_str("\n## 不能随便碰的\n");
    for m in &p.intent.must {
        let words = p
            .tts
            .get(&m.narration)
            .map(|t| {
                (m.first..=m.last)
                    .filter_map(|i| t.word(i))
                    .map(|w| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .unwrap_or_default();
        out.push_str(&format!(
            "- must 词 {}.w{}..w{}（{words}）：不能删\n",
            m.narration, m.first, m.last
        ));
    }
    if !p.frozen.is_empty() {
        let f: Vec<&str> = p.frozen.keys().map(SectionId::as_str).collect();
        out.push_str(&format!("- 冻结段 {}：不能直接改\n", f.join("、")));
    }
    let human: Vec<&str> = p
        .overrides
        .iter()
        .filter(|(_, o)| o.by == "human")
        .map(|(id, _)| id.as_str())
        .collect();
    if !human.is_empty() {
        out.push_str(&format!(
            "- 人的补丁 {}：AI 改动它们是高风险，要人审阅\n",
            human.join("、")
        ));
    }
    if !p.rules.is_empty() {
        let rs: Vec<&str> = p.rules.keys().map(RuleId::as_str).collect();
        out.push_str(&format!("- 规则 {}：在补丁之后自动执行\n", rs.join("、")));
    }
    out.push_str(VERBS);
    out.push_str("\n## 现在\n");
    let conflicts: Vec<Value> = r["conflicts"].as_array().cloned().unwrap_or_default();
    let ids = item_ids(&conflicts);
    let blocking: Vec<&String> = ids
        .iter()
        .zip(&conflicts)
        .filter(|(_, c)| c["blocking"] == true)
        .map(|(id, _)| id)
        .collect();
    out.push_str(&format!(
        "待决 {} 项（阻塞 {}）· 待人审阅的变更集 {pending_reviews} 个\n",
        ids.len(),
        blocking.len()
    ));
    if blocking.is_empty() {
        out.push_str("下一步：view 看全片，或 view --ref <段> 看细节\n");
    } else {
        let b: Vec<&str> = blocking.iter().map(|s| s.as_str()).collect();
        out.push_str(&format!(
            "阻塞项：{}\n下一步：queue 看选项，选好后 answer\n",
            b.join("、")
        ));
    }
    Ok(out)
}

/// 给一个画面槽位列候选镜头。排序（确定）：长度够不够 → 角色是否一致（同是 a-roll /
/// b-roll 用过的镜头）→ 是否和别处重复用素材 → 描述和当前镜头有几项相同（越多越前）→ ID。
pub fn query(src: &SourceSet, slot: &str, n: usize) -> Result<Value, Reject> {
    let p = load_ok(src)?;
    let r = report_of(src)?;
    let (beat, idx) = visual_target(slot).ok_or_else(|| {
        Reject::global("invalid", format!("`{slot}` 应写成 S2.b1.visual[0]"), None)
    })?;
    let bid = BeatId::parse(beat).map_err(|e| Reject::global("invalid", e.to_string(), None))?;
    let cur = p
        .beats
        .get(&bid)
        .and_then(|b| b.visual.get(idx))
        .ok_or_else(|| {
            Reject::global(
                "invalid",
                format!("{slot} 不存在"),
                Some("先用 view 看现有的节拍"),
            )
        })?;
    let need = num(&r["beats"][beat]["visuals"][idx]["rec_len"]);
    let index = yaml(src, "media/index.yaml");
    let desc = |id: &ShotId| -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        if let Some(map) = index["shots"][id.as_str()]["desc"].as_mapping() {
            for (k, v) in map {
                if let (Some(k), Some(v)) = (k.as_str(), v.as_str()) {
                    m.insert(k.to_string(), v.to_string());
                }
            }
        }
        m
    };
    let cur_desc = desc(&cur.shot);
    let mut uses: Vec<(&ShotId, &BeatId)> = Vec::new();
    // 镜头在工程里被当作什么角色用过（没用过的不算不一致）
    let mut roles: BTreeMap<&ShotId, Role> = BTreeMap::new();
    for (b, bt) in &p.beats {
        for (i, v) in bt.visual.iter().enumerate() {
            if *b != bid || i != idx {
                uses.push((&v.shot, b));
                roles.insert(&v.shot, v.role);
            }
        }
    }
    let mut cands = Vec::new();
    for (sid, shot) in &p.media.shots {
        if *sid == cur.shot {
            continue;
        }
        let dur = shot.duration().0;
        let (rank, fit) = if dur >= need {
            (0u8, "够长".to_string())
        } else if dur * 6 >= need * 5 {
            (1, "要慢放（不超过 20%）".to_string())
        } else {
            (2, format!("不够长，差 {}", secs(need - dur)))
        };
        let mut reuse: Vec<String> = Vec::new();
        for (o, b) in &uses {
            let same = *o == sid
                || p.media.shots.get(*o).is_some_and(|os| {
                    os.src == shot.src && os.src_in < shot.src_out && shot.src_in < os.src_out
                });
            if same {
                reuse.push(format!("{b} 已用 {o}"));
            }
        }
        reuse.sort();
        reuse.dedup();
        let d = desc(sid);
        let similar = d
            .iter()
            .filter(|(k, v)| cur_desc.get(*k) == Some(*v))
            .count();
        let role = roles.get(sid).copied();
        let role_mismatch = role.is_some_and(|r| r != cur.role);
        let key = (
            rank,
            role_mismatch,
            !reuse.is_empty(),
            std::cmp::Reverse(similar),
            sid.clone(),
        );
        let v = json!({
            "shot": sid.as_str(),
            "dur": dur,
            "fit": fit,
            "reuse": reuse,
            "similar": similar,
            "role": role.map(role_text),
            "desc": d,
            "op": {"op": "swap", "target": slot, "shot": sid.as_str()},
        });
        cands.push((key, v));
    }
    cands.sort_by(|(ka, _), (kb, _)| ka.cmp(kb));
    let list: Vec<Value> = cands.into_iter().take(n).map(|(_, v)| v).collect();
    Ok(json!({
        "slot": slot,
        "current": cur.shot.as_str(),
        "current_desc": cur_desc,
        "need": need,
        "candidates": list,
    }))
}

fn yaml_json(src: &SourceSet, name: &str) -> Value {
    serde_json::to_value(yaml(src, name)).unwrap_or(Value::Null)
}

fn tk(t: Tick) -> Value {
    json!({"flicks": t.0, "s": secs(t.0)})
}

/// 看一个对象的细节（文字结构，不抽帧）：段落 `S2`、节拍 `S2.b1`、旁白 `n:S2.1`、
/// 镜头 `shot:B.2`、补丁 `ov2`、规则 `r:1`。
pub fn inspect(src: &SourceSet, target: &str) -> Result<Value, Reject> {
    let p = load_ok(src)?;
    let r = report_of(src)?;
    let not_found = || {
        Reject::global(
            "invalid",
            format!("找不到 `{target}`"),
            Some("可以看：段落 S2、节拍 S2.b1、旁白 n:S2.1、镜头 shot:B.2、补丁 ov2、规则 r:1"),
        )
    };
    if let Ok(sid) = SectionId::parse(target) {
        if !p.sections.contains_key(&sid) {
            return Err(not_found());
        }
        let text = view(src, Some(target), 8000)?;
        return Ok(json!({
            "kind": "section",
            "target": target,
            "solve": r["sections"][target],
            "text": text,
        }));
    }
    if let Ok(bid) = BeatId::parse(target) {
        if !p.beats.contains_key(&bid) {
            return Err(not_found());
        }
        let prefix = format!("{target}.");
        let patches: serde_json::Map<String, Value> = r["patches"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, v)| v["target"].as_str().is_some_and(|t| t.starts_with(&prefix)))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let clip_prefix = format!("{target}/");
        let rules: serde_json::Map<String, Value> = r["rules"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, v)| {
                v["clips"].as_array().into_iter().flatten().any(|c| {
                    c["clip"]
                        .as_str()
                        .is_some_and(|x| x.starts_with(&clip_prefix))
                })
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        return Ok(json!({
            "kind": "beat",
            "target": target,
            "section": section_of_beat(&p, &bid),
            "content": yaml_json(src, "content.yaml")["beats"][target],
            "solve": r["beats"][target],
            "patches": patches,
            "rules": rules,
        }));
    }
    if let Ok(nid) = NarrationId::parse(target) {
        let n = p.narration.get(&nid).ok_or_else(not_found)?;
        let words: Vec<Value> = p
            .tts
            .get(&nid)
            .map(|t| {
                t.words
                    .iter()
                    .map(|w| json!({"i": w.index, "txt": w.text, "t0": tk(w.t0), "t1": tk(w.t1)}))
                    .collect()
            })
            .unwrap_or_default();
        let must: Vec<String> = p
            .intent
            .must
            .iter()
            .filter(|m| m.narration == nid)
            .map(|m| format!("{}.w{}..w{}", m.narration, m.first, m.last))
            .collect();
        let used_by: Vec<&str> = p
            .beats
            .iter()
            .filter(|(_, b)| b.voice.as_ref().is_some_and(|v| v.narration == nid))
            .map(|(id, _)| id.as_str())
            .collect();
        return Ok(json!({
            "kind": "narration",
            "target": target,
            "text": plain(&n.text),
            "source_text": n.text,
            "voice": n.voice,
            "dur": p.tts.get(&nid).map(|t| tk(t.dur)),
            "words": words,
            "must": must,
            "used_by": used_by,
        }));
    }
    if let Ok(shot) = ShotId::parse(target) {
        let sh = p.media.shots.get(&shot).ok_or_else(not_found)?;
        let events: Vec<Value> = p
            .media
            .events
            .iter()
            .filter(|(_, e)| e.shot == shot)
            .map(|(id, e)| json!({"id": id.as_str(), "kind": e.kind, "at": tk(e.at), "in_shot": tk(e.at - sh.src_in)}))
            .collect();
        let marks: Vec<Value> = p
            .media
            .marks
            .iter()
            .filter(|(_, m)| m.shot == shot)
            .map(|(id, m)| json!({"id": id.as_str(), "by": m.by, "at": tk(m.at), "in_shot": tk(m.at - sh.src_in)}))
            .collect();
        let mut used_by = Vec::new();
        for (bid, b) in &p.beats {
            for (i, v) in b.visual.iter().enumerate() {
                if v.shot == shot {
                    used_by.push(format!("{bid}.visual[{i}]"));
                }
            }
        }
        return Ok(json!({
            "kind": "shot",
            "target": target,
            "src": sh.src,
            "in": tk(sh.src_in),
            "out": tk(sh.src_out),
            "dur": tk(sh.duration()),
            "desc": yaml_json(src, "media/index.yaml")["shots"][target]["desc"],
            "events": events,
            "marks": marks,
            "used_by": used_by,
        }));
    }
    if let Ok(oid) = OverrideId::parse(target) {
        if !p.overrides.contains_key(&oid) {
            return Err(not_found());
        }
        let conflicts: Vec<Value> = r["conflicts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["override"] == target)
            .cloned()
            .collect();
        return Ok(json!({
            "kind": "override",
            "target": target,
            "source": yaml_json(src, "overrides.yaml")[target],
            "solve": r["patches"][target],
            "conflicts": conflicts,
        }));
    }
    if let Ok(rid) = RuleId::parse(target) {
        if !p.rules.contains_key(&rid) {
            return Err(not_found());
        }
        return Ok(json!({
            "kind": "rule",
            "target": target,
            "source": yaml_json(src, "rules.yaml")[target],
            "solve": r["rules"][target],
        }));
    }
    Err(not_found())
}

fn section_of_beat(p: &Project, b: &BeatId) -> Option<String> {
    p.sequence
        .iter()
        .find(|s| p.sections[*s].beats.contains(b))
        .map(ToString::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixture;

    #[test]
    fn plain_text() {
        assert_eq!(
            plain("其实，这个计划从一开始就{注定|zhu4ding4}失败了。[停0.3]"),
            "其实，这个计划从一开始就注定失败了。"
        );
    }

    #[test]
    fn view_overview_compact_and_ref() {
        let src = test_fixture();
        let v = view(&src, None, 4000).unwrap();
        assert!(v.contains("S2.b1"));
        assert!(v.contains("注定失败"));
        assert!(!v.contains("zhu4ding4"));
        assert!(v.contains("补丁 ov1,ov2"));
        let small = view(&src, None, 300).unwrap();
        assert!(small.contains("--ref"));
        assert!(!small.contains("S2.b1  "), "退到一行一个段落");
        assert!(small.chars().count() <= 340);
        let s2 = view(&src, Some("S2"), 4000).unwrap();
        assert!(s2.contains("visual[1] shot:B.2 b-roll"));
        assert!(!s2.contains("S1.b1"));
        assert_eq!(view(&src, Some("S9"), 4000).unwrap_err().code, "invalid");
    }

    #[test]
    fn onboard_lists_constraints() {
        let o = onboard(&test_fixture(), 0).unwrap();
        assert!(o.contains("最小解说片"));
        assert!(o.contains("n:S2.1.w1..w4（其实/这个/计划/从）"));
        assert!(o.contains("ov1、ov2、ov3"));
        assert!(o.contains("阻塞 0"));
    }

    #[test]
    fn inspect_objects() {
        let src = test_fixture();
        let b = inspect(&src, "S2.b1").unwrap();
        assert_eq!(b["section"], "S2");
        assert!(b["patches"]["ov1"].is_object() && b["patches"]["ov2"].is_object());
        assert!(b["patches"]["ov3"].is_null());
        let n = inspect(&src, "n:S2.1").unwrap();
        assert_eq!(n["text"], "其实，这个计划从一开始就注定失败了。");
        assert_eq!(n["must"], json!(["n:S2.1.w1..w4"]));
        assert_eq!(n["words"][4]["txt"], "一开始");
        let sh = inspect(&src, "shot:B.2").unwrap();
        assert_eq!(sh["events"][0]["id"], "ev:B.2.1");
        assert_eq!(sh["events"][0]["in_shot"]["s"], "1.48s");
        assert_eq!(sh["used_by"], json!(["S2.b1.visual[1]"]));
        assert_eq!(inspect(&src, "ov2").unwrap()["source"]["by"], "human");
        assert_eq!(inspect(&src, "r:1").unwrap()["kind"], "rule");
        assert_eq!(inspect(&src, "S2").unwrap()["kind"], "section");
        assert_eq!(inspect(&src, "ov9").unwrap_err().code, "invalid");
        assert_eq!(inspect(&src, "zzz").unwrap_err().code, "invalid");
    }

    #[test]
    fn query_ranks_candidates() {
        let src = test_fixture();
        let q = query(&src, "S2.b1.visual[1]", 5).unwrap();
        assert_eq!(q["current"], "shot:B.2");
        let c = q["candidates"].as_array().unwrap();
        assert_eq!(c.len(), 3, "除了当前镜头的其余 3 个");
        assert!(c.iter().all(|x| x["shot"] != "shot:B.2"));
        // 样例里 A.1（S1）和 A.2（S2.b1 画面 0）都用作 a-roll，和 b-roll 槽位不一致 → 排在 B.3 后面；
        // 两者其余条件相同，按 ID
        let order: Vec<&str> = c.iter().filter_map(|x| x["shot"].as_str()).collect();
        assert_eq!(order, ["shot:B.3", "shot:A.1", "shot:A.2"]);
        assert_eq!(c[2]["role"], "a-roll");
        let b3 = c.iter().find(|x| x["shot"] == "shot:B.3").unwrap();
        assert_eq!(b3["fit"], "够长");
        assert_eq!(b3["reuse"], json!(["S2.b2 已用 shot:B.3"]));
        assert_eq!(b3["op"]["target"], "S2.b1.visual[1]");
        assert_eq!(
            query(&src, "S2.b1.visual[9]", 5).unwrap_err().code,
            "invalid"
        );
    }
}

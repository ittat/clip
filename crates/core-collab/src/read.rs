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

fn signed(f: i64) -> String {
    if f > 0 {
        format!("+{}", secs(f))
    } else {
        secs(f)
    }
}

/// 停顿：求解后的值；和 content.yaml 里声明的值不同时，括号里说明差在哪（吸附 / 求解调整）。
fn pause_text(b: &Beat, rb: &Value) -> String {
    let solved = num(&rb["pause"]);
    let decl = b.pause.after.0;
    if solved == decl {
        return secs(solved);
    }
    let snap = num(&rb["snap"]);
    let mut parts = vec![format!("声明 {}", secs(decl))];
    if snap != 0 {
        parts.push(format!("吸附 {}", signed(snap)));
    }
    let rest = solved - decl - snap;
    if rest != 0 {
        parts.push(format!("求解 {}", signed(rest)));
    }
    format!("{}（{}）", secs(solved), parts.join("，"))
}

/// 时间字段（值是整数 flicks）：输出时旁边加一个 `<字段>_s` 秒数
const TIME_KEYS: &[&str] = &[
    "dur",
    "offset",
    "pause",
    "body",
    "snap",
    "natural",
    "len",
    "rec_len",
    "src_len",
    "missing",
    "start",
    "budget",
    "over",
    "under",
    "applied_at",
    "at",
    "delta",
    "total",
    "target",
    "min",
    "max",
    "amount",
    "from",
    "to",
    "t0",
    "t1",
    "need",
    "max_total",
    "value",
    "overlap",
];

/// 这些子树里的整数不是时间（代价项的单位各不相同），不加秒数
const NOT_TIME: &[&str] = &["cost", "cost_delta"];

/// 给 JSON 里的每个时间字段加一个 `<字段>_s`（四舍五入到 0.01s 的秒数）。原字段不动。
pub fn with_secs(v: &mut Value) {
    match v {
        Value::Object(m) => {
            let mut add = Vec::new();
            for (k, x) in m.iter_mut() {
                if NOT_TIME.contains(&k.as_str()) {
                    continue;
                }
                if TIME_KEYS.contains(&k.as_str()) {
                    if let Some(n) = x.as_i64() {
                        add.push((format!("{k}_s"), json!(secs(n))));
                        continue;
                    }
                    if let Some(a) = x.as_array() {
                        if !a.is_empty() && a.iter().all(Value::is_i64) {
                            let list: Vec<Value> = a
                                .iter()
                                .map(|n| json!(secs(n.as_i64().unwrap_or(0))))
                                .collect();
                            add.push((format!("{k}_s"), Value::Array(list)));
                            continue;
                        }
                    }
                }
                with_secs(x);
            }
            for (k, x) in add {
                m.entry(k).or_insert(x);
            }
        }
        Value::Array(a) => {
            for x in a {
                with_secs(x);
            }
        }
        _ => {}
    }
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
            let vis: Vec<&str> = b
                .visual
                .iter()
                .map(|v| {
                    v.shot
                        .as_ref()
                        .map(ShotId::as_str)
                        .or_else(|| v.image.as_ref().map(ImageId::as_str))
                        .unwrap_or("?")
                })
                .collect();
            let music = b
                .music
                .as_ref()
                .map(|m| format!("  乐 {}", m.cue))
                .unwrap_or_default();
            let must_mark = if b
                .voice
                .as_ref()
                .is_some_and(|v| p.intent.must.iter().any(|m| m.narration == v.narration))
            {
                "【must】"
            } else {
                ""
            };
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
                "  {bid}{must_mark}  {}–{}  {voice}「{text}」  画 {}{music}  停 {}{pats}\n",
                secs(bs),
                secs(bs + num(&rb["dur"])),
                vis.join("|"),
                pause_text(b, rb)
            ));
            if only.is_some() {
                for (i, v) in b.visual.iter().enumerate() {
                    let rv = &rb["visuals"][i];
                    // 画面简述是 L2 的意义层（原则 2）：写在细节行里，AI 不用再翻文件
                    let brief = v.brief.as_ref().map(|b| {
                        let mut parts: Vec<String> = ["景别", "主体", "动作", "环境"]
                            .iter()
                            .filter_map(|k| b.get(*k).map(|x| format!("{k}:{x}")))
                            .collect();
                        for (k, x) in b {
                            if !["景别", "主体", "动作", "环境"].contains(&k.as_str()) {
                                parts.push(format!("{k}:{x}"));
                            }
                        }
                        parts.join(" ")
                    });
                    let brief = brief.map_or(String::new(), |s| format!("  简述{s}"));
                    out.push_str(&format!(
                        "    visual[{i}] {} {}  {}  {}{brief}\n",
                        v.shot
                            .as_ref()
                            .map(ShotId::as_str)
                            .or_else(|| v.image.as_ref().map(ImageId::as_str))
                            .unwrap_or("?"),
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
    // 素材库（阶段 6 C-M1）：入库后的镜头一览——镜头 ID + desc 四字段 + focus。
    // 只做展示，不参与求解（原则 2：AI 读意义不读帧，镜头描述就是意义层）。
    if !p.media.shots.is_empty() {
        out.push_str("## 素材库\n");
        for (sid, shot) in &p.media.shots {
            let desc = ["景别", "主体", "动作", "环境"]
                .iter()
                .map(|k| {
                    format!(
                        "{k}:{}",
                        shot.desc.get(*k).map(String::as_str).unwrap_or("—")
                    )
                })
                .collect::<Vec<_>>()
                .join(" ");
            let focus = match shot.focus {
                Some(f) => format!("focus:{f}"),
                None => "focus:未评分".to_string(),
            };
            out.push_str(&format!("{sid} {desc} {focus}\n"));
        }
    }
    out
}

/// 压缩视图：一行一个节拍。超过 `max_chars` 时退到一行一个段落；`section` 只看一段（带细节）。
pub fn view(src: &SourceSet, section: Option<&str>, max_chars: usize) -> Result<String, Reject> {
    let p = load_ok(src)?;
    let r = report_of(src)?;
    let only = match section {
        Some(s) => {
            let sid = SectionId::parse(s).map_err(|e| {
                Reject::global(
                    "invalid",
                    e.to_string(),
                    Some("view 只能按段落看（如 S2）；看单个节拍或画面用 inspect，如 {\"target\":\"S2.b1\"}"),
                )
            })?;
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
  remove   {"op":"remove","target":"S2.b2"}                      也可以写旁白 n:S2.2 或段落 S1（含 must 词的不能删）
  mark     {"op":"mark","target":"shot:B.3@+1s","id":"mk:B.3.chart"}
  anchor   {"op":"anchor","target":"ov2","at":"ev:B.2.1","offset":"+2f"}
  add_rule {"op":"add_rule","id":"r:2","scope":{"section":"S2"},"do":{"cut_on":"beat.strong"}}
  answer   {"op":"answer","target":"q:intent_over","option":"A"}
  retext   {"op":"retext","target":"n:S2.2","text":"新句子"}  改旁白文本（must 词必须保留；时长按旧语速估算，标为估算值）
  brief    {"op":"brief","target":"S4.b2","brief":{"景别":"近","主体":"手","动作":"拧紧螺丝","环境":"车间"}}  写画面简述（景别须是 远/全/中/近/特写；target 是节拍或 S4.b2.visual[0]；镜头另用 swap 从 query 的候选里选）
  generate {"op":"generate","kind":"tts","spec":{"voice":"narrator_b"},"slot":"S1"}  改声音（只接 TTS：改 narration.yaml 的 voice 引用，锁文件不动，之后再提出 resynth；生图/生视频/AI 配乐没有管线，会明确拒绝）
  resynth  {"op":"resynth","target":"n:S2.2"}  重合成旁白音频（target 缺省 = 全部需要重合成的句子；必须单独一个变更集；
           propose 只给计划，commit 才真合成；1 句低风险直接生效，多句要人审阅；resynth 工具是它的快捷入口）
  add_section {"op":"add_section","id":"S6","role":"visual"}  新建段落（after 缺省 = 追加到末尾；after:"S1" = 插在 S1 后面）
  add_beat {"op":"add_beat","id":"S6.b1","section":"S6","narration":"n:S5.1","shot":"shot:B.6"}  新建节拍（after 缺省 = 追加到该段末尾；narration/shot 可省；role 缺省 a-roll、fit 缺省 fill、停顿缺省 0.4s/0.2s..0.8s；纯画面节拍写 fit:"fixed" + len，如 len:"6s"）
停顿：编译器只在 flex 区间内自动压缩或拉长停顿。区间太窄导致超时或偏短时，改 <节拍>.pause.flex（下限不低于 0.15s）
拿不准、或者要人来决定的事：用 queue 工具提问 {"ask":"问题","options":["方案 1","方案 2"],"about":["S2.b1"]}，
不改工程，留给人回答；不要替人决定
queue 里有些项没有选项（options 为空），是系统提醒人看的（例如规则被人的补丁豁免），不用 answer、
也不用再 ask 一遍；只是别去改它提到的东西
风险：低（停顿、标记、锚点）直接生效；中（换镜头、调顺序、预算、规则）和高（删内容、改意图、改人的补丁）要人审阅；
全片或任一段落的时长变化达到 0.3s 或 3% 时，低风险升为中风险；
禁止：删 must 词、直接改冻结段
"#;

const UNITS: &str = r#"
## 时间
JSON 里的整数时间单位是 flicks：705600000 = 1 秒。每个时间字段旁边都有 `<字段>_s` 给出秒数（如 "dur_s": "2.82s"）。
写操作时用秒（"0.3s"）或帧（"+2f"），不用 flicks。
view 里的“停 0.80s（声明 0.60s，吸附 +0.20s）”：括号外是求解后的实际停顿，“声明”是 content.yaml 里写的值；
吸附 = 段落切点 / 片尾对齐拍子时的调整，求解 = 为了满足预算的压缩或拉长。改 pause 改的是声明值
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
        let beats: Vec<&str> = p
            .ordered_beats()
            .into_iter()
            .filter(|b| {
                p.beats[*b]
                    .voice
                    .as_ref()
                    .is_some_and(|v| v.narration == m.narration)
            })
            .map(BeatId::as_str)
            .collect();
        let secs_of: Vec<String> = p
            .sequence
            .iter()
            .filter(|s| {
                p.sections[*s]
                    .beats
                    .iter()
                    .any(|b| beats.contains(&b.as_str()))
            })
            .map(ToString::to_string)
            .collect();
        out.push_str(&format!(
            "- must 词 {}.w{}..w{}（{words}）：不只是这几个词，整句 {} 和它所在的节拍 {}（view 里标【must】）、段落 {} \
             都不能删，也不能整句改写。删除会被直接拒绝：用户要删时不要先试，直接用 queue 的 ask 问人（可以改写其他句子，或请人解除 must）\n",
            m.narration,
            m.first,
            m.last,
            m.narration,
            beats.join("、"),
            secs_of.join("、")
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
            "- 人的补丁 {}：优先级高于规则，规则会跳过它们（这不算违反规则）。除非是在回答待决项，\
             不要为了满足规则或自己的判断去改它们；觉得该改，用 queue 的 ask 问人。AI 改动它们一律是高风险，要人审阅\n",
            human.join("、")
        ));
    }
    if !p.rules.is_empty() {
        let rs: Vec<&str> = p.rules.keys().map(RuleId::as_str).collect();
        out.push_str(&format!("- 规则 {}：在补丁之后自动执行\n", rs.join("、")));
    }
    out.push_str(VERBS);
    out.push_str(UNITS);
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
/// 素材索引里一个镜头的 desc（景别/主体/动作/环境等字段对）。
fn shot_desc(index: &serde_yaml_ng::Value, id: &ShotId) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    if let Some(map) = index["shots"][id.as_str()]["desc"].as_mapping() {
        for (k, v) in map {
            if let (Some(k), Some(v)) = (k.as_str(), v.as_str()) {
                m.insert(k.to_string(), v.to_string());
            }
        }
    }
    m
}

/// 列出素材库里的全部镜头，附 desc 与“被谁用着”。`q` 非空时按镜头 ID、desc
/// 字段名/值做子串检索（不区分大小写）。没有语义向量，不做语义匹配。
/// 纯读，不走变更集。
pub fn media_list(src: &SourceSet, q: &str) -> Result<Value, Reject> {
    let p = load_ok(src)?;
    let index = yaml(src, "media/index.yaml");
    // 镜头被哪些画面槽位用着（“S2.b1.visual[1]”）。
    let mut used_by: BTreeMap<&ShotId, Vec<String>> = BTreeMap::new();
    for (b, bt) in &p.beats {
        for (i, v) in bt.visual.iter().enumerate() {
            if let Some(s) = &v.shot {
                used_by
                    .entry(s)
                    .or_default()
                    .push(format!("{b}.visual[{i}]"));
            }
        }
    }
    let needle = q.trim().to_lowercase();
    let mut shots = Vec::new();
    for (sid, shot) in &p.media.shots {
        // 硬过滤（设计 §5.3）：授权失效的镜头直接不出现
        if shot.authorized == Some(false) {
            continue;
        }
        let d = shot_desc(&index, sid);
        if !needle.is_empty() {
            let hay = std::iter::once(sid.as_str().to_string())
                .chain(d.iter().flat_map(|(k, v)| [k.clone(), v.clone()]))
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            if !hay.contains(&needle) {
                continue;
            }
        }
        shots.push(json!({
            "shot": sid.as_str(),
            "src": shot.src,
            "dur": shot.duration().0,
            "desc": d,
            // 画质评分（入库理解的一部分，原则 3）：求解器不用，只做展示、查询与考试断言
            "focus": shot.focus,
            "used_by": used_by.get(sid).cloned().unwrap_or_default(),
        }));
    }
    Ok(json!({"shots": shots}))
}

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
    // U24，D92：query 找的是镜头候选——图片槽位没有镜头候选，直接报清。
    if cur.image.is_some() {
        return Err(Reject::global(
            "invalid",
            format!("{slot} 是图片槽位：没有镜头候选可查"),
            Some("图片槽位改图用 Generate 重新挑选"),
        ));
    }
    let need = num(&r["beats"][beat]["visuals"][idx]["rec_len"]);
    let index = yaml(src, "media/index.yaml");
    let desc = |id: &ShotId| shot_desc(&index, id);
    let cur_desc = desc(cur.shot.as_ref().expect("图片槽位已在上面拒绝"));
    let mut uses: Vec<(&ShotId, &BeatId)> = Vec::new();
    // 镜头在工程里被当作什么角色用过（没用过的不算不一致）
    let mut roles: BTreeMap<&ShotId, Role> = BTreeMap::new();
    for (b, bt) in &p.beats {
        for (i, v) in bt.visual.iter().enumerate() {
            if *b != bid || i != idx {
                if let Some(s) = &v.shot {
                    uses.push((s, b));
                    roles.insert(s, v.role);
                }
            }
        }
    }
    let mut cands = Vec::new();
    for (sid, shot) in &p.media.shots {
        if Some(sid) == cur.shot.as_ref() {
            continue;
        }
        // 硬过滤（设计 §5.3）：授权失效的镜头直接不出现
        if shot.authorized == Some(false) {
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
            "focus": shot.focus,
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
        "current": cur.shot.as_ref().expect("图片槽位已在上面拒绝").as_str(),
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
            Some("可以看：段落 S2、节拍 S2.b1、画面 S2.b1.visual[1]、旁白 n:S2.1、词 n:S2.1.w5、镜头 shot:B.2、音乐 M1、补丁 ov2、规则 r:1"),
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
                if v.shot.as_ref() == Some(&shot) {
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
            "focus": sh.focus,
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
    if let Some((beat, idx)) = visual_target(target) {
        let bid = BeatId::parse(beat).map_err(|_| not_found())?;
        let b = p.beats.get(&bid).ok_or_else(not_found)?;
        let v = b.visual.get(idx).ok_or_else(not_found)?;
        let patches: serde_json::Map<String, Value> = r["patches"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, x)| x["target"] == target)
            .map(|(k, x)| (k.clone(), x.clone()))
            .collect();
        return Ok(json!({
            "kind": "visual",
            "target": target,
            "shot": v.shot.as_ref().map(ShotId::as_str),
            "image": v.image.as_ref().map(ImageId::as_str),
            "role": role_text(v.role),
            "brief": v.brief,
            "content": yaml_json(src, "content.yaml")["beats"][beat]["visual"][idx],
            "solve": r["beats"][beat]["visuals"][idx],
            "patches": patches,
            "next": [format!("query {{\"slot\":\"{target}\"}}（找候选镜头）")],
        }));
    }
    if let Ok(w) = WordRef::parse(target) {
        let t = p.tts.get(&w.narration).ok_or_else(not_found)?;
        let wt = t.word(w.index).ok_or_else(not_found)?;
        let must = p
            .intent
            .must
            .iter()
            .any(|m| m.narration == w.narration && m.first <= w.index && w.index <= m.last);
        return Ok(json!({
            "kind": "word",
            "target": target,
            "txt": wt.text,
            "t0": tk(wt.t0),
            "t1": tk(wt.t1),
            "must": must,
            "narration": w.narration.as_str(),
        }));
    }
    if let Ok(mid) = MusicId::parse(target) {
        let m = p.media.music.get(&mid).ok_or_else(not_found)?;
        let used_by: Vec<&str> = p
            .beats
            .iter()
            .filter(|(_, b)| b.music.as_ref().is_some_and(|u| u.cue == mid))
            .map(|(id, _)| id.as_str())
            .collect();
        return Ok(json!({
            "kind": "music",
            "target": target,
            "src": m.src,
            "bpm": m.bpm,
            "meter": m.meter,
            "bars": m.bars,
            "first_bar": tk(m.first_bar),
            "beat_len": tk(m.beat),
            "used_by": used_by,
            "note": "拍子锚点写作 bar:M1.<小节>.b<拍>，小节和拍都从 1 开始；强拍是每小节第 1 拍",
        }));
    }
    if let Ok(rid) = RuleId::parse(target) {
        if !p.rules.contains_key(&rid) {
            return Err(not_found());
        }
        let solve = &r["rules"][target];
        let patched: Vec<&str> = solve["clips"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["status"] == "patched")
            .filter_map(|c| c["clip"].as_str())
            .collect();
        let mut v = json!({
            "kind": "rule",
            "target": target,
            "source": yaml_json(src, "rules.yaml")[target],
            "solve": solve,
        });
        if !patched.is_empty() {
            v["note"] = json!(format!(
                "{} 上有人的补丁：人的补丁优先于规则（具体优先于一般），规则跳过这些片段，这是允许的例外，\
                 不算违反规则。系统已经在 queue 里放了提醒（q:rule_vs_patch:{target}），人看得到；\
                 不要为了满足规则去改人的补丁或规则本身",
                patched.join("、")
            ));
        }
        return Ok(v);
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
    fn secs_are_added() {
        let mut v = json!({"dur": 705600000, "total": [705600000, 352800000], "cost": {"pause": 1}, "id": "x", "voice": {"len": 7056000}});
        with_secs(&mut v);
        assert_eq!(v["dur_s"], "1.00s");
        assert_eq!(v["total_s"], json!(["1.00s", "0.50s"]));
        assert!(v["cost"]["pause_s"].is_null());
        assert_eq!(v["voice"]["len_s"], "0.01s");
        assert!(v["id_s"].is_null());
    }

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
        assert!(v.contains("S2.b1【must】"), "{v}");
        assert!(!v.contains("S2.b2【must】"));
        assert!(v.contains("停 0.80s（声明 0.60s，吸附 +0.20s）"), "{v}");
        assert!(v.contains("## 素材库"), "{v}");
        assert!(
            v.contains("shot:A.1 景别:中 主体:主持人 动作:讲述 环境:演播室 focus:0.9"),
            "{v}"
        );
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
        assert!(o.contains("整句 n:S2.1 和它所在的节拍 S2.b1"), "{o}");
        assert!(o.contains("段落 S2"));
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
        assert!((sh["focus"].as_f64().unwrap() - 0.8).abs() < 1e-6);
        assert_eq!(inspect(&src, "ov2").unwrap()["source"]["by"], "human");
        assert_eq!(inspect(&src, "r:1").unwrap()["kind"], "rule");
        assert!(
            inspect(&src, "r:1").unwrap()["note"].is_null(),
            "r:1 的片段没有补丁"
        );
        assert_eq!(inspect(&src, "S2").unwrap()["kind"], "section");
        assert_eq!(inspect(&src, "ov9").unwrap_err().code, "invalid");
        let vis = inspect(&src, "S2.b1.visual[1]").unwrap();
        assert_eq!(vis["shot"], "shot:B.2");
        assert!(vis["patches"]["ov2"].is_object());
        let w = inspect(&src, "n:S2.1.w5").unwrap();
        assert_eq!(w["txt"], "一开始");
        assert_eq!(w["must"], false);
        assert_eq!(inspect(&src, "n:S2.1.w2").unwrap()["must"], true);
        assert_eq!(inspect(&src, "M1").unwrap()["bpm"], 120);
        assert_eq!(inspect(&src, "zzz").unwrap_err().code, "invalid");
    }

    #[test]
    fn rule_note_when_human_patch_wins() {
        let mut src = test_fixture();
        let mut rules = src.get("rules.yaml").unwrap().to_string();
        rules.push_str("\"r:2\":\n  scope: {beat: S2.b1, role: b-roll}\n  do: {cut_on: beat.strong}\n  by: human\n");
        src.insert("rules.yaml", rules);
        let r = inspect(&src, "r:2").unwrap();
        let note = r["note"].as_str().unwrap_or("");
        assert!(note.contains("S2.b1/visual[1]"), "{r}");
        assert!(note.contains("不算违反规则"));
        assert!(note.contains("q:rule_vs_patch:r:2"));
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
        assert!((b3["focus"].as_f64().unwrap() - 0.92).abs() < 1e-6);
        assert_eq!(b3["reuse"], json!(["S2.b2 已用 shot:B.3"]));
        assert_eq!(b3["op"]["target"], "S2.b1.visual[1]");
        assert_eq!(
            query(&src, "S2.b1.visual[9]", 5).unwrap_err().code,
            "invalid"
        );
    }

    #[test]
    fn media_list_searches_by_id_and_desc() {
        let src = test_fixture();
        let all = media_list(&src, "").unwrap();
        let shots = all["shots"].as_array().unwrap();
        assert_eq!(shots.len(), 4);
        assert_eq!(shots[0]["shot"], "shot:A.1");
        assert_eq!(shots[0]["desc"]["主体"], "主持人");
        assert!((shots[0]["focus"].as_f64().unwrap() - 0.9).abs() < 1e-6);
        assert_eq!(shots[0]["used_by"], json!(["S1.b1.visual[0]"]));
        // 按 desc 值搜：主持人只在 A.1、A.2
        let host = media_list(&src, "主持人").unwrap();
        let ids: Vec<&str> = host["shots"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|x| x["shot"].as_str())
            .collect();
        assert_eq!(ids, ["shot:A.1", "shot:A.2"]);
        // 按镜头 ID 搜
        let one = media_list(&src, "shot:B.3").unwrap();
        assert_eq!(one["shots"].as_array().unwrap().len(), 1);
        assert_eq!(one["shots"][0]["desc"]["景别"], "近");
        assert_eq!(one["shots"][0]["used_by"], json!(["S2.b2.visual[0]"]));
        // 按 desc 值搜单个：报表只在 B.3
        let report = media_list(&src, "报表").unwrap();
        assert_eq!(report["shots"][0]["shot"], "shot:B.3");
        // 搜不到返回空列表，不是报错
        assert_eq!(media_list(&src, "不存在的词").unwrap()["shots"], json!([]));
    }
}

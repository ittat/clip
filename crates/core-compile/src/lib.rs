//! L2 → L1 编译。只读源文件（`SourceSet`），只产出 `build/` 下的文件。

use std::collections::{BTreeMap, BTreeSet};

use core_model::*;
use core_solver::{
    body_min, max_total, min_elements, solve, BeatInput, BeatPlacement, FillKind, MusicInput, Part,
    PauseInput, SolveInput, SolveOutput, VisualInput, VisualKind, ZoneInput, ZonePlacement,
    MAX_RETIME_PERCENT, UNIT_SPEED,
};
use core_store::{canon, load, LoadErrors, SourceSet};
use serde_json::{json, Value};

/// 这些段落里的句子仍可删除，但推荐顺序排在“放宽 L4”之后。
pub const PROTECTED_ROLES: &[&str] = &["opening", "closing"];

pub const TIMELINE: &str = "build/timeline.json";
pub const REPORT: &str = "build/solve_report.json";

pub mod otio;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// 求解出现第 1–4 项代价：需要上报
    Conflict,
}

#[derive(Debug)]
pub struct BuildOutput {
    pub files: BTreeMap<String, Vec<u8>>,
    pub status: Status,
}

#[derive(Debug, thiserror::Error)]
pub enum CompileError {
    #[error("工程格式错误：\n{0}")]
    Load(#[from] LoadErrors),
    #[error("内部错误：{0}")]
    Internal(String),
    /// 命令参数不对（例如段落不存在）
    #[error("{0}")]
    Usage(String),
}

pub fn compile(src: &SourceSet) -> Result<BuildOutput, CompileError> {
    let p = load(src)?;
    let input = solve_input(&p);
    let out = solve(&input, None);
    let status = if out.cost.needs_escalation() {
        Status::Conflict
    } else {
        Status::Ok
    };
    let mut warnings: Vec<Value> = p
        .warnings
        .iter()
        .map(|w| {
            json!({
                "code": w.code,
                "file": w.file,
                "at": w.at,
                "message": w.message,
            })
        })
        .collect();
    // U4：load 时的警告（`{gen:}` 漂移等）先进报告 warnings——load 在 assemble
    // 之前发生，顺序上排前面；通道就是报告已有的 warnings 数组，不另造输出面。
    let asm = assemble(&p, &out, &mut warnings);
    let report = report(&p, &input, &out, status, warnings, &asm);
    let timeline = asm.timeline;
    let mut files = BTreeMap::new();
    for (name, v) in [(TIMELINE, timeline), (REPORT, report)] {
        let bytes = canon::to_bytes(&v).map_err(|e| CompileError::Internal(e.to_string()))?;
        files.insert(name.to_string(), bytes);
    }
    Ok(BuildOutput { files, status })
}

/// 旁白的有效时长与词时间：文本没改过就用锁文件；改过就按旧语速估算
/// （不写回锁文件，锁文件只记录真实合成过的结果）。
struct VoiceTiming {
    dur: Tick,
    words: Vec<WordTiming>,
    estimated: bool,
}

fn voice_timing(p: &Project, nid: &NarrationId) -> VoiceTiming {
    let lock = &p.tts[nid];
    let words = split_words(&spoken_text(&p.narration[nid].text));
    let locked: Vec<String> = lock.words.iter().map(|w| w.text.clone()).collect();
    if words.is_empty() {
        // 退化情况（文本里一个能说的词都没有）：先用锁文件顶着，标为待重合成
        return VoiceTiming {
            dur: lock.dur,
            words: lock.words.clone(),
            estimated: true,
        };
    }
    if words.join("") == locked.join("") {
        return VoiceTiming {
            dur: lock.dur,
            words: lock.words.clone(),
            estimated: false,
        };
    }
    let old_chars: i64 = locked.iter().map(|w| w.chars().count() as i64).sum();
    let (dur, spans) = estimate_words(lock.dur.0, old_chars, &words);
    let words = words
        .into_iter()
        .zip(spans)
        .enumerate()
        .map(|(i, (text, (t0, t1)))| WordTiming {
            index: u32::try_from(i + 1).unwrap_or(u32::MAX),
            t0: Tick(t0),
            t1: Tick(t1),
            text,
        })
        .collect();
    VoiceTiming {
        dur: Tick(dur),
        words,
        estimated: true,
    }
}

/// 画面相对节拍开始的入画时间（旁白原速）。
fn visual_offset(p: &Project, vis: &Visual) -> Tick {
    match &vis.from {
        Some(w) => voice_timing(p, &w.narration)
            .words
            .iter()
            .find(|x| x.index == w.index)
            .map_or(Tick::ZERO, |x| x.t0),
        None => Tick::ZERO,
    }
}

fn beat_input(p: &Project, id: &BeatId) -> BeatInput {
    let b = &p.beats[id];
    let visuals = b
        .visual
        .iter()
        .map(|vis| {
            // U24，D91：图片静帧没有天然时长——fit: fill/bars 走 Still（have=0，
            // 只贡献 offset）；fit: fixed 的时长主人是槽位的 len；fit: rigid 的
            // 图片 load 时已拒绝，到不了（兜底也按 Still 计，不编造时长）。
            let (have, kind) = if vis.image.is_some() {
                match vis.fit {
                    Fit::Fixed => {
                        let len = vis
                            .len
                            .expect("fit: fixed 的图片槽位必有 len（load 已校验）");
                        (len, VisualKind::Fixed(len))
                    }
                    Fit::Fill | Fit::Bars | Fit::Rigid => (Tick::ZERO, VisualKind::Still),
                }
            } else {
                let have = p.media.shots[vis
                    .shot
                    .as_ref()
                    .expect("visual 槽位必有 shot 或 image（load 已校验）")]
                .duration();
                let kind = match vis.fit {
                    Fit::Rigid => VisualKind::Rigid,
                    Fit::Fixed => VisualKind::Fixed(vis.len.unwrap_or(have)),
                    Fit::Fill | Fit::Bars => VisualKind::Elastic,
                };
                (have, kind)
            };
            VisualInput {
                offset: visual_offset(p, vis),
                have,
                kind,
            }
        })
        .collect();
    BeatInput {
        id: id.clone(),
        voice: b.voice.as_ref().map(|v| voice_timing(p, &v.narration).dur),
        visuals,
        pause: PauseInput {
            natural: b.pause.after,
            min: b.pause.min,
            max: b.pause.max,
        },
    }
}

fn solve_input(p: &Project) -> SolveInput {
    let zones = p
        .sequence
        .iter()
        .map(|sid| {
            let sec = &p.sections[sid];
            ZoneInput {
                id: sid.clone(),
                budget: sec.budget,
                beats: sec.beats.iter().map(|id| beat_input(p, id)).collect(),
                frozen: p.frozen.get(sid).map(|f| f.dur),
            }
        })
        .collect();
    // 用到每段音乐的第一个、最后一个节拍（冻结段不算）
    // （第一个用到它的节拍, 最后一个用到它的节拍, 延后进入）
    type Cue = ((usize, usize), (usize, usize), Tick);
    let mut cues: BTreeMap<MusicId, Cue> = BTreeMap::new();
    for (zi, sid) in p.sequence.iter().enumerate() {
        if p.frozen.contains_key(sid) {
            continue;
        }
        for (bi, bid) in p.sections[sid].beats.iter().enumerate() {
            if let Some(mu) = &p.beats[bid].music {
                cues.entry(mu.cue.clone())
                    .and_modify(|e| e.1 = (zi, bi))
                    .or_insert(((zi, bi), (zi, bi), mu.start.unwrap_or(Tick::ZERO)));
            }
        }
    }
    let music = cues
        .into_iter()
        .map(|(id, (first, last, start))| {
            let m = &p.media.music[&id];
            MusicInput {
                id,
                first,
                last,
                start,
                beat: m.beat,
                meter: m.meter,
                bars: m.bars,
            }
        })
        .collect();
    SolveInput {
        zones,
        window: p.intent.window(),
        music,
    }
}

fn t(x: Tick) -> Value {
    json!(x.flicks())
}

/// 给人读的时长：四舍五入到毫秒（报告里的说明文字用；数值字段仍是精确的 flicks）。
fn human(x: Tick) -> String {
    let f = i128::from(FLICKS_PER_SECOND);
    let v = i128::from(x.flicks());
    let ms = (v.abs() * 1000 + f / 2) / f;
    let sign = if v < 0 { "-" } else { "" };
    let (s, rest) = (ms / 1000, ms % 1000);
    if rest == 0 {
        return format!("{sign}{s}s");
    }
    let frac = format!("{rest:03}");
    format!("{sign}{s}.{}s", frac.trim_end_matches('0'))
}

fn mul_div(a: Tick, num: Tick, den: Tick) -> Tick {
    if den.flicks() <= 0 {
        return a;
    }
    let v = i128::from(a.flicks()) * i128::from(num.flicks()) / i128::from(den.flicks());
    Tick(i64::try_from(v).unwrap_or(i64::MAX))
}

fn dist(a: Tick, b: Tick) -> Tick {
    if a > b {
        a - b
    } else {
        b - a
    }
}

/// 时间线上的一个片段（补丁在它上面应用）。
#[derive(Clone, Debug)]
struct Clip {
    id: String,
    origin: BeatId,
    track: &'static str,
    src: String,
    shot: Option<ShotId>,
    /// 静帧图片（U24，D92）：与 `shot` 二选一（旁白片段两者都无）。
    image: Option<ImageId>,
    /// 素材文件里的入点
    src_in: Tick,
    src_len: Tick,
    rec_in: Tick,
    rec_len: Tick,
    attrs: BTreeMap<String, String>,
    patches: Vec<String>,
    /// 画面的角色（规则按它匹配）；旁白和冻结段的片段为空
    role: Option<Role>,
    /// 来自冻结段：补丁和规则都不碰
    frozen: bool,
    /// 改动过这个片段的规则
    rules: Vec<String>,
}

impl Clip {
    fn rec_out(&self) -> Tick {
        self.rec_in + self.rec_len
    }

    /// 素材时间 → 时间线位置；不在已用范围内时返回 None。
    fn src_to_rec(&self, src_t: Tick) -> Option<Tick> {
        if src_t < self.src_in || src_t > self.src_in + self.src_len {
            return None;
        }
        Some(self.rec_in + mul_div(src_t - self.src_in, self.rec_len, self.src_len))
    }

    fn to_json(&self) -> Value {
        let mut v = json!({
            "id": self.id,
            "origin": self.origin.as_str(),
            "src": self.src,
            "src_in": t(self.src_in),
            "src_out": t(self.src_in + self.src_len),
            "rec_in": t(self.rec_in),
            "rec_out": t(self.rec_out()),
            "speed_ppm": core_solver::speed_ppm(self.src_len, self.rec_len),
        });
        if let Some(m) = v.as_object_mut() {
            if !self.attrs.is_empty() {
                m.insert("attrs".to_string(), json!(self.attrs));
            }
            if !self.patches.is_empty() {
                m.insert("patches".to_string(), json!(self.patches));
            }
            if !self.rules.is_empty() {
                m.insert("rules".to_string(), json!(self.rules));
            }
        }
        v
    }
}

/// 一次素材使用：（素材文件, 入点, 出点, 片段 ID）
pub type SourceUse = (String, Tick, Tick, String);

/// 找出同一素材文件里被重复使用的区间。结果与输入顺序无关。
pub fn find_source_reuse(uses: &[SourceUse]) -> Vec<Value> {
    let mut sorted: Vec<&SourceUse> = uses.iter().collect();
    sorted.sort();
    let mut out = Vec::new();
    // 同一素材里，目前出点最靠后的那段
    let mut reach: Option<&SourceUse> = None;
    for cur in sorted {
        if let Some(r) = reach {
            if r.0 == cur.0 && cur.1 < r.2 {
                out.push(json!({
                    "code": "source_reuse",
                    "src": cur.0,
                    "clips": [r.3, cur.3],
                    "overlap": t(r.2.min(cur.2) - cur.1),
                }));
            }
        }
        let advance = match reach {
            Some(r) => r.0 != cur.0 || cur.2 > r.2,
            None => true,
        };
        if advance {
            reach = Some(cur);
        }
    }
    out
}

fn all_beats(out: &SolveOutput) -> impl Iterator<Item = &BeatPlacement> {
    out.zones.iter().flat_map(|z| &z.beats)
}

/// 一段音乐在时间线上的位置：从第一个用到它的节拍开始，从素材的 first_bar 起播。
#[derive(Clone, Debug)]
struct MusicPlacement {
    src: String,
    src_in: Tick,
    start: Tick,
    /// 最后一个用到它的节拍的结束点
    span_end: Tick,
    /// 实际播放长度（`fit: bars` 时向下取整到整小节）
    len: Tick,
    beat: Tick,
    meter: u32,
    bars: u32,
    fit: Fit,
    beats: Vec<BeatId>,
    origin: BeatId,
}

impl MusicPlacement {
    fn bar_len(&self) -> Tick {
        Tick(self.beat.flicks() * i64::from(self.meter))
    }

    fn bar_pos(&self, b: &BarRef) -> Tick {
        let idx = i64::from(b.bar - 1) * i64::from(self.meter) + i64::from(b.beat - 1);
        self.start + Tick(self.beat.flicks() * idx)
    }
}

/// 冻结段里各节拍的起止（节拍 ID，起点，终点），供音乐排布用。
///
/// 快照片段按 origin 分组取起止：画面一般盖满整个节拍（含停顿），起止本来就准；
/// 段内最后一个节拍的终点补到段落 dur（纯旁白的节拍尾部会差一个停顿，
/// 只影响音乐跨度的尾巴，可接受）。
fn frozen_beat_spans(p: &Project, out: &SolveOutput) -> Vec<(BeatId, Tick, Tick)> {
    let mut spans = Vec::new();
    for z in out.zones.iter().filter(|z| z.frozen) {
        let Some(f) = p.frozen.get(&z.id) else {
            continue;
        };
        let mut by_beat: BTreeMap<&BeatId, (Tick, Tick)> = BTreeMap::new();
        for fc in &f.clips {
            let e = by_beat.entry(&fc.origin).or_insert((fc.rec_in, fc.rec_out));
            e.0 = e.0.min(fc.rec_in);
            e.1 = e.1.max(fc.rec_out);
        }
        let last_end = by_beat.values().map(|v| v.1).max().unwrap_or(Tick::ZERO);
        for (bid, (start, end)) in by_beat {
            let end = if end == last_end { f.dur } else { end };
            spans.push((bid.clone(), z.start + start, z.start + end));
        }
    }
    spans
}

fn place_music(
    p: &Project,
    out: &SolveOutput,
    frozen_beats: &[(BeatId, Tick, Tick)],
    warnings: &mut Vec<Value>,
) -> BTreeMap<MusicId, MusicPlacement> {
    let mut placed: BTreeMap<MusicId, MusicPlacement> = BTreeMap::new();
    // 求解出的节拍 + 冻结段里的节拍（按起点排序）；冻结段不参与求解，
    // 但挂在它里面的音乐不能跟着丢（冻结前就在播的音乐要继续播）。
    let mut beats: Vec<(BeatId, Tick, Tick)> = all_beats(out)
        .map(|pl| (pl.id.clone(), pl.start, pl.start + pl.dur))
        .collect();
    beats.extend_from_slice(frozen_beats);
    beats.sort_by_key(|(_, start, _)| *start);
    for (id, start, end) in beats {
        let Some(mu) = &p.beats[&id].music else {
            continue;
        };
        if let Some(m) = placed.get_mut(&mu.cue) {
            m.span_end = end;
            m.beats.push(id.clone());
            if mu.start.is_some() {
                warnings.push(json!({
                    "code": "music_start_ignored",
                    "beat": id.as_str(),
                    "cue": mu.cue.as_str(),
                }));
            }
            continue;
        }
        let music = &p.media.music[&mu.cue];
        placed.insert(
            mu.cue.clone(),
            MusicPlacement {
                src: music.src.clone(),
                src_in: music.first_bar,
                start: start + mu.start.unwrap_or(Tick::ZERO),
                span_end: end,
                len: Tick::ZERO,
                beat: music.beat,
                meter: music.meter,
                bars: music.bars,
                fit: mu.fit,
                beats: vec![id.clone()],
                origin: id.clone(),
            },
        );
    }
    for (cue, m) in &mut placed {
        let avail = if m.span_end > m.start {
            m.span_end - m.start
        } else {
            Tick::ZERO
        };
        let bar = m.bar_len();
        let mut len = if m.fit == Fit::Bars && bar > Tick::ZERO {
            Tick(avail.flicks() / bar.flicks() * bar.flicks())
        } else {
            avail
        };
        let max = Tick(bar.flicks() * i64::from(m.bars));
        if len > max {
            len = max;
        }
        m.len = len;
        if len == Tick::ZERO {
            warnings.push(json!({"code": "music_too_short", "cue": cue.as_str()}));
        }
    }
    placed
}

fn anchor_text(a: &Anchor) -> String {
    match a {
        Anchor::Word(w) => w.to_string(),
        Anchor::Event(e) => e.to_string(),
        Anchor::Bar(b) => format!("bar:{}.{}.b{}", b.music, b.bar, b.beat),
        Anchor::Mark(m) => m.to_string(),
        Anchor::Offset(s, off) => format!("{s}@{}", format_duration(*off)),
    }
}

/// 分档键里第 1 名比第 2 名高的那一档，用人话说出来（进 replace_needed 的 note）。
fn grade_gap_text(k1: &RankKey, k2: &RankKey) -> String {
    if k1.0 != k2.0 {
        return "时长档更高".to_string();
    }
    if k1.1 != k2.1 {
        return "角色更匹配".to_string();
    }
    if k1.2 != k2.2 {
        return "没有复用（更新鲜）".to_string();
    }
    if k1.3 != k2.3 {
        return format!("语义更相似（{} 处相同 vs {} 处）", k1.3 .0, k2.3 .0);
    }
    "只差 ID 排序".to_string()
}

/// 失锚词锚点的候选新锚点（T0-03）：语义相近优先。
///
/// 排序原则（原则 1：剪辑是按意图做选择排序变换——候选按“离原锚点多近”排；
/// 原则 7：可预测——规则固定，只看位置关系，不猜语义）：
/// 1. 同一句旁白里离丢失词最近的词（词序号差最小，近的在前）；
/// 2. 同一段落里其他旁白句的词（按节拍顺序，词序号就近）；
/// 3. 其他段落的第一句第一个词（最远，只作“无关”对照）。
///
/// 最多 3 个。原锚点不是词锚点、或一句旁白都没有时返回空。
fn word_anchor_candidates(p: &Project, lost: &WordRef) -> Vec<String> {
    let word_count = |nid: &NarrationId| -> usize {
        p.narration
            .get(nid)
            .map(|n| split_words(&spoken_text(&n.text)).len())
            .unwrap_or(0)
    };
    // 丢失词所在旁白 → 节拍 → 段落
    let (beat, section) = match p.beats.iter().find(|(_, b)| {
        b.voice
            .as_ref()
            .is_some_and(|v| v.narration == lost.narration)
    }) {
        Some((bid, _)) => {
            let sec = p
                .sections
                .iter()
                .find(|(_, s)| s.beats.contains(bid))
                .map(|(sid, _)| sid.clone());
            (bid.clone(), sec)
        }
        None => return Vec::new(),
    };
    let mut out: Vec<String> = Vec::new();
    let push = |out: &mut Vec<String>, nid: &NarrationId, idx: u32| {
        if out.len() < 3 {
            out.push(format!("{nid}.w{idx}"));
        }
    };
    // 1. 同一句：离丢失词最近的词。锚点丢了，说明丢失的词序号已超出当前词数，
    // 最近的就是末尾两个词（词序号差最小，近的在前）。
    let n = word_count(&lost.narration);
    if n >= 1 {
        push(&mut out, &lost.narration, n as u32);
    }
    if n >= 2 {
        push(&mut out, &lost.narration, n as u32 - 1);
    }
    // 2. 同一段落的其他旁白句：按节拍顺序，词序号就近
    if let Some(sec) = &section {
        let mut same_section: Vec<NarrationId> = Vec::new();
        for bid in &p.sections[sec].beats {
            if *bid == beat {
                continue;
            }
            if let Some(v) = p.beats[bid].voice.as_ref() {
                same_section.push(v.narration.clone());
            }
        }
        for nid in same_section {
            if out.len() >= 3 {
                break;
            }
            let m = word_count(&nid);
            if m == 0 {
                continue;
            }
            let idx = lost.index.min(m as u32).max(1);
            push(&mut out, &nid, idx);
        }
    }
    // 3. 其他段落：顺序上最近的另一段的第一句第一个词
    if out.len() < 3 {
        for sid in &p.sequence {
            if Some(sid) == section.as_ref() {
                continue;
            }
            let first = p.sections[sid]
                .beats
                .iter()
                .find_map(|bid| p.beats[bid].voice.as_ref().map(|v| v.narration.clone()));
            if let Some(nid) = first {
                if word_count(&nid) > 0 {
                    push(&mut out, &nid, 1);
                    break;
                }
            }
        }
    }
    out
}

/// 候选排序的分档键（与 `core-collab::read::query` 同款排序，见那里的注释）：
/// （时长档，角色是否错配，是否复用，语义相似数，镜头 ID）。
/// 排序本身没有总分，只有字典序分档（设计 §5.4）。
type RankKey = (u8, bool, bool, std::cmp::Reverse<usize>, ShotId);

/// 画面槽位的候选镜头，按分档键排序（与 `query` 同款，T0-04 的 top-3 从这里来）。
/// `need` 是槽位所需时长（求解报告里的 rec_len）；`beat`/`idx` 是目标槽位。
/// 授权失效的镜头（硬过滤）直接不出现。
fn rank_shots(p: &Project, beat: &BeatId, idx: usize, need: Tick) -> Vec<(RankKey, ShotId)> {
    let cur = &p.beats[beat].visual[idx];
    // 只在 replace_needed 块里调用，那里已跳过图片槽位——cur 必是镜头。
    let cur_desc = &p.media.shots[cur
        .shot
        .as_ref()
        .expect("rank_shots 只处理镜头槽位（图片已跳过）")]
    .desc;
    // 镜头在工程里被当作什么角色用过（没用过的不算不一致）；除目标槽位外
    let mut uses: Vec<(&ShotId, &BeatId)> = Vec::new();
    let mut roles: BTreeMap<&ShotId, Role> = BTreeMap::new();
    for (b, bt) in &p.beats {
        for (i, v) in bt.visual.iter().enumerate() {
            if *b == *beat && i == idx {
                continue;
            }
            if let Some(s) = &v.shot {
                uses.push((s, b));
                roles.insert(s, v.role);
            }
        }
    }
    let mut cands: Vec<(RankKey, ShotId)> = Vec::new();
    for (sid, shot) in &p.media.shots {
        if Some(sid) == cur.shot.as_ref() || shot.authorized == Some(false) {
            continue;
        }
        let dur = shot.duration().0;
        let rank = if dur >= need.0 {
            0u8
        } else if dur * 6 >= need.0 * 5 {
            1
        } else {
            2
        };
        let mut reuse = false;
        for (o, _) in &uses {
            let same = **o == *sid
                || p.media.shots.get(*o).is_some_and(|os| {
                    os.src == shot.src && os.src_in < shot.src_out && shot.src_in < os.src_out
                });
            if same {
                reuse = true;
                break;
            }
        }
        let similar = shot
            .desc
            .iter()
            .filter(|(k, v)| cur_desc.get(*k) == Some(*v))
            .count();
        let role_mismatch = roles.get(sid).is_some_and(|r| *r != cur.role);
        let key = (
            rank,
            role_mismatch,
            reuse,
            std::cmp::Reverse(similar),
            sid.clone(),
        );
        cands.push((key, sid.clone()));
    }
    cands.sort_by(|(ka, _), (kb, _)| ka.cmp(kb));
    cands
}

/// 素材坐标 → 时间线位置。全部基于补丁前的几何，补丁之间互不影响。
struct Resolver<'a> {
    p: &'a Project,
    out: &'a SolveOutput,
    clips: &'a [Clip],
    music: &'a BTreeMap<MusicId, MusicPlacement>,
    /// 冻结快照里的旁白几何：旁白 →（该句旁白在冻结快照里的起点，时长）。
    /// 求解器不输出冻结区的节拍排布，词锚点指到冻结段时靠这张表回落。
    frozen_voice: &'a BTreeMap<NarrationId, (Tick, Tick)>,
}

impl Resolver<'_> {
    /// 同一镜头被多个片段用到时，优先补丁的目标片段，否则取时间线上最早的那个。
    fn shot_pos(&self, shot: &ShotId, src_t: Tick, prefer: &str) -> Option<Tick> {
        let mut found: Vec<(&Clip, Tick)> = self
            .clips
            .iter()
            .filter(|c| c.shot.as_ref() == Some(shot))
            .filter_map(|c| c.src_to_rec(src_t).map(|x| (c, x)))
            .collect();
        if let Some(&(_, x)) = found.iter().find(|(c, _)| c.id == prefer) {
            return Some(x);
        }
        found.sort_by(|a, b| (a.0.rec_in, &a.0.id).cmp(&(b.0.rec_in, &b.0.id)));
        found.first().map(|&(_, x)| x)
    }

    fn resolve(&self, spec: &AnchorSpec, prefer: &str) -> Option<Tick> {
        let at = match &spec.at {
            Anchor::Word(w) => {
                if let Some(pl) = all_beats(self.out).find(|pl| {
                    self.p.beats[&pl.id]
                        .voice
                        .as_ref()
                        .is_some_and(|v| v.narration == w.narration)
                }) {
                    let vp = pl.voice?;
                    let t0 = voice_timing(self.p, &w.narration)
                        .words
                        .into_iter()
                        .find(|x| x.index == w.index)
                        .map(|x| x.t0)?;
                    pl.start + mul_div(t0, vp.len, vp.natural)
                } else {
                    // 冻结段：求解器不输出冻结区的节拍排布，词锚点改查冻结快照的 A1 片段。
                    // 公式与活节拍同构（起点 + 词偏移 × 实际时长 / 原速时长），快照就是冻结时的求解结果。
                    let (start, len) = self.frozen_voice.get(&w.narration)?;
                    let vt = voice_timing(self.p, &w.narration);
                    let t0 = vt
                        .words
                        .into_iter()
                        .find(|x| x.index == w.index)
                        .map(|x| x.t0)?;
                    *start + mul_div(t0, *len, vt.dur)
                }
            }
            Anchor::Event(e) => {
                let ev = self.p.media.events.get(e)?;
                self.shot_pos(&ev.shot, ev.at, prefer)?
            }
            Anchor::Offset(shot, off) => {
                let s = self.p.media.shots.get(shot)?;
                self.shot_pos(shot, s.src_in + *off, prefer)?
            }
            Anchor::Bar(b) => self.music.get(&b.music)?.bar_pos(b),
            Anchor::Mark(m) => {
                let mk = self.p.media.marks.get(m)?;
                self.shot_pos(&mk.shot, mk.at, prefer)?
            }
        };
        Some(at + spec.offset)
    }
}

fn clip_key(beat: &BeatId, slot: Slot) -> String {
    match slot {
        Slot::Voice => format!("{beat}/voice"),
        Slot::Visual(i) => format!("{beat}/visual[{i}]"),
    }
}

fn op_text(patch: &Patch) -> &'static str {
    match patch {
        Patch::CutIn => "cut_in",
        Patch::CutOut => "cut_out",
        Patch::Attrs(_) => "attrs",
    }
}

enum Applied {
    Ok,
    /// 剪切点不在片段内部：（片段入点, 片段出点）
    OutOfRange(Tick, Tick),
}

/// 应用一个补丁。裁头/裁尾时画面帧在时间线上的位置不变。
fn apply_patch(c: &mut Clip, patch: &Patch, at: Tick, id: &str) -> Applied {
    match patch {
        Patch::Attrs(a) => {
            for (k, v) in a {
                c.attrs.insert(k.clone(), v.clone());
            }
        }
        Patch::CutIn | Patch::CutOut => {
            if at <= c.rec_in || at >= c.rec_out() {
                return Applied::OutOfRange(c.rec_in, c.rec_out());
            }
            let keep_head = at - c.rec_in;
            if c.image.is_some() {
                // U24，D92：图片是静帧，窗口恒为整图——只动时间线位置/长度，
                // src_in 恒为 0、src_len = rec_len。
                if *patch == Patch::CutIn {
                    c.rec_in = at;
                    c.rec_len = c.rec_len - keep_head;
                    c.src_len = c.rec_len;
                } else {
                    c.rec_len = keep_head;
                    c.src_len = keep_head;
                }
            } else if *patch == Patch::CutIn {
                let d_src = mul_div(keep_head, c.src_len, c.rec_len);
                c.src_in = c.src_in + d_src;
                c.src_len = c.src_len - d_src;
                c.rec_in = at;
                c.rec_len = c.rec_len - keep_head;
            } else {
                c.src_len = mul_div(keep_head, c.src_len, c.rec_len);
                c.rec_len = keep_head;
            }
        }
    }
    c.patches.push(id.to_string());
    Applied::Ok
}

/// 时间线、补丁、音乐的组装结果。
struct Assembled {
    timeline: Value,
    patches: Value,
    music: Value,
    rules: Value,
    slips: Value,
    conflicts: Vec<Value>,
}

fn static_track(track: &str) -> &'static str {
    match track {
        "A1" => "A1",
        "V1" => "V1",
        _ => "V2",
    }
}

fn role_text(r: Role) -> &'static str {
    match r {
        Role::ARoll => "a-roll",
        Role::BRoll => "b-roll",
    }
}

fn section_of<'a>(p: &'a Project, beat: &BeatId) -> Option<&'a SectionId> {
    p.sequence
        .iter()
        .find(|s| p.sections[*s].beats.contains(beat))
}

fn slot_role(p: &Project, beat: &BeatId, slot: Slot) -> Option<Role> {
    match slot {
        Slot::Visual(i) => p.beats.get(beat)?.visual.get(i).map(|v| v.role),
        Slot::Voice => None,
    }
}

fn rule_matches(scope: &RuleScope, beat: &BeatId, section: Option<&SectionId>, role: Role) -> bool {
    scope.beat.as_ref().is_none_or(|b| b == beat)
        && scope.section.as_ref().is_none_or(|s| Some(s) == section)
        && scope.role.is_none_or(|r| r == role)
}

/// 覆盖这个画面的规则里最具体的那些（具体优先于一般）。
fn covering_rules<'a>(p: &'a Project, beat: &BeatId, role: Role) -> Vec<(&'a RuleId, &'a Rule)> {
    let section = section_of(p, beat);
    let matching: Vec<(&RuleId, &Rule)> = p
        .rules
        .iter()
        .filter(|(_, r)| rule_matches(&r.scope, beat, section, role))
        .collect();
    let top = matching.iter().map(|(_, r)| r.scope.specificity()).max();
    matching
        .into_iter()
        .filter(|(_, r)| Some(r.scope.specificity()) == top)
        .collect()
}

/// 强拍：每小节第 1 拍；偶数拍号时还有中间那一拍（4/4 的第 3 拍）。只算音乐实际播放的范围。
fn strong_beats(m: &MusicPlacement) -> Vec<Tick> {
    let beat = m.beat.flicks();
    if beat <= 0 {
        return Vec::new();
    }
    let meter = i64::from(m.meter);
    let n = m.len.flicks() / beat;
    (0..=n)
        .filter(|&k| k % meter == 0 || (meter % 2 == 0 && k % meter == meter / 2))
        .map(|k| m.start + Tick(k * beat))
        .collect()
}

/// 最近的强拍：（位置, 拍长）。距离相同时取较早的。
fn nearest_strong_beat(x: Tick, music: &BTreeMap<MusicId, MusicPlacement>) -> Option<(Tick, Tick)> {
    music
        .values()
        .flat_map(|m| strong_beats(m).into_iter().map(move |sb| (sb, m.beat)))
        .min_by_key(|(sb, _)| (dist(*sb, x), *sb))
}

fn is_strong_beat(x: Tick, music: &BTreeMap<MusicId, MusicPlacement>, tol: Tick) -> bool {
    nearest_strong_beat(x, music).is_some_and(|(sb, _)| dist(sb, x) <= tol)
}

fn has_cut_patch(p: &Project, c: &Clip) -> bool {
    c.patches.iter().any(|id| {
        OverrideId::parse(id)
            .ok()
            .and_then(|o| p.overrides.get(&o))
            .is_some_and(|o| matches!(o.patch, Patch::CutIn | Patch::CutOut))
    })
}

/// 裁头到 `at`：画面帧在时间线上的位置不变。
fn cut_in(c: &mut Clip, at: Tick) {
    let keep_head = at - c.rec_in;
    if c.image.is_some() {
        // U24，D92：静帧的窗口恒为整图——只动时间线位置/长度。
        c.rec_in = at;
        c.rec_len = c.rec_len - keep_head;
        c.src_len = c.rec_len;
        return;
    }
    let d_src = mul_div(keep_head, c.src_len, c.rec_len);
    c.src_in = c.src_in + d_src;
    c.src_len = c.src_len - d_src;
    c.rec_in = at;
    c.rec_len = c.rec_len - keep_head;
}

/// 执行规则。阶段 0 只有 `cut_on: beat.strong`：入点吸附到最近的强拍，
/// 距离不超过半拍，只向后裁头（不延长片头），且不能露出空白。
fn apply_rules(
    p: &Project,
    clips: &mut [Clip],
    music: &BTreeMap<MusicId, MusicPlacement>,
    tol: Tick,
    conflicts: &mut Vec<Value>,
) -> Value {
    let mut per_rule: BTreeMap<&RuleId, Vec<Value>> =
        p.rules.keys().map(|k| (k, Vec::new())).collect();
    let under: Vec<(Tick, Tick)> = clips
        .iter()
        .filter(|c| c.track == "V1")
        .map(|c| (c.rec_in, c.rec_out()))
        .collect();
    for c in clips.iter_mut() {
        let Some(role) = c.role else {
            continue;
        };
        if c.frozen {
            continue;
        }
        let rid = match covering_rules(p, &c.origin, role).as_slice() {
            [] => continue,
            [(rid, _)] => *rid,
            many => {
                let ids: Vec<&str> = many.iter().map(|(r, _)| r.as_str()).collect();
                conflicts.push(json!({
                    "code": "rule_conflict",
                    "blocking": false,
                    "decidable": "judgment",
                    "assignee": "human",
                    "clip": c.id,
                    "rules": ids,
                    "note": "范围同样具体的规则同时覆盖这个片段：都没有执行",
                }));
                continue;
            }
        };
        let from = c.rec_in;
        let status = if has_cut_patch(p, c) {
            "patched"
        } else {
            match nearest_strong_beat(from, music) {
                None => "no_music",
                Some((sb, beat)) => {
                    let d = dist(sb, from);
                    let covered =
                        c.track == "V2" && under.iter().any(|&(a, b)| a <= from && b >= sb);
                    if d <= tol {
                        "aligned"
                    } else if d > Tick(beat.flicks() / 2) {
                        "no_strong_beat_nearby"
                    } else if sb < from {
                        "needs_head_room"
                    } else if sb >= c.rec_out() {
                        "outside_clip"
                    } else if !covered {
                        "would_expose_gap"
                    } else {
                        cut_in(c, sb);
                        c.rules.push(rid.to_string());
                        "snapped"
                    }
                }
            }
        };
        let mut entry = json!({"clip": c.id, "status": status});
        if status == "snapped" {
            entry["from"] = t(from);
            entry["to"] = t(c.rec_in);
        }
        if let Some(v) = per_rule.get_mut(rid) {
            v.push(entry);
        }
    }
    let mut out = serde_json::Map::new();
    for (rid, r) in &p.rules {
        let scope = json!({
            "section": r.scope.section.as_ref().map(SectionId::as_str),
            "beat": r.scope.beat.as_ref().map(BeatId::as_str),
            "role": r.scope.role.map(role_text),
        });
        out.insert(
            rid.to_string(),
            json!({
                "scope": scope,
                "do": "cut_on: beat.strong",
                "by": r.by,
                "clips": per_rule.remove(rid).unwrap_or_default(),
            }),
        );
    }
    Value::Object(out)
}

fn assemble(p: &Project, out: &SolveOutput, warnings: &mut Vec<Value>) -> Assembled {
    // 1. 求解结果 → 片段
    let mut clips: Vec<Clip> = Vec::new();
    let mut slips = serde_json::Map::new();
    for pl in all_beats(out) {
        let b = &p.beats[&pl.id];
        if let (Some(v), Some(vp)) = (&b.voice, pl.voice) {
            clips.push(Clip {
                id: clip_key(&pl.id, Slot::Voice),
                origin: pl.id.clone(),
                track: "A1",
                src: p.tts[&v.narration].audio.clone(),
                shot: None,
                image: None,
                src_in: Tick::ZERO,
                src_len: vp.natural,
                rec_in: pl.start,
                rec_len: vp.len,
                attrs: BTreeMap::new(),
                patches: Vec::new(),
                role: None,
                frozen: false,
                rules: Vec::new(),
            });
        }
        for (i, (vis, vp)) in b.visual.iter().zip(&pl.visuals).enumerate() {
            // U24，D92：图片分支——src 取图片 src，src_in = 0，src_len = rec_len
            // （窗口恒为整图）；跳过可剪点吸附（无 cut_points）与 shortfall
            // （Still 永不缺；fill() 恒为 Exact）。
            if let Some(img) = &vis.image {
                let src = p.media.images[img].src.clone();
                clips.push(Clip {
                    id: clip_key(&pl.id, Slot::Visual(i)),
                    origin: pl.id.clone(),
                    track: match vis.role {
                        Role::ARoll => "V1",
                        Role::BRoll => "V2",
                    },
                    src,
                    shot: None,
                    image: Some(img.clone()),
                    src_in: Tick::ZERO,
                    src_len: vp.rec_len,
                    rec_in: pl.start + vp.offset,
                    rec_len: vp.rec_len,
                    attrs: BTreeMap::new(),
                    patches: Vec::new(),
                    role: Some(vis.role),
                    frozen: false,
                    rules: Vec::new(),
                });
                continue;
            }
            let shot = &p.media.shots[vis
                .shot
                .as_ref()
                .expect("visual 槽位必有 shot 或 image（load 已校验）")];
            if vp.fill == FillKind::Short {
                warnings.push(json!({
                    "code": "visual_shortfall",
                    "beat": pl.id.as_str(),
                    "shot": vis.shot.as_ref().expect("visual 槽位必有 shot 或 image（load 已校验）").as_str(),
                    "missing": t(vp.missing),
                }));
            }
            // D-8：截取画面时平移素材窗口，让出点落在最近的可剪点上（时间线上的时长和位置不变）
            let mut src_in = shot.src_in;
            if vp.fill == FillKind::Cut {
                let out0 = shot.src_in + vp.src_len;
                let cp = shot
                    .cut_points
                    .iter()
                    .copied()
                    .filter(|&c| c > out0 && c <= shot.src_out)
                    .min();
                if let Some(cp) = cp {
                    src_in = src_in + (cp - out0);
                    slips.insert(
                        clip_key(&pl.id, Slot::Visual(i)),
                        json!({
                            "shot": vis.shot.as_ref().expect("visual 槽位必有 shot 或 image（load 已校验）").as_str(),
                            "cut_point": t(cp),
                            "shift": t(cp - out0),
                            "src_in": [t(shot.src_in), t(src_in)],
                        }),
                    );
                }
            }
            clips.push(Clip {
                id: clip_key(&pl.id, Slot::Visual(i)),
                origin: pl.id.clone(),
                track: match vis.role {
                    Role::ARoll => "V1",
                    Role::BRoll => "V2",
                },
                src: shot.src.clone(),
                shot: vis.shot.clone(),
                image: None,
                src_in,
                src_len: vp.src_len,
                rec_in: pl.start + vp.offset,
                rec_len: vp.rec_len,
                attrs: BTreeMap::new(),
                patches: Vec::new(),
                role: Some(vis.role),
                frozen: false,
                rules: Vec::new(),
            });
        }
    }
    // 冻结段：原样放回，只按段落起点整体平移
    // 画面槽位 → 镜头/图片：冻结快照里不存镜头与图片 id，冻结片段重建时靠这两张
    // 表恢复 shot/image，否则指到冻结段的镜头/事件/标记锚点在 shot_pos 里找不到
    // 片段，会误报 unanchored。图片片段不在 shot_pos 里（图片没有事件/标记）。
    let shot_of_clip: BTreeMap<String, ShotId> = p
        .beats
        .iter()
        .flat_map(|(bid, b)| {
            b.visual.iter().enumerate().filter_map(move |(i, vis)| {
                vis.shot
                    .clone()
                    .map(|s| (clip_key(bid, Slot::Visual(i)), s))
            })
        })
        .collect();
    let image_of_clip: BTreeMap<String, ImageId> = p
        .beats
        .iter()
        .flat_map(|(bid, b)| {
            b.visual.iter().enumerate().filter_map(move |(i, vis)| {
                vis.image
                    .clone()
                    .map(|m| (clip_key(bid, Slot::Visual(i)), m))
            })
        })
        .collect();
    for z in out.zones.iter().filter(|z| z.frozen) {
        let Some(f) = p.frozen.get(&z.id) else {
            continue;
        };
        for fc in &f.clips {
            // U4 ③：冻结段的画面以 frozen JSON 为准；但 content.yaml 里的 visual
            // 引用若在冻结后被改（换了镜头/删了槽位），恢复出的 shot 与快照里的
            // src 就对不上了——画面本身不变（仍按快照输出），只记一条 warning，
            // 不静默（音乐不进 frozen、按 D-10 仍读 live 引用，这里只查 V1/V2）。
            if fc.track == "V1" || fc.track == "V2" {
                // U24，D92：冻结比对按片段类型分流——镜头比 shots src，图片比
                // images src；警告码与视频同一对（frozen_visual_changed/missing）。
                match (shot_of_clip.get(&fc.id), image_of_clip.get(&fc.id)) {
                    (Some(shot), None) => {
                        let src = &p.media.shots[shot].src;
                        if src != &fc.src {
                            warnings.push(json!({
                                "code": "frozen_visual_changed",
                                "clip": fc.id,
                                "shot": shot.as_str(),
                                "message": format!(
                                    "冻结段的画面引用已改动（{} 现在指向 {}，冻结快照里是 {}），画面仍以冻结快照为准",
                                    fc.id, shot.as_str(), fc.src
                                ),
                            }));
                        }
                    }
                    (None, Some(img)) => {
                        let src = &p.media.images[img].src;
                        if src != &fc.src {
                            warnings.push(json!({
                                "code": "frozen_visual_changed",
                                "clip": fc.id,
                                "image": img.as_str(),
                                "message": format!(
                                    "冻结段的画面引用已改动（{} 现在指向 {}，冻结快照里是 {}），画面仍以冻结快照为准",
                                    fc.id, img.as_str(), fc.src
                                ),
                            }));
                        }
                    }
                    (None, None) => {
                        warnings.push(json!({
                            "code": "frozen_visual_missing",
                            "clip": fc.id,
                            "message": format!(
                                "冻结段的画面引用已被删（{} 在 content.yaml 里找不到对应 visual 槽位），画面仍以冻结快照为准",
                                fc.id
                            ),
                        }));
                    }
                    (Some(_), Some(_)) => {
                        // load 已保证一个槽位只有一个主人，到不了；真到了也不静默。
                        warnings.push(json!({
                            "code": "frozen_visual_changed",
                            "clip": fc.id,
                            "message": format!(
                                "冻结段的画面槽位 {} 同时指向镜头与图片（内部错误），画面仍以冻结快照为准",
                                fc.id
                            ),
                        }));
                    }
                }
            }
            clips.push(Clip {
                id: fc.id.clone(),
                origin: fc.origin.clone(),
                track: static_track(&fc.track),
                src: fc.src.clone(),
                shot: shot_of_clip.get(&fc.id).cloned(),
                image: image_of_clip.get(&fc.id).cloned(),
                src_in: fc.src_in,
                src_len: fc.src_out - fc.src_in,
                rec_in: z.start + fc.rec_in,
                rec_len: fc.rec_out - fc.rec_in,
                attrs: fc.attrs.clone(),
                patches: fc.patches.clone(),
                role: None,
                frozen: true,
                rules: fc.rules.clone(),
            });
        }
    }

    // 2. 音乐（冻结段里的节拍也算进去，否则挂在冻结段的音乐会静默丢失）
    let frozen_beats = frozen_beat_spans(p, out);
    let music = place_music(p, out, &frozen_beats, warnings);

    // 3. 解析锚点（补丁前的几何）
    // 冻结段的旁白几何（旁白 → 快照里该句旁白的起点、时长）：求解器不输出
    // 冻结区的节拍排布，词锚点指到冻结段时靠这张表解析；快照里的 A1 片段
    // 就是冻结时的求解结果，起止即旁白的实际起止。
    let mut frozen_voice: BTreeMap<NarrationId, (Tick, Tick)> = BTreeMap::new();
    for z in out.zones.iter().filter(|z| z.frozen) {
        let Some(f) = p.frozen.get(&z.id) else {
            continue;
        };
        for fc in &f.clips {
            if fc.track != "A1" {
                continue;
            }
            let Some(v) = p.beats.get(&fc.origin).and_then(|b| b.voice.as_ref()) else {
                continue;
            };
            frozen_voice.insert(
                v.narration.clone(),
                (z.start + fc.rec_in, fc.rec_out - fc.rec_in),
            );
        }
    }
    type Resolved = (OverrideId, Option<Tick>, Vec<Option<Tick>>);
    let resolved: Vec<Resolved> = {
        let r = Resolver {
            p,
            out,
            clips: &clips,
            music: &music,
            frozen_voice: &frozen_voice,
        };
        p.overrides
            .iter()
            .map(|(id, ov)| {
                let key = clip_key(&ov.beat, ov.slot);
                let alts = ov.alt.iter().map(|a| r.resolve(a, &key)).collect();
                (id.clone(), r.resolve(&ov.anchor, &key), alts)
            })
            .collect()
    };

    // 4. 按补丁 ID 顺序应用
    let half_frame = Tick(p.config.fps.frame().flicks() / 2);
    let mut patches = serde_json::Map::new();
    let mut conflicts = Vec::new();
    // 4a. 授权失效的镜头（硬过滤，设计 §5.3）：在用它的槽位生成 replace_needed，
    // 附 top-3 候选。第 1 名与第 2 名在分档键（时长档、角色、复用、语义相似数）
    // 上不同 = 高出一整档 → decidable: rule；四项全同、只差 ID 排序时 = judgment。
    // 冻结段的片段不能换，不生成（换了会被冻结守卫拒绝）。
    // 用补丁前的几何（rec_len 是求解结果，与 query 的 need 一致）。
    for pl in all_beats(out) {
        let b = &p.beats[&pl.id];
        let frozen = p
            .sections
            .iter()
            .any(|(sid, s)| s.beats.contains(&pl.id) && p.frozen.contains_key(sid));
        if frozen {
            continue;
        }
        for (i, (vis, vp)) in b.visual.iter().zip(&pl.visuals).enumerate() {
            // U24，D92：图片不进 replace_needed——授权失效的图片 load 时已拒绝，
            // 这里只处理镜头。
            if vis.image.is_some() {
                continue;
            }
            let shot = &p.media.shots[vis
                .shot
                .as_ref()
                .expect("visual 槽位必有 shot 或 image（load 已校验）")];
            if shot.authorized != Some(false) {
                continue;
            }
            let slot = format!("{}.visual[{}]", pl.id, i);
            let ranked = rank_shots(p, &pl.id, i, vp.rec_len);
            let top: Vec<&(RankKey, ShotId)> = ranked.iter().take(3).collect();
            let (decidable, assignee, why) = match top.as_slice() {
                [first, second, ..] => {
                    let (k1, _) = first;
                    let (k2, _) = second;
                    if (k1.0, k1.1, k1.2, k1.3) != (k2.0, k2.1, k2.2, k2.3) {
                        (
                            "rule",
                            "any",
                            format!(
                                "第 1 名 {} 比第 2 名 {} 高出一整档：{}",
                                top[0].1,
                                top[1].1,
                                grade_gap_text(k1, k2)
                            ),
                        )
                    } else {
                        (
                            "judgment",
                            "human",
                            format!(
                                "前两名 {}、{} 在同一档（只差 ID 排序），要人判断",
                                top[0].1, top[1].1
                            ),
                        )
                    }
                }
                [only] => ("rule", "any", format!("只有一个候选 {}", only.1)),
                [] => ("judgment", "human", "没有候选镜头，要人处理".to_string()),
            };
            let candidates: Vec<Value> = top
                .iter()
                .map(|(k, sid)| {
                    json!({
                        "shot": sid.as_str(),
                        "rank": k.0,
                        "role_mismatch": k.1,
                        "reuse": k.2,
                        "similar": k.3.0,
                    })
                })
                .collect();
            let options: Vec<Value> = top
                .iter()
                .enumerate()
                .map(|(i, (_, sid))| {
                    json!({
                        "id": option_id(i),
                        "op": "swap",
                        "target": slot,
                        "shot": sid.as_str(),
                    })
                })
                .collect();
            conflicts.push(json!({
                "code": "replace_needed",
                "blocking": true,
                "decidable": decidable,
                "assignee": assignee,
                "beat": pl.id.as_str(),
                "slot": slot,
                "shot": vis.shot.as_ref().expect("visual 槽位必有 shot 或 image（load 已校验）").as_str(),
                "reason": "授权失效",
                "candidates": candidates,
                "options": options,
                "note": format!("镜头 {} 授权失效（硬过滤）：已从候选里去掉。{why}", vis.shot.as_ref().expect("visual 槽位必有 shot 或 image（load 已校验）")),
            }));
        }
    }
    for (id, at, alts) in resolved {
        let ov = &p.overrides[&id];
        let key = clip_key(&ov.beat, ov.slot);
        let anchor = anchor_text(&ov.anchor.at);
        let alt_json: Vec<Value> = ov
            .alt
            .iter()
            .zip(&alts)
            .map(|(spec, a)| {
                let delta = match (at, a) {
                    (Some(x), Some(y)) => t(*y - x),
                    _ => Value::Null,
                };
                json!({
                    "anchor": anchor_text(&spec.at),
                    "offset": t(spec.offset),
                    "at": a.map_or(Value::Null, t),
                    "delta": delta,
                })
            })
            .collect();
        let diverged: Vec<usize> = match at {
            Some(x) => alts
                .iter()
                .enumerate()
                .filter(|(_, a)| a.is_some_and(|y| dist(y, x) >= half_frame))
                .map(|(i, _)| i)
                .collect(),
            None => Vec::new(),
        };
        let coincide = !alts.is_empty() && alts.iter().all(Option::is_some) && diverged.is_empty();

        // 备选锚点分开时：唯一覆盖这个片段的规则可以在补丁已记录的几种解释里选一个
        let mut chosen = at;
        let mut resolved_by: Option<RuleId> = None;
        if !diverged.is_empty() {
            if let Some(role) = slot_role(p, &ov.beat, ov.slot) {
                if let [(rid, _)] = covering_rules(p, &ov.beat, role).as_slice() {
                    let cands = std::iter::once(at).chain(alts.iter().copied()).flatten();
                    for x in cands {
                        if is_strong_beat(x, &music, half_frame) {
                            chosen = Some(x);
                            resolved_by = Some((*rid).clone());
                            break;
                        }
                    }
                }
            }
        }

        let status = match chosen {
            None => {
                let mut conflict = json!({
                    "code": "unanchored",
                    "blocking": false,
                    "decidable": "judgment",
                    "assignee": "human",
                    "override": id.as_str(),
                    "anchor": anchor,
                    "note": "锚点找不到了：补丁没有应用，也没有丢弃",
                });
                // 词锚点失锚：给出候选新锚点（语义相近优先，见 word_anchor_candidates）。
                // 丢弃也列出来，但人的补丁不能由 AI 丢——选了会被规则禁止。
                if let Anchor::Word(w) = &ov.anchor.at {
                    let cands = word_anchor_candidates(p, w);
                    if !cands.is_empty() {
                        let mut options: Vec<Value> = Vec::new();
                        for (i, a) in cands.iter().enumerate() {
                            let mut o = json!({
                                "id": option_id(i),
                                "op": "follow",
                                "anchor": a,
                            });
                            if ov.anchor.offset != Tick::ZERO {
                                o["offset"] = json!(format_duration(ov.anchor.offset));
                            }
                            options.push(o);
                        }
                        options.push(json!({
                            "id": option_id(cands.len()),
                            "op": "remove",
                            "target": id.as_str(),
                        }));
                        conflict["options"] = Value::Array(options);
                        conflict["note"] = json!(
                            "锚点找不到了：补丁没有应用，也没有丢弃。\
                             候选新锚点按离原锚点远近排；丢弃只能由人做"
                        );
                    }
                }
                conflicts.push(conflict);
                "unanchored"
            }
            Some(x) => match clips.iter_mut().find(|c| c.id == key) {
                None => "unanchored",
                Some(c) => {
                    if c.frozen {
                        "frozen"
                    } else {
                        match apply_patch(c, &ov.patch, x, id.as_str()) {
                            Applied::Ok => "applied",
                            Applied::OutOfRange(a, b) => {
                                conflicts.push(json!({
                                    "code": "patch_out_of_range",
                                    "blocking": false,
                                    "decidable": "judgment",
                                    "assignee": "human",
                                    "override": id.as_str(),
                                    "at": t(x),
                                    "clip": {"rec_in": t(a), "rec_out": t(b)},
                                    "note": "剪切点不在片段内部：补丁没有应用",
                                }));
                                "out_of_range"
                            }
                        }
                    }
                }
            },
        };

        if !diverged.is_empty() && resolved_by.is_none() {
            let mut options = vec![json!({"id": "A", "op": "follow", "anchor": anchor})];
            for (n, &i) in diverged.iter().enumerate() {
                options.push(json!({
                    "id": option_id(n + 1),
                    "op": "follow",
                    "anchor": anchor_text(&ov.alt[i].at),
                }));
            }
            conflicts.push(json!({
                "code": "anchor_diverged",
                "blocking": false,
                "decidable": "judgment",
                "assignee": "human",
                "override": id.as_str(),
                "kept": "A",
                "alt": alt_json,
                "options": options,
                "note": "两种解释已经分开：先按主锚点保留，等人决定",
            }));
        }

        patches.insert(
            id.to_string(),
            json!({
                "target": ov.target,
                "op": op_text(&ov.patch),
                "by": ov.by,
                "anchor": anchor,
                "offset": t(ov.anchor.offset),
                "at": at.map_or(Value::Null, t),
                "applied_at": chosen.map_or(Value::Null, t),
                "resolved_by": resolved_by.as_ref().map_or(Value::Null, |r| json!(r.as_str())),
                "status": status,
                "alt": alt_json,
                "alt_coincide": coincide,
            }),
        );
    }

    // 4b. 规则：补丁之后执行；不碰挂了剪切补丁的片段和冻结段
    let rules = apply_rules(p, &mut clips, &music, half_frame, &mut conflicts);

    // 5. 全局检查：素材重复使用（补丁之后）
    let uses: Vec<SourceUse> = clips
        .iter()
        .filter(|c| c.track.starts_with('V'))
        .map(|c| (c.src.clone(), c.src_in, c.src_in + c.src_len, c.id.clone()))
        .collect();
    warnings.extend(find_source_reuse(&uses));

    // 6. 输出
    let mut ordered: Vec<&Clip> = clips.iter().collect();
    ordered.sort_by(|a, b| (a.track, a.rec_in, &a.id).cmp(&(b.track, b.rec_in, &b.id)));
    let mut tracks: BTreeMap<&'static str, Vec<Value>> = BTreeMap::new();
    for c in ordered {
        tracks.entry(c.track).or_default().push(c.to_json());
    }
    let mut music_report = serde_json::Map::new();
    for (cue, m) in &music {
        if m.len > Tick::ZERO {
            tracks.entry("A2").or_default().push(json!({
                "id": format!("music/{cue}"),
                "origin": m.origin.as_str(),
                "src": m.src,
                "src_in": t(m.src_in),
                "src_out": t(m.src_in + m.len),
                "rec_in": t(m.start),
                "rec_out": t(m.start + m.len),
                "speed_ppm": UNIT_SPEED,
            }));
        }
        let bar = m.bar_len();
        let bars_used = if bar > Tick::ZERO {
            m.len.flicks() / bar.flicks()
        } else {
            0
        };
        let beats: Vec<&str> = m.beats.iter().map(BeatId::as_str).collect();
        music_report.insert(
            cue.to_string(),
            json!({
                "start": t(m.start),
                "end": t(m.start + m.len),
                "span_end": t(m.span_end),
                "bars_used": bars_used,
                "tail_gap": t(m.span_end - (m.start + m.len)),
                "beats": beats,
            }),
        );
    }
    let timeline = json!({
        "format": 1,
        "unit": "flicks",
        "solver": out.version,
        "fps": {"num": p.config.fps.num(), "den": p.config.fps.den()},
        "duration": t(out.total),
        "tracks": tracks,
    });
    Assembled {
        timeline,
        patches: Value::Object(patches),
        music: Value::Object(music_report),
        rules,
        slips: Value::Object(slips),
        conflicts,
    }
}

/// 千分比，向零取整。
fn permille(part: Tick, whole: Tick) -> i64 {
    if whole.flicks() <= 0 {
        return 0;
    }
    let v = i128::from(part.flicks()) * 1000 / i128::from(whole.flicks());
    i64::try_from(v).unwrap_or(0)
}

fn percent_text(pm: i64) -> String {
    format!("{}.{}%", pm / 10, pm % 10)
}

/// 速度增量（ppm）→ 千分比，四舍五入。
fn ppm_to_permille(delta_ppm: i64) -> i64 {
    (delta_ppm + 500).div_euclid(1000)
}

/// 本节拍里每一项非零代价的原因。
/// 报告里画面槽位的标识：镜头 id 或图片 id（U24，D92）。
fn visual_label(vis: &Visual) -> String {
    match (&vis.shot, &vis.image) {
        (Some(s), _) => s.as_str().to_string(),
        (_, Some(m)) => m.as_str().to_string(),
        _ => "?".to_string(),
    }
}

fn reasons(p: &Project, pl: &BeatPlacement) -> Vec<String> {
    let b = &p.beats[&pl.id];
    let mut out = Vec::new();
    // 停顿的变化分两部分报告：求解（压缩/拉长）和吸附，不重复
    let solved = pl.pause - pl.snap;
    if solved < pl.pause_natural {
        out.push(format!(
            "停顿压缩 {}：{} → {}",
            human(pl.pause_natural - solved),
            human(pl.pause_natural),
            human(solved)
        ));
    }
    if solved > pl.pause_natural {
        out.push(format!(
            "停顿拉长 {}：{} → {}",
            human(solved - pl.pause_natural),
            human(pl.pause_natural),
            human(solved)
        ));
    }
    if pl.snap != Tick::ZERO {
        let sign = if pl.snap > Tick::ZERO { "+" } else { "-" };
        let abs = Tick(pl.snap.flicks().abs());
        out.push(format!("切点吸附到拍子：停顿 {sign}{}", human(abs)));
    }
    if pl.elastic_shrink > Tick::ZERO {
        out.push(format!("画面主体缩短 {}", human(pl.elastic_shrink)));
    }
    if let Some(v) = pl.voice {
        if v.len < v.natural {
            out.push(format!(
                "语速 +{}：旁白 {} → {}（需要重新合成 TTS）",
                percent_text(ppm_to_permille(v.speed_ppm() - UNIT_SPEED)),
                human(v.natural),
                human(v.len)
            ));
        }
    }
    for (i, (vis, vp)) in b.visual.iter().zip(&pl.visuals).enumerate() {
        match vp.fill {
            FillKind::Retime => out.push(format!(
                "visual[{i}] {} 慢放 {}：素材 {} 撑满 {}",
                visual_label(vis),
                percent_text(permille(vp.retime_extra(), vp.src_len)),
                human(vp.src_len),
                human(vp.rec_len)
            )),
            FillKind::Short => out.push(format!(
                "visual[{i}] {} 慢放到上限 {MAX_RETIME_PERCENT}% 仍缺 {}",
                visual_label(vis),
                human(vp.missing)
            )),
            FillKind::Fixed if vp.missing > Tick::ZERO => out.push(format!(
                "visual[{i}] {} 固定长度超出素材 {}",
                visual_label(vis),
                human(vp.missing)
            )),
            FillKind::Exact | FillKind::Cut | FillKind::Fixed => {}
        }
    }
    out
}

/// 代价里不为零的项（以名字为键）。
fn nonzero_terms(c: &Cost) -> Value {
    let mut m = serde_json::Map::new();
    for (k, v) in c.terms() {
        if v != 0 {
            m.insert(k.to_string(), json!(v));
        }
    }
    Value::Object(m)
}

fn beat_report(p: &Project, zone: &ZonePlacement, pl: &BeatPlacement) -> Value {
    let visuals: Vec<Value> = pl
        .visuals
        .iter()
        .enumerate()
        .map(|(i, v)| {
            json!({
                "index": i,
                "fill": v.fill.as_str(),
                "offset": t(v.offset),
                "src_len": t(v.src_len),
                "rec_len": t(v.rec_len),
                "missing": t(v.missing),
            })
        })
        .collect();
    let voice = pl.voice.map_or(
        Value::Null,
        |v| json!({"natural": t(v.natural), "len": t(v.len), "speed_ppm": v.speed_ppm()}),
    );
    json!({
        // 相对所在段落的起点：段落整体平移时，节拍报告不变
        "offset": t(pl.start - zone.start),
        "dur": t(pl.dur),
        "body": t(pl.body),
        "pause": t(pl.pause),
        "voice": voice,
        "visuals": visuals,
        "cost": nonzero_terms(&pl.cost),
        "reasons": reasons(p, pl),
        "snap": t(pl.snap),
    })
}

fn section_report(z: &ZonePlacement) -> Value {
    let (kind, budget, over) = match z.budget {
        Some(b) => ("declared", t(b), t(z.over)),
        None => ("derived", Value::Null, Value::Null),
    };
    let borrowed: Vec<Value> = z
        .borrowed
        .iter()
        .map(|(s, a)| json!({"from": s.as_str(), "amount": t(*a)}))
        .collect();
    let lent: Vec<Value> = z
        .lent
        .iter()
        .map(|(s, a)| json!({"to": s.as_str(), "amount": t(*a)}))
        .collect();
    let beats: Vec<&str> = z.beats.iter().map(|b| b.id.as_str()).collect();
    json!({
        "start": t(z.start),
        "dur": t(z.dur),
        "natural": t(z.natural),
        "budget": budget,
        "budget_kind": kind,
        "over": over,
        "borrowed": borrowed,
        "lent": lent,
        "l4_absorbed": z.l4,
        "frozen": z.frozen,
        "beats": beats,
    })
}

/// 冲突选项。代价从低到高：改意思（4）< 改意图（3）< 动人工锁定（2）。
struct Opt {
    op: &'static str,
    target: String,
    term: &'static str,
    /// remove / unlock：能省下的时长；relax：需要放宽的时长；set：设成的值
    amount: Tick,
    /// 句子所在段落是开场或结尾：代价仍是第 4 项，但推荐顺序排在放宽 L4 之后
    protected_role: Option<String>,
}

impl Opt {
    fn new(op: &'static str, target: String, term: &'static str, amount: Tick) -> Opt {
        Opt {
            op,
            target,
            term,
            amount,
            protected_role: None,
        }
    }
}

/// 推荐顺序：删句 < 放宽 L4 < 删开场/结尾的句子 < 动人工锁定。
fn option_rank(o: &Opt) -> u8 {
    match (o.term, &o.protected_role) {
        ("meaning", None) => 0,
        ("intent", _) => 1,
        ("meaning", Some(_)) => 2,
        _ => 3,
    }
}

fn option_id(i: usize) -> String {
    u8::try_from(i)
        .ok()
        .and_then(|n| b'A'.checked_add(n))
        .map_or('?', char::from)
        .to_string()
}

fn finish_options(mut opts: Vec<Opt>) -> (Vec<Value>, Value) {
    opts.sort_by_key(|o| (option_rank(o), o.amount, o.target.clone()));
    let values: Vec<Value> = opts
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let mut v = json!({"id": option_id(i), "op": o.op, "target": o.target, "term": o.term, "amount": t(o.amount)});
            if let (Some(role), Some(m)) = (&o.protected_role, v.as_object_mut()) {
                m.insert("protected_role".to_string(), json!(role));
            }
            v
        })
        .collect();
    let recommend = values.first().map_or(Value::Null, |v| v["id"].clone());
    (values, recommend)
}

fn part_target(p: &Project, e: &core_solver::MinElement) -> String {
    let Some(beat) = &e.beat else {
        return format!("frozen:{}", e.zone);
    };
    match e.part {
        Part::Frozen => format!("frozen:{}", e.zone),
        Part::Voice => p.beats[beat]
            .voice
            .as_ref()
            .map_or_else(|| format!("{beat}.voice"), |v| v.narration.to_string()),
        Part::Visual(i) => format!("{beat}.visual[{i}]"),
        Part::Elastic => format!("{beat}.visual"),
        Part::Pause => format!("{beat}.pause"),
    }
}

fn hard_conflicts(out: &SolveOutput) -> Vec<Value> {
    out.hard
        .iter()
        .map(|h| {
            let target = format!("{}.visual[{}]", h.beat, h.visual);
            let (options, recommend) = finish_options(vec![
                Opt::new("set", format!("{target}.len"), "human_lock", h.have),
                Opt::new("unlock", target.clone(), "human_lock", h.len - h.have),
            ]);
            json!({
                    "code": "fixed_exceeds_source",
            "blocking": true,
                    "term": "hard",
                    "target": target,
                    "len": t(h.len),
                    "have": t(h.have),
                    "missing": t(h.len - h.have),
                    "options": options,
                    "recommend": recommend,
                })
        })
        .collect()
}

/// 全片超出 L4 上限：给出最小冲突集和可选方案。含 must 词的句子永远不会作为删除选项。
fn intent_conflict(p: &Project, input: &SolveInput, out: &SolveOutput) -> Option<Value> {
    if out.intent_over <= Tick::ZERO {
        return None;
    }
    let over = out.intent_over;
    let (_, max) = p.intent.window();

    // 最小冲突集：按最短长度从大到小累加，刚好超过上限为止（人数最少的冲突集）
    let mut elems = min_elements(input);
    elems.sort_by_key(|e| {
        (
            std::cmp::Reverse(e.min),
            e.zone.clone(),
            e.beat.clone(),
            e.part,
        )
    });
    let mut set = vec![json!({"target": "intent.duration.max", "value": t(max)})];
    let mut acc = Tick::ZERO;
    for e in &elems {
        acc = acc + e.min;
        set.push(json!({"target": part_target(p, e), "min": t(e.min)}));
        if acc > max {
            break;
        }
    }

    let must: BTreeSet<NarrationId> = p.intent.must.iter().map(|r| r.narration.clone()).collect();
    let mut opts = Vec::new();
    for z in &input.zones {
        // 冻结段归 L1：不能删它里面的句子，只能请人解冻
        if let Some(d) = z.frozen {
            let unfrozen = z
                .beats
                .iter()
                .fold(Tick::ZERO, |acc, b| acc + body_min(b) + b.pause.min);
            if d > unfrozen && d - unfrozen >= over {
                opts.push(Opt::new(
                    "unfreeze",
                    z.id.to_string(),
                    "human_lock",
                    d - unfrozen,
                ));
            }
            continue;
        }
        let role = &p.sections[&z.id].role;
        let protected = PROTECTED_ROLES.contains(&role.as_str());
        for b in &z.beats {
            if let Some(v) = &p.beats[&b.id].voice {
                if !must.contains(&v.narration) {
                    let without = BeatInput {
                        voice: None,
                        ..b.clone()
                    };
                    let saves = body_min(b) - body_min(&without);
                    if saves >= over {
                        let mut o = Opt::new("remove", v.narration.to_string(), "meaning", saves);
                        if protected {
                            o.protected_role = Some(role.clone());
                        }
                        opts.push(o);
                    }
                }
            }
            for (i, vi) in b.visuals.iter().enumerate() {
                if matches!(vi.kind, VisualKind::Fixed(_)) {
                    let mut unlocked = b.clone();
                    unlocked.visuals[i].kind = VisualKind::Elastic;
                    let saves = body_min(b) - body_min(&unlocked);
                    if saves >= over {
                        opts.push(Opt::new(
                            "unlock",
                            format!("{}.visual[{i}]", b.id),
                            "human_lock",
                            saves,
                        ));
                    }
                }
            }
        }
    }
    opts.push(Opt::new(
        "relax",
        "intent.duration".to_string(),
        "intent",
        over,
    ));
    let (options, recommend) = finish_options(opts);
    Some(json!({
        "code": "intent_over",
        "blocking": true,
        "term": "intent",
        "over": t(over),
        "min_conflict_set": set,
        "options": options,
        "recommend": recommend,
    }))
}

/// 全片短于 L4 下限：拉伸用尽后仍不够。
fn under_conflict(input: &SolveInput, out: &SolveOutput) -> Option<Value> {
    if out.intent_under <= Tick::ZERO {
        return None;
    }
    let under = out.intent_under;
    let (options, recommend) = finish_options(vec![
        Opt::new("add", "content".to_string(), "meaning", under),
        Opt::new("relax", "intent.duration".to_string(), "intent", under),
    ]);
    Some(json!({
        "code": "intent_under",
        "blocking": true,
        "term": "intent",
        "under": t(under),
        "max_total": t(max_total(input)),
        "note": "语速不放慢；停顿和画面已拉到上限",
        "options": options,
        "recommend": recommend,
    }))
}

/// 区结果的指纹：段落报告（去掉绝对起点）+ 节拍报告。
/// 区的最终片段（补丁和规则之后），时间相对段落起点。音乐跨段落，不算在内。
fn zone_clips(p: &Project, z: &ZonePlacement, timeline: &Value) -> Vec<Value> {
    let Some(sec) = p.sections.get(&z.id) else {
        return Vec::new();
    };
    let beats: BTreeSet<&str> = sec.beats.iter().map(BeatId::as_str).collect();
    let mut out = Vec::new();
    if let Some(tracks) = timeline["tracks"].as_object() {
        for (track, list) in tracks {
            if track == "A2" {
                continue;
            }
            for c in list.as_array().into_iter().flatten() {
                if !c["origin"].as_str().is_some_and(|o| beats.contains(o)) {
                    continue;
                }
                let mut c = c.clone();
                for k in ["rec_in", "rec_out"] {
                    let v = c[k].as_i64().unwrap_or(0) - z.start.flicks();
                    c[k] = json!(v);
                }
                c["track"] = json!(track);
                out.push(c);
            }
        }
    }
    out
}

/// 区结果的指纹：段落报告（去掉绝对起点）+ 节拍报告 + 最终片段。
fn zone_hash(sec: &Value, beats: Vec<Value>, clips: Vec<Value>) -> String {
    let mut s = sec.clone();
    if let Some(m) = s.as_object_mut() {
        m.remove("start");
    }
    let v = json!({"section": s, "beats": beats, "clips": clips});
    let bytes = canon::to_bytes(&v).unwrap_or_default();
    format!("{:016x}", canon::fnv1a64(&bytes))
}

fn parse_build(out: &BuildOutput, name: &str) -> Result<Value, CompileError> {
    let bytes = out
        .files
        .get(name)
        .ok_or_else(|| CompileError::Internal(format!("编译没有产出 {name}")))?;
    serde_json::from_slice(bytes).map_err(|e| CompileError::Internal(e.to_string()))
}

/// `clip freeze`：把段落当前的片段存成 `frozen/<段落>.json`（时间相对段落起点）。
pub fn freeze(src: &SourceSet, section: &str) -> Result<(String, Vec<u8>), CompileError> {
    let p = load(src)?;
    let sid = SectionId::parse(section).map_err(|e| CompileError::Usage(e.to_string()))?;
    let sec = p
        .sections
        .get(&sid)
        .ok_or_else(|| CompileError::Usage(format!("段落 {sid} 不存在")))?;
    let out = compile(src)?;
    let report = parse_build(&out, REPORT)?;
    let timeline = parse_build(&out, TIMELINE)?;
    let info = &report["sections"][sid.as_str()];
    let (Some(start), Some(dur)) = (info["start"].as_i64(), info["dur"].as_i64()) else {
        return Err(CompileError::Internal(format!(
            "报告里没有 {sid} 的起点和时长"
        )));
    };
    let beats: BTreeSet<&str> = sec.beats.iter().map(BeatId::as_str).collect();
    let mut clips = Vec::new();
    if let Some(tracks) = timeline["tracks"].as_object() {
        for (track, list) in tracks {
            // 音乐跨段落，不随段落冻结
            if !["A1", "V1", "V2"].contains(&track.as_str()) {
                continue;
            }
            for c in list.as_array().into_iter().flatten() {
                if !c["origin"].as_str().is_some_and(|o| beats.contains(o)) {
                    continue;
                }
                let mut c = c.clone();
                for k in ["rec_in", "rec_out"] {
                    let v = c[k].as_i64().unwrap_or(0) - start;
                    c[k] = json!(v);
                }
                c["track"] = json!(track);
                clips.push(c);
            }
        }
    }
    let v = json!({
        "format": 1,
        "section": sid.as_str(),
        "solver": report["solver"],
        "dur": dur,
        "clips": clips,
    });
    let bytes = canon::to_bytes(&v).map_err(|e| CompileError::Internal(e.to_string()))?;
    Ok((format!("frozen/{sid}.json"), bytes))
}

/// `clip lock accept`：用当前结果生成求解器版本锁。
pub fn lock_file(src: &SourceSet) -> Result<Vec<u8>, CompileError> {
    let out = compile(src)?;
    let report = parse_build(&out, REPORT)?;
    let mut zones = serde_json::Map::new();
    if let Some(secs) = report["sections"].as_object() {
        for (k, v) in secs {
            zones.insert(k.clone(), v["hash"].clone());
        }
    }
    let v = json!({"format": 1, "solver": core_solver::SOLVER_VERSION, "zones": zones});
    canon::to_bytes(&v).map_err(|e| CompileError::Internal(e.to_string()))
}

fn report(
    p: &Project,
    input: &SolveInput,
    out: &SolveOutput,
    status: Status,
    warnings: Vec<Value>,
    asm: &Assembled,
) -> Value {
    let (lo, hi) = p.intent.window();

    let mut sections = serde_json::Map::new();
    let mut beats = serde_json::Map::new();
    let mut resynth = Vec::new();
    let mut hashes: BTreeMap<SectionId, String> = BTreeMap::new();
    for z in &out.zones {
        let mut sec = section_report(z);
        // 段落最短时长：各节拍主体下限 + 停顿下限之和（冻结段就是它现在的长度）。
        // 预算条的下限就卡在这里，再小求解器也做不到。
        let min = if z.frozen {
            z.dur
        } else {
            input
                .zones
                .iter()
                .find(|iz| iz.id == z.id)
                .map(|iz| {
                    iz.beats
                        .iter()
                        .fold(Tick::ZERO, |acc, b| acc + body_min(b) + b.pause.min)
                })
                .unwrap_or(z.natural)
        };
        if let Some(m) = sec.as_object_mut() {
            m.insert("min".to_string(), json!(t(min)));
        }
        let mut zone_beats = Vec::new();
        for pl in &z.beats {
            let br = beat_report(p, z, pl);
            zone_beats.push(br.clone());
            beats.insert(pl.id.to_string(), br);
            if let (Some(v), Some(vp)) = (&p.beats[&pl.id].voice, pl.voice) {
                if vp.len != vp.natural {
                    resynth.push(
                        json!({"narration": v.narration.as_str(), "speed_ppm": vp.speed_ppm()}),
                    );
                }
                if voice_timing(p, &v.narration).estimated {
                    resynth.push(json!({"narration": v.narration.as_str(), "estimated": true}));
                }
            }
        }
        let hash = zone_hash(&sec, zone_beats, zone_clips(p, z, &asm.timeline));
        if let Some(m) = sec.as_object_mut() {
            m.insert("hash".to_string(), json!(hash));
        }
        // 响度检查：该段内同时有旁白与带电平音乐的节拍，人声-音乐差取最小值
        // （人声按 0dB 计，差值 = 0 - level；原则 3：系统能算的由编译器统一算；
        // 原则 9：检查结果随求解报告落盘、可复现）。
        // 没有这样的节拍时不写该键（不编一个假数）；电平不进区哈希——
        // 改电平不改求解结果（时长/几何），不应触发求解器版本锁的“区变了”。
        let loudness_db = z
            .beats
            .iter()
            .filter_map(|pl| {
                let b = &p.beats[&pl.id];
                match (&b.voice, &b.music) {
                    (Some(_), Some(mu)) => mu.level.map(|l| -l),
                    _ => None,
                }
            })
            .min();
        if let (Some(db), Some(m)) = (loudness_db, sec.as_object_mut()) {
            m.insert("loudness_db".to_string(), json!(db));
        }
        hashes.insert(z.id.clone(), hash);
        sections.insert(z.id.to_string(), sec);
    }

    let cost: Vec<Value> = out
        .cost
        .terms()
        .iter()
        .map(|(k, v)| json!([k, v]))
        .collect();

    let mut conflicts = hard_conflicts(out);
    conflicts.extend(intent_conflict(p, input, out));
    conflicts.extend(under_conflict(input, out));
    conflicts.extend(asm.conflicts.iter().cloned());

    // 求解器版本锁：版本变了才上报；锁文件只由 clip lock accept 更新
    let solver_lock = match &p.solver_lock {
        None => Value::Null,
        Some(l) => {
            let mut changed: BTreeSet<String> = BTreeSet::new();
            for (sid, h) in &hashes {
                if l.zones.get(sid) != Some(h) {
                    changed.insert(sid.to_string());
                }
            }
            for sid in l.zones.keys() {
                if !hashes.contains_key(sid) {
                    changed.insert(sid.to_string());
                }
            }
            let version_matches = l.solver == core_solver::SOLVER_VERSION;
            if !version_matches {
                conflicts.push(json!({
                    "code": "solver_changed",
                    "blocking": false,
                    "decidable": "judgment",
                    "assignee": "human",
                    "from": l.solver,
                    "to": core_solver::SOLVER_VERSION,
                    "zones_changed": changed,
                    "note": "求解器版本变了：列出的区结果和确认时不同。确认后运行 clip lock accept；锁文件不会自动更新",
                }));
            }
            json!({"solver": l.solver, "version_matches": version_matches, "zones_changed": changed})
        }
    };

    // 还没有执行的约束要如实列出，避免“静默忽略”
    let not_applied: Vec<String> = Vec::new();
    let snaps: Vec<Value> = out
        .snaps
        .iter()
        .map(|s| {
            json!({
                "kind": s.kind.as_str(),
                "music": s.music.as_str(),
                "beat": s.beat.as_str(),
                "next": s.next.as_ref().map(SectionId::as_str),
                "from": t(s.from),
                "to": t(s.to),
                "delta": t(s.to - s.from),
                "status": s.status.as_str(),
            })
        })
        .collect();

    let status = match status {
        Status::Ok => "ok",
        Status::Conflict => "conflict",
    };
    let within = out.total >= lo && out.total <= hi;
    json!({
        "format": 1,
        "solver": out.version,
        "project_solver": p.config.solver,
        "status": status,
        "total": t(out.total),
        "intent": {
            "target": t(p.intent.target),
            "min": t(lo),
            "max": t(hi),
            "within": within,
            "over": t(out.intent_over),
            "under": t(out.intent_under),
        },
        "sections": sections,
        "beats": beats,
        "cost": cost,
        "conflicts": conflicts,
        "patches": asm.patches,
        "music": asm.music,
        "rules": asm.rules,
        "slips": asm.slips,
        "snaps": snaps,
        "solver_lock": solver_lock,
        "tts_resynth_needed": resynth,
        "warnings": warnings,
        "not_applied": not_applied,
    })
}

fn rule_status_text(c: &Value, tk: &dyn Fn(&Value) -> String) -> String {
    match c["status"].as_str().unwrap_or("") {
        "aligned" => "已经在强拍上".to_string(),
        "snapped" => format!("入点吸附到强拍：{} → {}", tk(&c["from"]), tk(&c["to"])),
        "patched" => "片段有人工剪切补丁，跳过".to_string(),
        "would_expose_gap" => "吸附会露出空白，跳过".to_string(),
        "needs_head_room" => "最近的强拍在入点之前：不延长片头，跳过".to_string(),
        "outside_clip" => "最近的强拍在片段之外，跳过".to_string(),
        "no_strong_beat_nearby" => "半拍以内没有强拍，跳过".to_string(),
        "no_music" => "没有音乐，跳过".to_string(),
        other => other.to_string(),
    }
}

fn patch_status_text(v: &Value, tk: &dyn Fn(&Value) -> String) -> String {
    let base = match v["status"].as_str().unwrap_or("") {
        "applied" => format!("已应用于 {}", tk(&v["applied_at"])),
        "unanchored" => "锚点找不到，没有应用".to_string(),
        "out_of_range" => "剪切点不在片段内，没有应用".to_string(),
        "frozen" => "目标已冻结，效果在冻结快照里，解冻后恢复".to_string(),
        other => other.to_string(),
    };
    match v["resolved_by"].as_str() {
        Some(r) => format!("{base}（两种解释已分开，由规则 {r} 选定）"),
        None => base,
    }
}

/// `clip explain`：把求解报告整理成人能读的说明。`only` 只展开指定段落。
pub fn explain(r: &Value, only: Option<&str>) -> String {
    let tk = |v: &Value| {
        v.as_i64()
            .map_or_else(|| "-".to_string(), |x| human(Tick(x)))
    };
    let pos = |v: &Value| v.as_i64().is_some_and(|x| x > 0);
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let mut s = String::new();
    let it = &r["intent"];
    s.push_str(&format!(
        "状态：{}　总长 {}（目标 {}，允许 {}–{}）\n",
        r["status"].as_str().unwrap_or("?"),
        tk(&r["total"]),
        tk(&it["target"]),
        tk(&it["min"]),
        tk(&it["max"])
    ));
    if pos(&it["over"]) {
        s.push_str(&format!("  超出 L4 上限 {}\n", tk(&it["over"])));
    }
    if pos(&it["under"]) {
        s.push_str(&format!("  短于 L4 下限 {}\n", tk(&it["under"])));
    }

    let mut secs: Vec<(i64, &String, &Value)> = r["sections"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(k, v)| (v["start"].as_i64().unwrap_or(0), k, v))
                .collect()
        })
        .unwrap_or_default();
    secs.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    for (start, sid, sec) in &secs {
        if only.is_some_and(|o| o != sid.as_str()) {
            continue;
        }
        let end = start + sec["dur"].as_i64().unwrap_or(0);
        s.push_str(&format!(
            "\n{sid}　{}–{}，时长 {}（自然 {}）",
            human(Tick(*start)),
            human(Tick(end)),
            tk(&sec["dur"]),
            tk(&sec["natural"])
        ));
        if sec["budget_kind"].as_str() == Some("declared") {
            s.push_str(&format!("，预算 {}", tk(&sec["budget"])));
            if pos(&sec["over"]) {
                s.push_str(&format!("，超出预算 {}", tk(&sec["over"])));
            }
        } else {
            s.push_str("，预算由求解得出");
        }
        let frozen = sec["frozen"] == json!(true);
        if frozen {
            s.push_str("，已冻结");
        }
        if sec["l4_absorbed"] == json!(true) {
            s.push_str("，参与了全片调整");
        }
        s.push('\n');
        for b in list(&sec["borrowed"]) {
            s.push_str(&format!(
                "  向 {} 借了 {}\n",
                b["from"].as_str().unwrap_or("?"),
                tk(&b["amount"])
            ));
        }
        for b in list(&sec["lent"]) {
            s.push_str(&format!(
                "  借给 {} {}\n",
                b["to"].as_str().unwrap_or("?"),
                tk(&b["amount"])
            ));
        }
        if frozen {
            s.push_str("  冻结段原样输出，不参与求解\n");
            continue;
        }
        for id in list(&sec["beats"]) {
            let Some(id) = id.as_str() else {
                continue;
            };
            let b = &r["beats"][id];
            if b.is_null() {
                continue;
            }
            s.push_str(&format!(
                "  {id}　时长 {}（主体 {} + 停顿 {}）\n",
                tk(&b["dur"]),
                tk(&b["body"]),
                tk(&b["pause"])
            ));
            let reasons = list(&b["reasons"]);
            if reasons.is_empty() {
                s.push_str("    · 无调整\n");
            }
            for x in reasons {
                s.push_str(&format!("    · {}\n", x.as_str().unwrap_or("")));
            }
        }
    }

    let terms: Vec<String> = list(&r["cost"])
        .iter()
        .filter(|x| x[1].as_u64().is_some_and(|v| v > 0))
        .map(|x| {
            let name = x[0].as_str().unwrap_or("?");
            let v = x[1].as_i64().unwrap_or(0);
            let shown = match name {
                "intent" | "declared_budget" | "trim" | "pause" => human(Tick(v)),
                "rate" => format!("+{}（各句合计）", percent_text(ppm_to_permille(v))),
                _ => v.to_string(),
            };
            format!("{name} {shown}")
        })
        .collect();
    if terms.is_empty() {
        s.push_str("\n代价：全部为 0\n");
    } else {
        s.push_str(&format!("\n代价：{}\n", terms.join("，")));
    }

    let conflicts = list(&r["conflicts"]);
    if !conflicts.is_empty() {
        s.push_str("\n需要处理：\n");
    }
    for c in &conflicts {
        let blocking = if c["blocking"] == json!(true) {
            "必须处理"
        } else {
            "可以稍后"
        };
        s.push_str(&format!(
            "  [{}]（{blocking}）",
            c["code"].as_str().unwrap_or("?")
        ));
        for (k, label) in [("over", "超出"), ("under", "差"), ("missing", "缺")] {
            if pos(&c[k]) {
                s.push_str(&format!(" {label} {}", tk(&c[k])));
            }
        }
        if let Some(n) = c["note"].as_str() {
            s.push_str(&format!(" {n}"));
        }
        s.push('\n');
        for o in list(&c["options"]) {
            let id = o["id"].as_str().unwrap_or("?");
            let target = o["target"]
                .as_str()
                .or_else(|| o["anchor"].as_str())
                .unwrap_or("");
            let mut line = format!("    {id}. {} {target}", o["op"].as_str().unwrap_or("?"));
            if o["amount"].is_i64() {
                line.push_str(&format!("（{}）", tk(&o["amount"])));
            }
            if let Some(role) = o["protected_role"].as_str() {
                line.push_str(&format!("［{role} 段］"));
            }
            if c["recommend"].as_str() == Some(id) {
                line.push_str(" ← 推荐");
            }
            s.push_str(&line);
            s.push('\n');
        }
    }

    if let Some(rules) = r["rules"].as_object() {
        if !rules.is_empty() {
            s.push_str("\n规则：\n");
        }
        for (rid, v) in rules {
            for c in list(&v["clips"]) {
                s.push_str(&format!(
                    "  {rid} · {}：{}\n",
                    c["clip"].as_str().unwrap_or("?"),
                    rule_status_text(&c, &tk)
                ));
            }
        }
    }
    let snaps = list(&r["snaps"]);
    if !snaps.is_empty() {
        s.push_str("\n吸附：\n");
    }
    for x in &snaps {
        let what = if x["kind"].as_str() == Some("music_end") {
            format!("{} 片尾 → 小节线", x["music"].as_str().unwrap_or("?"))
        } else {
            format!("切点 {} → 强拍", x["next"].as_str().unwrap_or("?"))
        };
        let st = match x["status"].as_str().unwrap_or("") {
            "snapped" => format!(
                "{} → {}（调 {} 的停顿）",
                tk(&x["from"]),
                tk(&x["to"]),
                x["beat"].as_str().unwrap_or("?")
            ),
            "aligned" => "已经对齐".to_string(),
            "too_far" => format!("差 {}，超过 0.3s，不吸附", tk(&x["delta"])),
            "pause_limit" => "超出停顿的 flex 区间，不吸附".to_string(),
            "visual_limit" => "拉长后画面撑不满，不吸附".to_string(),
            "budget" => "会超出声明预算，不吸附".to_string(),
            "intent" => "会超出 L4 区间，不吸附".to_string(),
            "frozen" => "切点前是冻结段，不吸附".to_string(),
            "conflict" => "全片有必须处理的冲突，先不吸附".to_string(),
            other => other.to_string(),
        };
        s.push_str(&format!("  {what}：{st}\n"));
    }
    if let Some(slips) = r["slips"].as_object() {
        for (clip, v) in slips {
            s.push_str(&format!(
                "  {clip} 素材窗口后移 {}，出点对齐可剪点 {}\n",
                tk(&v["shift"]),
                tk(&v["cut_point"])
            ));
        }
    }
    if let Some(patches) = r["patches"].as_object() {
        if !patches.is_empty() {
            s.push_str("\n补丁：\n");
        }
        for (id, v) in patches {
            s.push_str(&format!(
                "  {id} · {}（{}）：{}\n",
                v["target"].as_str().unwrap_or("?"),
                v["op"].as_str().unwrap_or("?"),
                patch_status_text(v, &tk)
            ));
        }
    }
    let resynth = list(&r["tts_resynth_needed"]);
    if !resynth.is_empty() {
        let items: Vec<String> = resynth
            .iter()
            .map(|x| {
                if x["estimated"].as_bool().unwrap_or(false) {
                    format!(
                        "{}（文本已改，时长为估算，待重合成）",
                        x["narration"].as_str().unwrap_or("?")
                    )
                } else {
                    let ppm = x["speed_ppm"].as_i64().unwrap_or(UNIT_SPEED);
                    format!(
                        "{}（+{}）",
                        x["narration"].as_str().unwrap_or("?"),
                        percent_text(ppm_to_permille(ppm - UNIT_SPEED))
                    )
                }
            })
            .collect();
        s.push_str(&format!("\n需要重新合成 TTS：{}\n", items.join("、")));
    }
    let warnings: Vec<String> = list(&r["warnings"])
        .iter()
        .filter_map(|w| w["code"].as_str().map(str::to_string))
        .collect();
    if !warnings.is_empty() {
        s.push_str(&format!("\n警告：{}\n", warnings.join("、")));
    }
    let todo: Vec<String> = list(&r["not_applied"])
        .iter()
        .filter_map(|w| w.as_str().map(str::to_string))
        .collect();
    if !todo.is_empty() {
        s.push_str(&format!("\n尚未实现：{}\n", todo.join("、")));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(src: &str, a: i64, b: i64, id: &str) -> SourceUse {
        (
            src.to_string(),
            Tick::from_seconds(a),
            Tick::from_seconds(b),
            id.to_string(),
        )
    }

    #[test]
    fn reuse_detected_regardless_of_order() {
        let uses = vec![
            u("b.mp4", 12, 18, "x"),
            u("a.mp4", 0, 3, "p"),
            u("a.mp4", 2, 4, "q"),
            u("b.mp4", 3, 5, "y"),
        ];
        let found = find_source_reuse(&uses);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["clips"], json!(["p", "q"]));
        assert_eq!(found[0]["overlap"], t(Tick::from_seconds(1)));
        let mut reversed = uses.clone();
        reversed.reverse();
        assert_eq!(find_source_reuse(&reversed), found);
    }

    #[test]
    fn adjacent_is_not_reuse() {
        let uses = vec![u("a.mp4", 0, 3, "p"), u("a.mp4", 3, 5, "q")];
        assert!(find_source_reuse(&uses).is_empty());
    }

    #[test]
    fn percent_and_human() {
        let a = Tick::from_seconds(5);
        let b = Tick::from_seconds(6);
        assert_eq!(percent_text(permille(b - a, a)), "20.0%");
        assert_eq!(human(Tick(2_352_000_000)), "3.333s");
        assert_eq!(human(Tick::from_seconds(2)), "2s");
        assert_eq!(human(Tick(282_240_000)), "0.4s");
    }

    #[test]
    fn option_order_and_ids() {
        let mut opening = Opt::new("remove", "n:S1.1".into(), "meaning", Tick(1));
        opening.protected_role = Some("opening".into());
        let (opts, rec) = finish_options(vec![
            Opt::new("relax", "intent.duration".into(), "intent", Tick(5)),
            Opt::new("unlock", "S1.b1.visual[0]".into(), "human_lock", Tick(1)),
            opening,
            Opt::new("remove", "n:S2.2".into(), "meaning", Tick(9)),
        ]);
        let targets: Vec<&str> = opts.iter().map(|o| o["target"].as_str().unwrap()).collect();
        assert_eq!(
            targets,
            vec!["n:S2.2", "intent.duration", "n:S1.1", "S1.b1.visual[0]"]
        );
        assert_eq!(opts[2]["protected_role"], json!("opening"));
        assert!(opts[0].get("protected_role").is_none());
        assert_eq!(opts[0]["id"], json!("A"));
        assert_eq!(rec, json!("A"));
    }

    #[test]
    fn rate_percent_rounds() {
        assert_eq!(percent_text(ppm_to_permille(79_999)), "8.0%");
        assert_eq!(percent_text(ppm_to_permille(80_000)), "8.0%");
        assert_eq!(percent_text(ppm_to_permille(12_449)), "1.2%");
        assert_eq!(percent_text(ppm_to_permille(12_500)), "1.3%");
    }

    fn copy_fixture_dir(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            if e.file_name() == "build" {
                continue;
            }
            let t = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_fixture_dir(&e.path(), &t);
            } else {
                std::fs::copy(e.path(), t).unwrap();
            }
        }
    }

    #[test]
    fn frozen_section_keeps_its_music() {
        // 冻结段里的音乐不能静默丢失：冻结前后，A2 的音乐片段必须一模一样。
        let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../golden/fixtures/min_explainer");
        let dir = std::env::temp_dir().join(format!("clip-frozen-music-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        copy_fixture_dir(&from, &dir);

        let before = compile(&SourceSet::read_dir(&dir).unwrap()).unwrap();
        let timeline_before: Value = serde_json::from_slice(&before.files[TIMELINE]).unwrap();
        let music_before = timeline_before["tracks"]["A2"].clone();
        assert_eq!(music_before.as_array().unwrap().len(), 1);

        let src = SourceSet::read_dir(&dir).unwrap();
        let (name, bytes) = freeze(&src, "S2").unwrap();
        let path = dir.join(&name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &bytes).unwrap();

        let after = compile(&SourceSet::read_dir(&dir).unwrap()).unwrap();
        let timeline_after: Value = serde_json::from_slice(&after.files[TIMELINE]).unwrap();
        assert_eq!(timeline_after["tracks"]["A2"], music_before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn fixture_copy(tag: &str) -> std::path::PathBuf {
        let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../golden/fixtures/min_explainer");
        let dir = std::env::temp_dir().join(format!("clip-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        copy_fixture_dir(&from, &dir);
        dir
    }

    fn freeze_s2(dir: &std::path::Path) {
        let src = SourceSet::read_dir(dir).unwrap();
        let (name, bytes) = freeze(&src, "S2").unwrap();
        let path = dir.join(&name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &bytes).unwrap();
    }

    fn report_of(build: &BuildOutput) -> Value {
        serde_json::from_slice(&build.files[REPORT]).unwrap()
    }

    fn patch_status<'a>(r: &'a Value, id: &str) -> &'a str {
        r["patches"][id]["status"].as_str().unwrap_or("?")
    }

    fn has_unanchored(r: &Value) -> bool {
        r["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["code"] == "unanchored")
    }

    #[test]
    fn frozen_patches_are_not_unanchored() {
        // 冻结 S2 后，挂在它上面的三条补丁（词锚点 ov1、拍子锚点 ov2、镜头偏移 ov3）
        // 不再误报 unanchored：锚点在冻结几何里能解析，状态应为 frozen，效果在快照里。
        let dir = fixture_copy("frozen-patches");
        let before = report_of(&compile(&SourceSet::read_dir(&dir).unwrap()).unwrap());
        assert!(
            !has_unanchored(&before),
            "冻结前就不应有 unanchored：{}",
            before["conflicts"]
        );
        for id in ["ov1", "ov2", "ov3"] {
            assert_eq!(patch_status(&before, id), "applied", "{id} 冻结前应已应用");
        }

        freeze_s2(&dir);
        let after = report_of(&compile(&SourceSet::read_dir(&dir).unwrap()).unwrap());
        assert!(
            !has_unanchored(&after),
            "冻结后三条补丁不应报 unanchored：{}",
            after["conflicts"]
        );
        for id in ["ov1", "ov2", "ov3"] {
            assert_eq!(patch_status(&after, id), "frozen", "{id} 冻结后应为 frozen");
            // 锚点是真解析出来的，不是靠状态硬编码：at 必须有值。
            assert!(
                after["patches"][id]["at"].is_i64(),
                "{id} 冻结后 at 应已解析：{}",
                after["patches"][id]
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unfreeze_restores_patches() {
        // 解冻（删 frozen/S2.json）后，三条补丁恢复正常解析与应用，不留残留状态。
        let dir = fixture_copy("frozen-unfreeze");
        freeze_s2(&dir);
        let frozen = report_of(&compile(&SourceSet::read_dir(&dir).unwrap()).unwrap());
        assert_eq!(patch_status(&frozen, "ov1"), "frozen");

        std::fs::remove_file(dir.join("frozen/S2.json")).unwrap();
        let after = report_of(&compile(&SourceSet::read_dir(&dir).unwrap()).unwrap());
        assert!(
            !has_unanchored(&after),
            "解冻后不应有 unanchored：{}",
            after["conflicts"]
        );
        for id in ["ov1", "ov2", "ov3"] {
            assert_eq!(
                patch_status(&after, id),
                "applied",
                "{id} 解冻后应恢复 applied"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn truly_unanchored_patch_still_reported() {
        // 锚点确实找不到且目标没冻结时，仍报 unanchored（G-10 的同款语义，修法不是掩盖）。
        // 加载层会校验锚点本身在索引里存在，所以用 G-10 的办法造真找不到：
        // 把 S2 两节拍的音乐去掉，拍子锚点 bar:M1.2.b3 就没有可落的音乐排布。
        let dir = fixture_copy("frozen-true-unanchored");
        let path = dir.join("content.yaml");
        let text = std::fs::read_to_string(&path).unwrap();
        let text = text.replace("    music: {cue: M1, fit: bars}\n", "");
        std::fs::write(&path, text).unwrap();
        let r = report_of(&compile(&SourceSet::read_dir(&dir).unwrap()).unwrap());
        let found = r["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["code"] == "unanchored" && c["override"] == "ov2");
        assert!(found, "音乐去掉后 ov2 应报 unanchored：{}", r["conflicts"]);
        assert_eq!(patch_status(&r, "ov2"), "unanchored");
        assert_eq!(patch_status(&r, "ov1"), "applied");
        assert_eq!(patch_status(&r, "ov3"), "applied");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn explainer_copy(tag: &str) -> std::path::PathBuf {
        let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../golden/fixtures/explainer");
        let dir = std::env::temp_dir().join(format!("clip-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        copy_fixture_dir(&from, &dir);
        dir
    }

    fn conflict<'a>(r: &'a Value, code: &str) -> Option<&'a Value> {
        r["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["code"] == code)
    }

    #[test]
    fn unanchored_word_patch_lists_candidates() {
        // T0-03：n:S5.1 缩成 1 个字，ov14 的词锚点 n:S5.1.w2 丢了。
        // 候选按离原锚点远近排：同句末尾词 → 同段下一句 → 其他段第一句；
        // 丢弃列出来，但只能由人做。
        let dir = explainer_copy("unanchored-candidates");
        let path = dir.join("narration.yaml");
        let text = std::fs::read_to_string(&path).unwrap();
        let text = text.replace(
            "\"n:S5.1\": {text: \"停工的第三个月，车间重新亮灯。\", voice: narrator}",
            "\"n:S5.1\": {text: \"停。\", voice: narrator}",
        );
        assert!(text.contains("\"n:S5.1\": {text: \"停。\""));
        std::fs::write(&path, text).unwrap();
        let r = report_of(&compile(&SourceSet::read_dir(&dir).unwrap()).unwrap());
        assert_eq!(patch_status(&r, "ov14"), "unanchored");
        let c = conflict(&r, "unanchored").expect("应有 unanchored 冲突");
        assert_eq!(c["override"], "ov14");
        assert_eq!(c["decidable"], "judgment");
        let opts: Vec<&str> = c["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| {
                o["anchor"]
                    .as_str()
                    .unwrap_or(o["op"].as_str().unwrap_or("?"))
            })
            .collect();
        assert_eq!(
            opts,
            vec!["n:S5.1.w1", "n:S5.2.w2", "n:S1.1.w1", "remove"],
            "候选顺序：同句 → 同段 → 其他段，末尾是丢弃：{}",
            c["options"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loudness_db_in_section_report() {
        // T1-04：响度检查只算同时有旁白与带电平音乐的节拍，取段内最小值；
        // 没有这样的数据时不写该键（不编假数）；未设电平的音乐不参与。
        let dir = explainer_copy("loudness-report");
        let path = dir.join("content.yaml");
        let text = std::fs::read_to_string(&path).unwrap();
        let text = text
            .replacen(
                "    voice: {narration: \"n:S3.1\", fit: rigid}\n",
                "    voice: {narration: \"n:S3.1\", fit: rigid}\n    music: {cue: M2, fit: bars, level: 0dB}\n",
                1,
            )
            .replacen(
                "    voice: {narration: \"n:S3.2\", fit: rigid}\n",
                "    voice: {narration: \"n:S3.2\", fit: rigid}\n    music: {cue: M2, fit: bars, level: 0dB}\n",
                1,
            );
        assert_eq!(text.matches("level: 0dB").count(), 2);
        std::fs::write(&path, text).unwrap();
        let r = report_of(&compile(&SourceSet::read_dir(&dir).unwrap()).unwrap());
        assert_eq!(r["sections"]["S3"]["loudness_db"], json!(0));
        // S2 有音乐但没设电平：不写该键
        assert!(r["sections"]["S2"]["loudness_db"].is_null());
        // 只把 S3.b1 降到 -12dB：S3.b2 仍是 0dB，最小值还是 0
        let text = std::fs::read_to_string(&path).unwrap();
        let text = text.replacen("level: 0dB", "level: -12dB", 1);
        std::fs::write(&path, text).unwrap();
        let r = report_of(&compile(&SourceSet::read_dir(&dir).unwrap()).unwrap());
        assert_eq!(r["sections"]["S3"]["loudness_db"], json!(0));
        // 两处都降到 -12dB：差值 12
        let text = std::fs::read_to_string(&path).unwrap();
        let text = text.replace("level: 0dB", "level: -12dB");
        std::fs::write(&path, text).unwrap();
        let r = report_of(&compile(&SourceSet::read_dir(&dir).unwrap()).unwrap());
        assert_eq!(r["sections"]["S3"]["loudness_db"], json!(12));
        // S4.b1 加电平但没有旁白：差值只属于“旁白+音乐”的节拍，S4 仍不写该键
        let text = std::fs::read_to_string(&path).unwrap();
        let text = text.replacen(
            "    music: {cue: M2, fit: bars}\n",
            "    music: {cue: M2, fit: bars, level: -12dB}\n",
            1,
        );
        std::fs::write(&path, text).unwrap();
        let r = report_of(&compile(&SourceSet::read_dir(&dir).unwrap()).unwrap());
        assert!(r["sections"]["S4"]["loudness_db"].is_null());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_needed_for_unauthorized_shot() {
        // T0-04：shot:B.5 授权失效，S3.b1 在用它 → replace_needed，附 top-3。
        // B.11 未被复用、语义最贴近，是第 1 名；B.8 同分但已被复用，
        // 高出一整档（复用档）→ decidable: rule。
        let dir = explainer_copy("replace-needed");
        let path = dir.join("media/index.yaml");
        let text = std::fs::read_to_string(&path).unwrap();
        let text = text.replace(
            "\"shot:B.5\": {src: media/b.mp4, in: 26s, out: 30s, desc: {景别: 近, 主体: 工人, 动作: 操作, 环境: 车间}, focus: 0.35}",
            "\"shot:B.5\": {src: media/b.mp4, in: 26s, out: 30s, desc: {景别: 近, 主体: 工人, 动作: 操作, 环境: 车间}, focus: 0.35, authorized: false}",
        );
        assert!(text.contains("authorized: false"));
        std::fs::write(&path, text).unwrap();
        let r = report_of(&compile(&SourceSet::read_dir(&dir).unwrap()).unwrap());
        let c = conflict(&r, "replace_needed").expect("应有 replace_needed 冲突");
        assert_eq!(c["slot"], "S3.b1.visual[0]");
        assert_eq!(c["shot"], "shot:B.5");
        assert_eq!(c["blocking"], true);
        assert_eq!(c["decidable"], "rule");
        let cands: Vec<&str> = c["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["shot"].as_str().unwrap())
            .collect();
        assert_eq!(cands, vec!["shot:B.11", "shot:B.8", "shot:B.10"]);
        assert!(
            !cands.contains(&"shot:B.5"),
            "授权失效的镜头不能出现在候选里：{cands:?}"
        );
        let opts: Vec<&str> = c["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["shot"].as_str().unwrap())
            .collect();
        assert_eq!(opts, cands);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- U4：`{gen:}` 引用进 content.yaml ----

    fn min_explainer_path() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../golden/fixtures/min_explainer")
    }

    /// generators.yaml（U4 夹具）：三条视频 gen + 一条音乐 gen。
    /// gen:vid.S2.3 → shot:A.2 只供冻结后改引用用（src 与 B.2 不同），平时无人引用。
    fn gen_tables_yaml() -> String {
        "format: 1\ngenerators:\n  - id: gen:vid.S2.1\n    kind: video\n    status: library_hit\n    candidate: shot:B.2\n    lock_ref: locks/generate.lock.json#gen:vid.S2.1\n  - id: gen:vid.S2.2\n    kind: video\n    status: library_hit\n    candidate: shot:B.3\n    lock_ref: locks/generate.lock.json#gen:vid.S2.2\n  - id: gen:vid.S2.3\n    kind: video\n    status: library_hit\n    candidate: shot:A.2\n    lock_ref: locks/generate.lock.json#gen:vid.S2.3\n  - id: gen:mus.S2\n    kind: music\n    status: library_hit\n    candidate: M1\n    lock_ref: locks/generate.lock.json#gen:mus.S2\nplaceholders: []\n"
            .to_string()
    }

    /// 锁文件（U4 夹具）：entry_hash 按当前库实算（与 `load` 的重算同一函数），
    /// 错一个字符就会出漂移警告——不要手写哈希。
    fn gen_lock_json(p: &Project) -> String {
        use core_store::{entry_hash, LibraryEntry};
        let h = |entry: LibraryEntry<'_>, id: &str| entry_hash(&entry, id, &p.media);
        let shot = |id: &str| p.media.shots[&ShotId::parse(id).unwrap()].clone();
        let vid1 = h(LibraryEntry::Video(&shot("shot:B.2")), "shot:B.2");
        let vid2 = h(LibraryEntry::Video(&shot("shot:B.3")), "shot:B.3");
        let vid3 = h(LibraryEntry::Video(&shot("shot:A.2")), "shot:A.2");
        let mus = h(
            LibraryEntry::Music(&p.media.music[&MusicId::parse("M1").unwrap()]),
            "M1",
        );
        serde_json::to_string(&json!({
            "entries": {
                "gen:vid.S2.1": {"entry_ref": "shot:B.2", "entry_hash": vid1},
                "gen:vid.S2.2": {"entry_ref": "shot:B.3", "entry_hash": vid2},
                "gen:vid.S2.3": {"entry_ref": "shot:A.2", "entry_hash": vid3},
                "gen:mus.S2": {"entry_ref": "M1", "entry_hash": mus}
            },
            "format": 1
        }))
        .unwrap()
    }

    /// content.yaml 里直接写的 shot/cue 改成 `{gen:}` 引用（其余一字不动）。
    fn gen_content_yaml(text: &str) -> String {
        text.replace(
            "{shot: \"shot:B.2\", role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
            "{gen: \"gen:vid.S2.1\", role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
        )
        .replace(
            "{shot: \"shot:B.3\", role: b-roll, fit: fill}",
            "{gen: \"gen:vid.S2.2\", role: b-roll, fit: fill}",
        )
        .replace(
            "music: {cue: M1, fit: bars}",
            "music: {gen: \"gen:mus.S2\", fit: bars}",
        )
    }

    /// 内存夹具：min_explainer + `{gen:}` 引用 + 表 + 锁（不落盘）。
    fn gen_src() -> SourceSet {
        let base = SourceSet::read_dir(&min_explainer_path()).unwrap();
        let p = core_store::load(&base).unwrap();
        let mut src = base;
        let content = gen_content_yaml(src.get("content.yaml").unwrap());
        src.insert("content.yaml", content);
        src.insert("generators.yaml", gen_tables_yaml());
        src.insert("locks/generate.lock.json", gen_lock_json(&p));
        src
    }

    fn warnings_of(build: &BuildOutput) -> Vec<Value> {
        report_of(build)["warnings"].as_array().unwrap().clone()
    }

    fn warning_codes(build: &BuildOutput) -> Vec<String> {
        warnings_of(build)
            .iter()
            .filter_map(|w| w["code"].as_str().map(str::to_string))
            .collect()
    }

    #[test]
    fn gen_refs_compile_same_as_direct_shot_and_cue() {
        // `{gen:}` 与直接写 shot/cue 编译出同一份时间线与报告（同一条下游路径）。
        // 例外（D127）：gen 夹具的 gen:vid.S2.3 平时无人引用，是货真价实的
        // 孤儿锁条目，gen 路径会多一条 gen_orphan_lock 警告；报告除 warnings
        // 外仍须逐字节相同。
        let base = SourceSet::read_dir(&min_explainer_path()).unwrap();
        let direct = compile(&base).unwrap();
        let out = compile(&gen_src()).unwrap();
        assert_eq!(out.status, direct.status);
        assert_eq!(
            out.files[TIMELINE], direct.files[TIMELINE],
            "时间线须逐字节相同"
        );
        assert_eq!(
            warning_codes(&out),
            vec!["gen_orphan_lock".to_string()],
            "只应多一条孤儿锁警告：{:?}",
            warnings_of(&out)
        );
        let mut out_report: Value = serde_json::from_slice(&out.files[REPORT]).unwrap();
        let mut direct_report: Value = serde_json::from_slice(&direct.files[REPORT]).unwrap();
        out_report["warnings"] = json!([]);
        direct_report["warnings"] = json!([]);
        assert_eq!(out_report, direct_report, "报告除 warnings 外须相同");
    }

    // ---- U24：图片进时间线 ----

    /// 图片库（U24 夹具）：两张图，第二张只供冻结后改引用用。
    const U24_IMAGES: &str = "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    authorized: true\n  \"img:other\":\n    src: media/pixabay/other.jpg\n    desc: {景别: 近, 主体: 机器, 动作: 运转, 环境: 车间}\n    authorized: true\n";

    /// 内存夹具：min_explainer + 图片库（不落盘）。
    fn image_src() -> SourceSet {
        let mut src = SourceSet::read_dir(&min_explainer_path()).unwrap();
        src.insert("media/images.yaml", U24_IMAGES.to_string());
        src
    }

    /// 时间线里 src 等于给定值的片段（V1/V2/A1/A2 全找）。
    fn clip_with_src(timeline: &Value, src: &str) -> Value {
        let tracks = timeline["tracks"].as_object().unwrap();
        for (_, clips) in tracks {
            for c in clips.as_array().unwrap() {
                if c["src"].as_str() == Some(src) {
                    return c.clone();
                }
            }
        }
        panic!("时间线里找不到 src={src} 的片段：{timeline}");
    }

    #[test]
    fn image_visual_fills_voice_beat_like_video() {
        // U24，D91/D92：S2.b1 的 B-roll 换成 fill 图片——填满旁白节拍，
        // 总长与直接用视频时一致，不报 visual_shortfall。
        let base = SourceSet::read_dir(&min_explainer_path()).unwrap();
        let direct = compile(&base).unwrap();
        let mut src = image_src();
        let content = src.get("content.yaml").unwrap().replace(
            "{shot: \"shot:B.2\", role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
            "{image: img:factory, role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
        );
        src.insert("content.yaml", content);
        let out = compile(&src).unwrap();
        assert_eq!(out.status, direct.status);
        let timeline: Value = serde_json::from_slice(&out.files[TIMELINE]).unwrap();
        let direct_timeline: Value = serde_json::from_slice(&direct.files[TIMELINE]).unwrap();
        assert_eq!(timeline["duration"], direct_timeline["duration"]);
        let clip = clip_with_src(&timeline, "media/pixabay/factory.jpg");
        assert_eq!(clip["src_in"], json!(0));
        // 图片窗口恒为整图：src_len == rec_len（源内长度等于时间线长度）。
        assert_eq!(
            clip["src_out"].as_i64().unwrap() - clip["src_in"].as_i64().unwrap(),
            clip["rec_out"].as_i64().unwrap() - clip["rec_in"].as_i64().unwrap()
        );
        assert!(!warning_codes(&out).contains(&"visual_shortfall".to_string()));
    }

    #[test]
    fn image_fixed_visual_holds_its_len() {
        // U24，D91：fixed 图片按槽位 len 持有 3s（src_len = rec_len = 3s，
        // src_in = 0），不报 shortfall。
        let mut src = image_src();
        let content = src.get("content.yaml").unwrap().replace(
            "{shot: \"shot:B.3\", role: b-roll, fit: fill}",
            "{image: img:factory, role: b-roll, fit: fixed, len: 3s}",
        );
        src.insert("content.yaml", content);
        let out = compile(&src).unwrap();
        let timeline: Value = serde_json::from_slice(&out.files[TIMELINE]).unwrap();
        let clip = clip_with_src(&timeline, "media/pixabay/factory.jpg");
        // 时长单位是 flicks（t() 直接出数字）：3s = 3 × 705600000。
        let three_secs = 3 * 705_600_000_i64;
        assert_eq!(clip["src_in"], json!(0));
        assert_eq!(clip["src_out"], json!(three_secs));
        assert_eq!(
            clip["rec_out"].as_i64().unwrap() - clip["rec_in"].as_i64().unwrap(),
            three_secs
        );
        assert!(!warning_codes(&out).contains(&"visual_shortfall".to_string()));
    }

    #[test]
    fn frozen_image_visual_warns_on_changed_ref() {
        // U24，D92：冻结段里的图片槽位改指另一张图 → frozen_visual_changed，
        // 画面仍以冻结快照为准（警告码与视频同一对）。
        let dir = fixture_copy("u24-frozen-image");
        std::fs::write(dir.join("media/images.yaml"), U24_IMAGES).unwrap();
        let content = std::fs::read_to_string(dir.join("content.yaml"))
            .unwrap()
            .replace(
                "{shot: \"shot:B.2\", role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
                "{image: img:factory, role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
            );
        std::fs::write(dir.join("content.yaml"), content).unwrap();
        freeze_s2(&dir);
        let content = std::fs::read_to_string(dir.join("content.yaml"))
            .unwrap()
            .replace(
                "{image: img:factory, role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
                "{image: img:other, role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
            );
        std::fs::write(dir.join("content.yaml"), content).unwrap();
        let out = compile(&SourceSet::read_dir(&dir).unwrap()).unwrap();
        assert!(
            warning_codes(&out).contains(&"frozen_visual_changed".to_string()),
            "改引用须报 frozen_visual_changed：{:?}",
            warnings_of(&out)
        );
        let timeline: Value = serde_json::from_slice(&out.files[TIMELINE]).unwrap();
        // 画面仍以冻结快照为准：时间线里仍是 factory.jpg。
        let _ = clip_with_src(&timeline, "media/pixabay/factory.jpg");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gen_unresolved_refuses_compile() {
        let mut src = gen_src();
        // 锁文件删掉、lock_ref 全改回 null：引用还在，锁没了。
        src.insert(
            "generators.yaml",
            gen_tables_yaml().replace("locks/generate.lock.json#", "null #"),
        );
        let err = compile(&src).unwrap_err();
        let CompileError::Load(errs) = err else {
            panic!("应为加载错误：{err:?}");
        };
        assert!(
            errs.0.iter().any(|e| e.message.contains("gen:vid.S2.1")
                && e.message.contains("还没锁定")
                && e.fix.as_deref().unwrap_or("").contains("clip execute")),
            "{errs}"
        );
    }

    #[test]
    fn gen_drift_warning_reaches_report_but_timeline_unchanged() {
        let base = SourceSet::read_dir(&min_explainer_path()).unwrap();
        let direct = compile(&base).unwrap();
        let mut src = gen_src();
        // video 的哈希故意写错（库条目已变），music 的不动。
        let p = core_store::load(&base).unwrap();
        let mut lock: Value = serde_json::from_str(&gen_lock_json(&p)).unwrap();
        lock["entries"]["gen:vid.S2.1"]["entry_hash"] = json!("0000000000000000");
        lock["entries"]["gen:vid.S2.2"]["entry_hash"] = json!("0000000000000000");
        src.insert("locks/generate.lock.json", lock.to_string());
        let out = compile(&src).unwrap();
        assert_eq!(
            out.files[TIMELINE], direct.files[TIMELINE],
            "漂移不改时间线"
        );
        let codes = warning_codes(&out);
        assert_eq!(
            codes,
            vec![
                "gen_entry_drifted".to_string(),
                "gen_entry_drifted".to_string(),
                "gen_orphan_lock".to_string()
            ],
            "两条漂移的 video 各记一条 warning，music 不漂移不记；gen:vid.S2.3 平时无人引用，另记一条孤儿锁警告（D127）：{codes:?}"
        );
        let warnings = warnings_of(&out);
        let msgs: Vec<&str> = warnings
            .iter()
            .filter(|w| w["code"].as_str() == Some("gen_entry_drifted"))
            .map(|w| w["message"].as_str().unwrap())
            .collect();
        assert_eq!(msgs.len(), 2);
        assert!(msgs.iter().all(|m| m.contains("继续用锁定的旧版引用")));
    }

    /// 往临时目录写 U4 夹具（content.yaml 的 `{gen:}` 引用 + 表 + 锁）。
    fn write_gen_fixture(dir: &std::path::Path) {
        let src = SourceSet::read_dir(dir).unwrap();
        let p = core_store::load(&src).unwrap();
        let content = gen_content_yaml(src.get("content.yaml").unwrap());
        std::fs::write(dir.join("content.yaml"), content).unwrap();
        std::fs::write(dir.join("generators.yaml"), gen_tables_yaml()).unwrap();
        std::fs::write(dir.join("locks/generate.lock.json"), gen_lock_json(&p)).unwrap();
    }

    /// 时间线里找一个冻结片段（按 id），返回 (src, src_in, src_out, rec_in, rec_out)。
    /// 时间线片段没有 shot 字段——恢复出的 shot 映射只在锚点解析内部用，
    /// 可见的只有画面几何与 `frozen_visual_changed` 警告。
    fn frozen_clip(timeline: &Value, id: &str) -> (String, i64, i64, i64, i64) {
        for (_, list) in timeline["tracks"].as_object().unwrap() {
            for c in list.as_array().unwrap() {
                if c["id"] == id {
                    return (
                        c["src"].as_str().unwrap().to_string(),
                        c["src_in"].as_i64().unwrap(),
                        c["src_out"].as_i64().unwrap(),
                        c["rec_in"].as_i64().unwrap(),
                        c["rec_out"].as_i64().unwrap(),
                    );
                }
            }
        }
        panic!("时间线里找不到冻结片段 {id}：{timeline}");
    }

    #[test]
    fn frozen_section_with_gen_freezes_without_gen_refs() {
        // 冻结时 `{gen:}` 已解析进快照：frozen JSON 里没有任何 gen 引用。
        let dir = fixture_copy("gen-frozen");
        write_gen_fixture(&dir);
        let src = SourceSet::read_dir(&dir).unwrap();
        let (name, bytes) = freeze(&src, "S2").unwrap();
        assert_eq!(name, "frozen/S2.json");
        let text = String::from_utf8(bytes).unwrap();
        assert!(
            !text.contains("gen:"),
            "冻结快照里不应有 {{gen:}} 引用：{text}"
        );
        assert!(text.contains("media/b.mp4"), "快照存的是已解析的片段 src");
        std::fs::create_dir_all(dir.join("frozen")).unwrap();
        std::fs::write(dir.join(&name), &text).unwrap();
        // 冻结后重编：冻结段原样输出；gen:vid.S2.3 平时无人引用，记一条
        // 孤儿锁警告（D127），不影响冻结段本身。
        let out = compile(&SourceSet::read_dir(&dir).unwrap()).unwrap();
        assert_eq!(
            warning_codes(&out),
            vec!["gen_orphan_lock".to_string()],
            "{:?}",
            warnings_of(&out)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn freeze_with_unresolved_gen_is_rejected() {
        // 冻结时解析失败 → freeze 拒绝并报清（不产出半截快照）。
        let dir = fixture_copy("gen-frozen-unresolved");
        write_gen_fixture(&dir);
        let path = dir.join("generators.yaml");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("locks/generate.lock.json#", "null #")).unwrap();
        let src = SourceSet::read_dir(&dir).unwrap();
        let err = freeze(&src, "S2").unwrap_err();
        let CompileError::Load(errs) = err else {
            panic!("应为加载错误：{err:?}");
        };
        assert!(
            errs.0.iter().any(|e| e.message.contains("还没锁定")),
            "{errs}"
        );
        assert!(!dir.join("frozen/S2.json").exists(), "拒绝时不写快照");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn frozen_section_gen_edit_warns_and_keeps_frozen_picture() {
        // 冻结后把 content.yaml 里 S2.b1 visual[1] 的 gen 引用改成另一条
        // 已锁定的 gen（shot:A.2，src 是 media/a.mp4，与快照的 media/b.mp4 不同）：
        // 画面仍以冻结快照为准（src/时间不变），只记一条 warning；恢复出的
        // shot 映射跟改动走（快照里不存 shot id，这是既有机制，见 U4 ③）。
        let dir = fixture_copy("gen-frozen-edit");
        write_gen_fixture(&dir);
        let src = SourceSet::read_dir(&dir).unwrap();
        let (name, bytes) = freeze(&src, "S2").unwrap();
        std::fs::create_dir_all(dir.join("frozen")).unwrap();
        std::fs::write(dir.join(&name), &bytes).unwrap();
        let before = compile(&SourceSet::read_dir(&dir).unwrap()).unwrap();
        let timeline_before: Value = serde_json::from_slice(&before.files[TIMELINE]).unwrap();
        let clip_before = frozen_clip(&timeline_before, "S2.b1/visual[1]");
        assert_eq!(clip_before.0, "media/b.mp4");

        let path = dir.join("content.yaml");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            text.replace(
                "{gen: \"gen:vid.S2.1\", role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
                "{gen: \"gen:vid.S2.3\", role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
            ),
        )
        .unwrap();
        let after = compile(&SourceSet::read_dir(&dir).unwrap()).unwrap();
        let timeline_after: Value = serde_json::from_slice(&after.files[TIMELINE]).unwrap();
        let clip_after = frozen_clip(&timeline_after, "S2.b1/visual[1]");
        assert_eq!(
            clip_after, clip_before,
            "冻结画面（src/时间）不受 content.yaml 改动影响"
        );
        assert!(
            warning_codes(&after).contains(&"frozen_visual_changed".to_string()),
            "改动须记 warning：{:?}",
            warnings_of(&after)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn frozen_section_visual_slot_deleted_warns() {
        // 冻结后删掉 S2.b1 visual[1] 槽位：快照仍按旧画面输出，记一条 warning
        // （shot 恢复映射丢了，锚点解析会受影响，不能静默）。
        let dir = fixture_copy("gen-frozen-deleted");
        write_gen_fixture(&dir);
        let src = SourceSet::read_dir(&dir).unwrap();
        let (name, bytes) = freeze(&src, "S2").unwrap();
        std::fs::create_dir_all(dir.join("frozen")).unwrap();
        std::fs::write(dir.join(&name), &bytes).unwrap();
        let path = dir.join("content.yaml");
        let text = std::fs::read_to_string(&path).unwrap();
        // 只删 visual[1] 这一项（行尾注释留着当空行注释，YAML 仍合法）。
        std::fs::write(
            &path,
            text.replace(
                "      - {gen: \"gen:vid.S2.1\", role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
                "",
            ),
        )
        .unwrap();
        // ov1/ov2 的 target 就是 visual[1]：删槽位本就会让它们校验失败，
        // 这里只测冻结警告，把补丁先清掉以隔离。
        std::fs::write(dir.join("overrides.yaml"), "{}\n").unwrap();
        let out = compile(&SourceSet::read_dir(&dir).unwrap()).unwrap();
        let timeline: Value = serde_json::from_slice(&out.files[TIMELINE]).unwrap();
        let clip = frozen_clip(&timeline, "S2.b1/visual[1]");
        assert_eq!(clip.0, "media/b.mp4", "删槽位也不改冻结画面");
        assert!(
            warning_codes(&out).contains(&"frozen_visual_missing".to_string()),
            "删槽位须记 warning：{:?}",
            warnings_of(&out)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

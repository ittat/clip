//! 校验后的工程模型。只由 core-store 构造；字段都已通过引用检查。

use std::collections::BTreeMap;

use crate::id::*;
use crate::tick::{Fps, Ratio, SampleRate, Tick};

#[derive(Clone, Debug)]
pub struct Project {
    pub config: Config,
    pub intent: Intent,
    /// 段落的成片顺序（structure.yaml 的 `sequence`）
    pub sequence: Vec<SectionId>,
    pub sections: BTreeMap<SectionId, Section>,
    pub beats: BTreeMap<BeatId, Beat>,
    pub narration: BTreeMap<NarrationId, Narration>,
    pub media: Media,
    pub tts: BTreeMap<NarrationId, TtsEntry>,
    pub overrides: BTreeMap<OverrideId, Override>,
    pub rules: BTreeMap<RuleId, Rule>,
    /// 冻结的段落：所有权归 L1，编译时当作硬盒子原样输出
    pub frozen: BTreeMap<SectionId, Frozen>,
    pub solver_lock: Option<SolverLock>,
    /// 加载时记下的非阻塞警告（U4：`{gen:}` 引用漂移等）。编译时由
    /// `core-compile` 并进求解报告的 `warnings`（复用既有通道，不另造输出面）；
    /// 不进 `LoadErrors`——警告不是错误，加载成功时也要能带出来。
    pub warnings: Vec<LoadWarning>,
}

/// 加载时的非阻塞警告（与 [`LoadError`] 同形，但不阻塞加载）。
/// `code` 是稳定码（报告文本只打印它，见 `core-compile` 的报告渲染）；
/// `message` 写给人看，含 gen id、怎么回事、默认怎么处理。
#[derive(Clone, Debug)]
pub struct LoadWarning {
    pub code: String,
    pub file: String,
    pub at: String,
    pub message: String,
}

impl Project {
    /// 按成片顺序列出全部节拍。
    pub fn ordered_beats(&self) -> Vec<&BeatId> {
        self.sequence
            .iter()
            .flat_map(|s| self.sections[s].beats.iter())
            .collect()
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub fps: Fps,
    pub sample_rate: SampleRate,
    pub solver: String,
}

#[derive(Clone, Debug)]
pub struct Intent {
    pub target: Tick,
    pub tol: Ratio,
    pub must: Vec<WordRange>,
}

impl Intent {
    pub fn window(&self) -> (Tick, Tick) {
        let d = self.tol.of(self.target);
        (self.target - d, self.target + d)
    }
}

#[derive(Clone, Debug)]
pub struct Section {
    pub role: String,
    /// `Some` = 声明的预算；`None` = 由求解得出
    pub budget: Option<Tick>,
    pub beats: Vec<BeatId>,
    /// 情绪标注（structure.yaml 的 `mood`，如 上扬/平静）：大纲情绪曲线的数据源。
    /// 不参与求解，只做展示；`None` = 未标注。
    pub mood: Option<String>,
    /// 序列模板（structure.yaml 的 `template`，设计 §5）：
    /// 铺垫型 / 对比型 / 时间推移型；其他名字 = 自定义结构（通过结构校验即合法）。
    /// 不参与求解，只做结构声明与考试断言；`None` = 未声明。
    pub template: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fit {
    Rigid,
    Fill,
    Bars,
    Fixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    ARoll,
    BRoll,
}

#[derive(Clone, Debug)]
pub struct Voice {
    pub narration: NarrationId,
    pub fit: Fit,
}

/// 画面槽位（U24，D90）：`shot` 与 `image` 恰好一个——镜头或静帧图片。
/// `None`/`None` 与两者都有都在 load 时拒绝，不猜。
#[derive(Clone, Debug)]
pub struct Visual {
    pub shot: Option<ShotId>,
    pub image: Option<ImageId>,
    pub role: Role,
    pub fit: Fit,
    /// 从本节拍旁白的第几个词开始
    pub from: Option<WordRef>,
    /// `fit: fixed` 的固定长度（人工锁定）
    pub len: Option<Tick>,
    /// 画面简述（纯画面段 L2 新字段，设计 §5.10）：景别/主体/动作/环境等。
    /// `None` = 还没写。写了就要过校验（见 `validate_brief`）。
    pub brief: Option<BTreeMap<String, String>>,
}

/// 景别（画面简述的合法取值，设计 §5.10 / 考试 T2-07）。
pub const SHOT_SCALES: [&str; 5] = ["远", "全", "中", "近", "特写"];

/// 校验画面简述：景别必须是 5 档之一，主体/动作/环境为非空短语。
/// 其余键（如 情绪）不校验，允许写。
pub fn validate_brief(brief: &BTreeMap<String, String>) -> Result<(), String> {
    match brief.get("景别") {
        None => return Err("画面简述缺 景别（远/全/中/近/特写）".to_string()),
        Some(s) if !SHOT_SCALES.contains(&s.as_str()) => {
            return Err(format!(
                "景别 `{s}` 不合法，应为 {}",
                SHOT_SCALES.join(" / ")
            ));
        }
        _ => {}
    }
    for k in ["主体", "动作", "环境"] {
        match brief.get(k) {
            Some(v) if !v.trim().is_empty() => {}
            _ => return Err(format!("画面简述缺 {k}（须为非空短语）")),
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct MusicUse {
    pub cue: MusicId,
    pub fit: Fit,
    /// 音乐相对节拍开始延后多久进入。只有第一个用到这段音乐的节拍里的值生效
    pub start: Option<Tick>,
    /// 该次音乐使用的电平（dB）。`None` = 未设电平，不参与响度检查。
    /// 电平是混音意图（原则 5：主人是这次音乐使用），与音乐选择放在同一块里。
    pub level: Option<i32>,
}

/// 解析电平写法（如 `0dB`、`-12dB`）：整数 dB，范围固定为 -60..=0
/// （原则 7：写法与范围写死，不猜）。0 = 原声，-60 近乎静音；
/// 正数（增益）在“旁白 0dB 为基准”的极简模型里没有意义，拒绝。
/// 加载与 Set 共用这一个解析（原则 5：电平写法只有一个主人）。
pub fn parse_db_level(s: &str) -> Result<i32, String> {
    let t = s.trim();
    let num = t
        .strip_suffix("dB")
        .ok_or_else(|| format!("电平 `{s}` 应写成 -12dB 这样（整数 dB，如 0dB、-12dB）"))?;
    let v: i32 = num
        .parse()
        .map_err(|_| format!("电平 `{s}` 应写成 -12dB 这样（整数 dB，如 0dB、-12dB）"))?;
    if !(-60..=0).contains(&v) {
        return Err(format!("电平 {v}dB 超出范围（应为 -60dB..0dB）"));
    }
    Ok(v)
}

#[derive(Clone, Copy, Debug)]
pub struct Pause {
    pub after: Tick,
    pub min: Tick,
    pub max: Tick,
}

#[derive(Clone, Debug)]
pub struct Beat {
    pub voice: Option<Voice>,
    /// 列表顺序有语义（层次），不能打乱
    pub visual: Vec<Visual>,
    pub music: Option<MusicUse>,
    pub pause: Pause,
}

#[derive(Clone, Debug)]
pub struct Narration {
    pub text: String,
    pub voice: String,
    /// 字幕断行点（narration.yaml 的 `breaks`）：口语文本里的字符偏移，
    /// 字幕在此处断行。空 = 系统按词边界自动断行；填了就按这里断，
    /// 断点须在词边界上、每行不超过 `MAX_SUBTITLE_CHARS`（见 estimate.rs）。
    /// 只影响字幕呈现，不改音频、不进 TTS 指纹。
    pub breaks: Vec<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct Media {
    pub shots: BTreeMap<ShotId, Shot>,
    pub events: BTreeMap<EventId, Event>,
    pub music: BTreeMap<MusicId, Music>,
    pub marks: BTreeMap<MarkId, Mark>,
    /// 入库分析模型版本（设计 §4）：如 {tool: clip-ingest, asr: faster-whisper small,
    /// vlm: openrouter/nvidia/nemotron-3.5-super-vl:free}。空 = 手写旧索引，未经入库。
    pub analysis: BTreeMap<String, String>,
    /// 素材来源哈希（设计 §4 / 原则 ③）：{media/<文件>: <fnv 内容哈希>}，
    /// 重跑入库时同一份素材直接复用旧结果。
    pub sources: BTreeMap<String, String>,
    /// 静帧图片库（C-M3，U3 定夺后落地）：`media/images.yaml`，与镜头表
    /// 完全独立——图片不进 `media/index.yaml` 的 shots 表，不造假镜头/假向量。
    pub images: BTreeMap<ImageId, Image>,
    /// 来源元数据（C-M3，设计 §7.2 D38/D39）：{src: Provenance}，由 B 路
    /// `merge_provenance` 写入索引；图片的 risk 档位从这里读（unknown 或
    /// 缺行 = 未知，默认不进干净库召回）。
    pub provenance: BTreeMap<String, Provenance>,
}

/// 静帧图片（C-M3，`media/images.yaml` 一行，U3 定夺后落地）：描述四字段
/// + 尺寸 + 授权档。向量不在这里——向量归 `media/vectors.bin` sidecar
///   （与镜头同一 CLIPVEC1 格式，键是图片 id），将来由 embed 扩展填；来源与
///   风险也不在这里——风险归索引 provenance 表（键是 src），sidecar JSON
///   随文件保存（`<输入文件>.provenance.json`，B 路约定）。
#[derive(Clone, Debug)]
pub struct Image {
    /// 工程相对路径，如 `media/pixabay/sea.jpg`。
    pub src: String,
    /// 描述四字段：景别/主体/动作/环境（与镜头 desc 同口径；缺描述不进候选）。
    pub desc: BTreeMap<String, String>,
    /// 像素宽（可选；将来供 aspect 过滤用，C-M3 查找不用）。
    pub w: Option<u32>,
    /// 像素高（可选）。
    pub h: Option<u32>,
    /// 授权档（与镜头同口径：None = 未标注视为已授权，Some(false) 硬过滤）。
    pub authorized: Option<bool>,
}

/// 来源元数据一行（C-M3 D39/D56/U12；与 `core-store::load::raw::Provenance`
/// 同字段，load 时原样搬运）。
#[derive(Clone, Debug, Default)]
pub struct Provenance {
    pub source_url: String,
    pub source_platform: String,
    pub author: String,
    pub license: String,
    pub license_url: String,
    pub attribution: String,
    /// 风险三档 clean / attribution / unknown：读盘时由 [`derive_risk`] 重算（决策 33）。
    pub risk: String,
    pub fetched_at: String,
    pub content_id: Option<bool>,
    pub tags: Vec<String>,
}

/// 素材风险档的唯一来源（决策 33）：由 `license` 和 `attribution` 推导，存盘的 `risk`
/// 字段只是给人看的副本，读盘时一律忽略、按这里重算。CC BY 类缺署名串记 `unknown`。
pub fn derive_risk(license: &str, attribution: &str) -> &'static str {
    let base = match license {
        "cc0" | "pd" | "pixabay" | "pexels" | "own" => "clean",
        "cc-by" | "cc-by-sa" | "nasa" => "attribution",
        _ => "unknown",
    };
    if base == "attribution" && attribution.trim().is_empty() {
        "unknown"
    } else {
        base
    }
}

/// 标记：人或 AI 在素材上打的有名刻度（素材坐标）。
#[derive(Clone, Debug)]
pub struct Mark {
    pub shot: ShotId,
    pub at: Tick,
    pub by: String,
}

#[derive(Clone, Debug)]
pub struct Shot {
    pub src: String,
    pub src_in: Tick,
    pub src_out: Tick,
    /// 可剪点（素材坐标，升序）：截取画面时出点优先落在这里
    pub cut_points: Vec<Tick>,
    /// 画质评分 0.0–1.0（入库理解的一部分，设计 §4；如 虚焦 < 0.4）。
    /// `None` = 未评分。求解器不用它，只做展示、查询与考试断言。
    pub focus: Option<f32>,
    /// 授权状态（media/index.yaml 的 `authorized`，设计 §5.3 硬过滤）：
    /// `None` = 未标注，视为已授权；`Some(true)` = 已授权；
    /// `Some(false)` = 授权失效，硬过滤——不进候选、不进素材列表，
    /// 在用它的槽位上生成 `replace_needed` 待决项。
    pub authorized: Option<bool>,
    /// 画面简述（media/index.yaml 的 `desc`）：景别/主体/动作/环境等。
    /// 求解器不用它；候选排序（设计 §5.4 语义匹配档）靠它算相似度。
    pub desc: BTreeMap<String, String>,
    /// 画质原始指标（阶段 6 C-M1，设计 §4）：segments 实测的 blur/shake/luma/clipped。
    /// 只存原始值，不做 0–1 聚合（聚合映射与阈值未决，见汇报）；`None` = 未测。
    /// focus 保持 None，待 C-M2 硬过滤需要阈值时再定。
    pub quality: Option<Quality>,
    /// 该镜头内的词（ASR 词级时间戳，素材坐标）：入库时写进索引，供查询与字幕对齐。
    /// 空 = 无语音或未转写。
    pub words: Vec<ShotWord>,
}

/// 画质原始指标（阶段 6 C-M1）：不聚合、不分档，四个数都是 segments 的实测值。
#[derive(Clone, Debug, Default)]
pub struct Quality {
    /// 清晰度：拉普拉斯方差（越大越清晰），每镜头取抽帧中位数。
    pub blur: f64,
    /// 抖动：相邻采样帧平均绝对差（越大越抖）。
    pub shake: f64,
    /// 曝光：平均亮度 0–255。
    pub luma: f64,
    /// 过曝/欠曝：亮度 <8 或 >247 的像素占比 0–1。
    pub clipped: f64,
}

/// 镜头内的一个词（素材坐标）。
#[derive(Clone, Debug)]
pub struct ShotWord {
    pub at: Tick,
    pub text: String,
}

impl Shot {
    pub fn duration(&self) -> Tick {
        self.src_out - self.src_in
    }
}

#[derive(Clone, Debug)]
pub struct Event {
    pub shot: ShotId,
    /// 素材坐标（镜头所在文件内的时间）
    pub at: Tick,
    pub kind: String,
}

#[derive(Clone, Debug)]
pub struct Music {
    pub src: String,
    pub bpm: u32,
    pub meter: u32,
    pub first_bar: Tick,
    pub bars: u32,
    /// 一拍的长度
    pub beat: Tick,
    /// U13：入库时实测的综合响度（LUFS）；旧库无此字段记 None。
    pub loudness_lufs: Option<f64>,
    /// U13：入库时实测的真峰（dBTP）；旧库无此字段记 None。
    pub true_peak_db: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct TtsEntry {
    pub audio: String,
    pub dur: Tick,
    pub words: Vec<WordTiming>,
    /// 词时间是否估算：本机无 whisper 对齐时，逐词时间按真实总长等比估算，
    /// 总长是实的、词边界是估算的。`false` = 词时间来自真实对齐（或阶段 0 替身）。
    pub words_estimated: bool,
}

impl TtsEntry {
    pub fn word(&self, index: u32) -> Option<&WordTiming> {
        self.words.iter().find(|w| w.index == index)
    }
}

#[derive(Clone, Debug)]
pub struct WordTiming {
    pub index: u32,
    pub t0: Tick,
    pub t1: Tick,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct AnchorSpec {
    pub at: Anchor,
    pub offset: Tick,
}

/// 补丁作用在节拍里的哪个元素上。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Slot {
    Voice,
    Visual(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Patch {
    /// 裁头：入点挪到锚点，素材入点按播放速度同步挪动
    CutIn,
    /// 裁尾：出点挪到锚点
    CutOut,
    /// 渲染属性（曝光等），原样传给渲染器
    Attrs(BTreeMap<String, String>),
}

#[derive(Clone, Debug)]
pub struct Override {
    pub anchor: AnchorSpec,
    pub alt: Vec<AnchorSpec>,
    pub target: String,
    pub beat: BeatId,
    pub slot: Slot,
    pub patch: Patch,
    pub by: String,
}

/// 规则的作用范围。字段都为空表示全片。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleScope {
    pub section: Option<SectionId>,
    pub beat: Option<BeatId>,
    pub role: Option<Role>,
}

impl RuleScope {
    /// 越具体越大：节拍 2 > 段落 1 > 全片 0。
    pub fn specificity(&self) -> u8 {
        if self.beat.is_some() {
            2
        } else if self.section.is_some() {
            1
        } else {
            0
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleAction {
    /// 画面入点吸附到最近的强拍
    CutOnStrongBeat,
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub scope: RuleScope,
    pub action: RuleAction,
    pub by: String,
    pub examples: Vec<OverrideId>,
}

/// 冻结段里的一个片段。时间相对段落起点。
#[derive(Clone, Debug)]
pub struct FrozenClip {
    pub id: String,
    pub origin: BeatId,
    pub track: String,
    pub src: String,
    pub src_in: Tick,
    pub src_out: Tick,
    pub rec_in: Tick,
    pub rec_out: Tick,
    pub attrs: BTreeMap<String, String>,
    pub patches: Vec<String>,
    pub rules: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Frozen {
    pub dur: Tick,
    pub solver: String,
    pub clips: Vec<FrozenClip>,
}

/// 求解器版本锁：确认时的版本和每个区的结果哈希。
#[derive(Clone, Debug)]
pub struct SolverLock {
    pub solver: String,
    pub zones: BTreeMap<SectionId, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_db_level_accepts_plain_and_negative() {
        assert_eq!(parse_db_level("0dB"), Ok(0));
        assert_eq!(parse_db_level("-12dB"), Ok(-12));
        assert_eq!(parse_db_level("-60dB"), Ok(-60));
        assert_eq!(parse_db_level("  -12dB  "), Ok(-12));
    }

    #[test]
    fn parse_db_level_rejects_bad_shape_and_range() {
        for bad in ["-12", "-12db", "-12 dB", "abc", "dB", "", "5dB", "-61dB"] {
            assert!(parse_db_level(bad).is_err(), "{bad} 应被拒绝");
        }
    }
}

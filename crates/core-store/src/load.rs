//! 源文件 → 校验后的 Project。
//!
//! 错误全部收集后一起返回，每条带位置和修复建议。集合一律是以 ID 为键的映射，
//! 列表只用于有顺序语义的地方（sequence、beats、visual、alt、words）。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use core_model::*;
use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::entry_hash::{entry_hash, LibraryEntry};
use crate::source::{is_frozen_file, SourceSet, SOLVER_LOCK};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError {
    pub file: String,
    pub at: String,
    pub message: String,
    pub fix: Option<String>,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}: {}", self.file, self.at, self.message)?;
        if let Some(fix) = &self.fix {
            write!(f, "（建议：{fix}）")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoadErrors(pub Vec<LoadError>);

impl fmt::Display for LoadErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for e in &self.0 {
            writeln!(f, "{e}")?;
        }
        Ok(())
    }
}

impl std::error::Error for LoadErrors {}

#[derive(Default)]
struct Ctx {
    errors: Vec<LoadError>,
    warnings: Vec<LoadWarning>,
}

impl Ctx {
    fn err(&mut self, file: &str, at: &str, msg: impl fmt::Display, fix: Option<&str>) {
        self.errors.push(LoadError {
            file: file.to_string(),
            at: at.to_string(),
            message: msg.to_string(),
            fix: fix.map(str::to_string),
        });
    }

    fn warn(&mut self, code: &str, file: &str, at: &str, msg: impl fmt::Display) {
        self.warnings.push(LoadWarning {
            code: code.to_string(),
            file: file.to_string(),
            at: at.to_string(),
            message: msg.to_string(),
        });
    }

    fn id<T>(&mut self, file: &str, at: &str, r: Result<T, IdError>) -> Option<T> {
        match r {
            Ok(v) => Some(v),
            Err(e) => {
                self.err(file, at, e, None);
                None
            }
        }
    }

    fn dur(&mut self, file: &str, at: &str, s: &str, fps: &Fps) -> Option<Tick> {
        match parse_duration(s, Some(fps)) {
            Ok(t) => Some(t),
            Err(e) => {
                self.err(file, at, e, Some("例如 `1.5s` 或 `+2f`"));
                None
            }
        }
    }
}

/// 源文件的原始结构，只负责反序列化。
#[allow(dead_code)] // 部分字段在后续 PR 才使用
mod raw {
    use std::collections::BTreeMap;

    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(untagged)]
    pub enum NumOrStr {
        Num(u64),
        Str(String),
    }

    impl NumOrStr {
        pub fn text(&self) -> String {
            match self {
                NumOrStr::Num(n) => n.to_string(),
                NumOrStr::Str(s) => s.clone(),
            }
        }
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Project {
        pub format: u32,
        pub fps: NumOrStr,
        pub sample_rate: u32,
        pub solver: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Intent {
        pub goal: String,
        pub duration: Duration,
        #[serde(default)]
        pub pace: Option<String>,
        #[serde(default)]
        pub must: Vec<String>,
        #[serde(default)]
        pub forbid: Vec<String>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Duration {
        pub target: String,
        pub tol: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Structure {
        #[serde(default)]
        pub sequence: Vec<String>,
        /// 缺省 = 空：structure/content 为空是合法状态（粗剪的起点，阶段 5 T3-03），
        /// 不是加载错误（原则 7：空工程是可预测的合法状态）。
        #[serde(default)]
        pub sections: BTreeMap<String, Section>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Section {
        pub role: String,
        #[serde(default)]
        pub budget: Option<String>,
        pub beats: Vec<String>,
        /// 情绪标注（设计 §3.4），如 上扬/平静；缺省 = 未标注
        #[serde(default)]
        pub mood: Option<String>,
        /// 序列模板（设计 §5）：铺垫型 / 对比型 / 时间推移型；其他名字 = 自定义结构
        #[serde(default)]
        pub template: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Content {
        /// 缺省 = 空（同 Structure.sections 的理由）。
        #[serde(default)]
        pub beats: BTreeMap<String, Beat>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Beat {
        #[serde(default)]
        pub voice: Option<Voice>,
        #[serde(default)]
        pub visual: Vec<Visual>,
        #[serde(default)]
        pub music: Option<MusicUse>,
        pub pause: Pause,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Voice {
        pub narration: String,
        pub fit: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Visual {
        /// 直接写的镜头 id（U4 前的唯一写法）；与 `gen` / `image` 三选一。
        #[serde(default)]
        pub shot: Option<String>,
        /// 直接写的图片 id（U24，D90）；与 `shot` / `gen` 三选一。
        #[serde(default)]
        pub image: Option<String>,
        /// `{gen:}` 引用（U4）：已锁定的生成素材，如 `gen:vid.S2.2`。
        /// 解析时按 `generators.yaml` 条目的 `lock_ref` 找到锁记录，再由锁记录的
        /// `entry_ref` 找到库条目；模型里仍是 `ShotId`，不另造编译路径。
        #[serde(default)]
        pub gen: Option<String>,
        pub role: String,
        #[serde(default)]
        pub fit: Option<String>,
        #[serde(default)]
        pub from: Option<String>,
        #[serde(default)]
        pub len: Option<String>,
        #[serde(default)]
        pub brief: Option<BTreeMap<String, String>>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MusicUse {
        /// 直接写的配乐 id（如 `M1`）；与 `gen` 二选一（U4：`cue` 与 `gen` 是
        /// 两个命名空间，不把 gen id 塞进 `cue` 里靠前缀猜，原则⑦）。
        #[serde(default)]
        pub cue: Option<String>,
        /// `{gen:}` 引用（U4）：如 `gen:mus.S2`，解析口径与 visual 的 `gen` 相同。
        #[serde(default)]
        pub gen: Option<String>,
        pub fit: String,
        #[serde(default)]
        pub start: Option<String>,
        #[serde(default)]
        pub level: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Pause {
        pub after: String,
        pub flex: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Narration {
        pub text: String,
        pub voice: String,
        /// 字幕断行点：口语文本里的字符偏移；缺省 = 未指定
        #[serde(default)]
        pub breaks: Vec<usize>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Media {
        #[serde(default)]
        pub shots: BTreeMap<String, Shot>,
        #[serde(default)]
        pub events: BTreeMap<String, Event>,
        #[serde(default)]
        pub music: BTreeMap<String, Music>,
        #[serde(default)]
        pub marks: BTreeMap<String, Mark>,
        /// 入库分析模型版本（阶段 6 C-M1，设计 §4）：全部可选，旧索引没有也不报错。
        #[serde(default)]
        pub analysis: BTreeMap<String, String>,
        /// 素材来源哈希（阶段 6 C-M1）：{media/<文件>: <fnv 内容哈希>}。
        #[serde(default)]
        pub sources: BTreeMap<String, String>,
        /// 来源元数据（阶段 6 C-M3，设计 §7.2 D38）：{src: {source_url,
        /// source_platform, author, license, license_url, attribution, risk,
        /// fetched_at, content_id?, tags?}}。只为容忍该表存在——`Media`
        /// 是 `deny_unknown_fields`，没有这一项时新索引（带 provenance 表）
        /// 会整文件读盘失败；读写口径在 `crates/clip/src/ingest/index.rs`。
        /// 缺省 = 空表，旧索引没有也不报错。
        #[serde(default)]
        pub provenance: BTreeMap<String, Provenance>,
    }

    /// 来源元数据一行（C-M3 D39/D56/U12）：全部字段可选（缺省补齐见
    /// `crates/clip/src/ingest/index.rs` 的 `parse_provenance`）。
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Provenance {
        #[serde(default)]
        pub source_url: String,
        #[serde(default)]
        pub source_platform: String,
        #[serde(default)]
        pub author: String,
        #[serde(default)]
        pub license: String,
        #[serde(default)]
        pub license_url: String,
        #[serde(default)]
        pub attribution: String,
        #[serde(default)]
        pub risk: String,
        #[serde(default)]
        pub fetched_at: String,
        #[serde(default)]
        pub content_id: Option<bool>,
        #[serde(default)]
        pub tags: Vec<String>,
    }

    /// 静帧图片库文件（C-M3，U3 定夺后落地）：`media/images.yaml`，可选
    /// （旧工程没有也不报错）。顶层只有 `images:` 一个键。
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Images {
        #[serde(default)]
        pub images: BTreeMap<String, Image>,
    }

    /// 静帧图片一行（C-M3，U3）：id 形如 `img:sea`（stem 与入库 sanitize_stem
    /// 同口径）；src 必填；desc 四字段缺省空（缺描述不进候选，D71 同款）；
    /// w/h 可选；authorized 缺省 None（未标注视为已授权，C-M2 D1 同款）。
    /// 向量与风险不在这里：向量归 `media/vectors.bin`（键是图片 id），风险
    /// 归索引 provenance 表（键是 src）。
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Image {
        pub src: String,
        #[serde(default)]
        pub desc: BTreeMap<String, String>,
        #[serde(default)]
        pub w: Option<u32>,
        #[serde(default)]
        pub h: Option<u32>,
        #[serde(default)]
        pub authorized: Option<bool>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Mark {
        pub shot: String,
        pub at: String,
        pub by: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Shot {
        pub src: String,
        #[serde(rename = "in")]
        pub src_in: String,
        #[serde(rename = "out")]
        pub src_out: String,
        #[serde(default)]
        pub desc: BTreeMap<String, String>,
        #[serde(default)]
        pub cut_points: Vec<String>,
        #[serde(default)]
        pub focus: Option<f32>,
        /// 授权状态（设计 §5.3 硬过滤）：缺省 = 未标注，视为已授权；
        /// `false` = 授权失效
        #[serde(default)]
        pub authorized: Option<bool>,
        /// 画质原始指标（阶段 6 C-M1）：{blur, shake, luma, clipped}，
        /// 只存原始值，不聚合；缺省 = 未测。
        #[serde(default)]
        pub quality: Option<QualityRaw>,
        /// 镜头内的词（阶段 6 C-M1）：[{at: "12.3s", text: "..."}]，at 是素材坐标。
        #[serde(default)]
        pub words: Vec<WordRaw>,
    }

    /// 画质原始指标（阶段 6 C-M1）：四个 f64，deny_unknown_fields 照旧。
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct QualityRaw {
        pub blur: f64,
        pub shake: f64,
        pub luma: f64,
        pub clipped: f64,
    }

    /// 镜头内的一个词（阶段 6 C-M1）：at 是素材坐标时长字符串，text 是词文本。
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct WordRaw {
        pub at: String,
        pub text: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Event {
        pub shot: String,
        pub at: String,
        pub kind: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Music {
        pub src: String,
        pub bpm: u32,
        pub meter: u32,
        pub first_bar: String,
        pub bars: u32,
        /// U13：入库时实测的综合响度（LUFS）；旧库行无此字段（`#[serde(default)]` → None）。
        #[serde(default)]
        pub loudness_lufs: Option<f64>,
        /// U13：入库时实测的真峰（dBTP）；旧库行无此字段 → None。
        #[serde(default)]
        pub true_peak_db: Option<f64>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct TtsLock {
        pub format: u32,
        pub entries: BTreeMap<String, Tts>,
    }

    /// 锁文件是机器写的规范化 JSON，时间直接是 flicks 整数。
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Tts {
        pub audio: String,
        pub dur: i64,
        pub hash: String,
        pub words: Vec<Word>,
        /// 词时间是否估算（无 whisper 对齐时按真实总长等比估算）；缺省 = 否
        #[serde(default)]
        pub words_estimated: bool,
        /// 反向检查（ASR 回读）相似度，千分比（900 = 0.9）；缺省 = 未检查
        #[serde(default)]
        pub asr_permille: Option<i64>,
        /// 反向检查听到的原文（D120）：与 asr_permille 同一次转录的产物，
        /// 原样存；缺省 = 未记录（旧锁）。只读，编译不消费。
        #[serde(default)]
        pub asr_text: Option<String>,
        /// 反向检查失败档（D112）：asr_permille < 100 时 resynth 写 true。
        /// 缺省 = 否（旧锁）。只读，编译不消费；缺了它，带 failed_check 的
        /// 锁会因 deny_unknown_fields 导致整个工程加载失败（D124）。
        #[serde(default)]
        pub failed_check: bool,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Word {
        pub i: u32,
        pub t0: i64,
        pub t1: i64,
        pub txt: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Override {
        pub anchor: Anchor,
        #[serde(default)]
        pub alt: Vec<Anchor>,
        pub target: String,
        pub patch: serde_yaml_ng::Value,
        pub by: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Anchor {
        pub at: String,
        #[serde(default)]
        pub offset: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Rule {
        pub scope: serde_yaml_ng::Value,
        #[serde(rename = "do")]
        pub action: serde_yaml_ng::Value,
        pub by: String,
        #[serde(default)]
        pub examples: Vec<String>,
    }

    /// `frozen/<段落>.json`：由 `clip freeze` 生成的规范化 JSON，时间是 flicks 整数。
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Frozen {
        pub format: u32,
        pub section: String,
        pub solver: String,
        pub dur: i64,
        pub clips: Vec<FrozenClip>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct FrozenClip {
        pub id: String,
        pub origin: String,
        pub track: String,
        pub src: String,
        pub src_in: i64,
        pub src_out: i64,
        pub rec_in: i64,
        pub rec_out: i64,
        #[serde(default)]
        pub speed_ppm: Option<i64>,
        #[serde(default)]
        pub attrs: BTreeMap<String, String>,
        #[serde(default)]
        pub patches: Vec<String>,
        #[serde(default)]
        pub rules: Vec<String>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct SolverLock {
        pub format: u32,
        pub solver: String,
        pub zones: BTreeMap<String, String>,
    }
}

fn parse_yaml<T: DeserializeOwned>(
    src: &SourceSet,
    cx: &mut Ctx,
    file: &str,
    required: bool,
) -> Option<T> {
    match src.get(file) {
        None => {
            if required {
                cx.err(
                    file,
                    "文件",
                    "缺少必需的源文件",
                    Some("参考 golden/fixtures/min_explainer"),
                );
            }
            None
        }
        Some(text) => match serde_yaml_ng::from_str::<T>(text) {
            Ok(v) => Some(v),
            Err(e) => {
                let at = e
                    .location()
                    .map(|l| format!("第 {} 行第 {} 列", l.line(), l.column()))
                    .unwrap_or_else(|| "文件".to_string());
                cx.err(file, &at, e, None);
                None
            }
        },
    }
}

fn parse_json<T: DeserializeOwned>(
    src: &SourceSet,
    cx: &mut Ctx,
    file: &str,
    required: bool,
) -> Option<T> {
    match src.get(file) {
        None => {
            if required {
                cx.err(
                    file,
                    "文件",
                    "缺少必需的源文件",
                    Some("阶段 0 使用 TTS 替身：手工写一份锁文件"),
                );
            }
            None
        }
        Some(text) => match serde_json::from_str::<T>(text) {
            Ok(v) => Some(v),
            Err(e) => {
                cx.err(
                    file,
                    &format!("第 {} 行第 {} 列", e.line(), e.column()),
                    e,
                    None,
                );
                None
            }
        },
    }
}

/// `{gen:}` 引用解析用的两张表（U4）。
///
/// 只读解析需要的字段：`generators.yaml` 条目的 `lock_ref`（指针），与
/// `locks/generate.lock.json` 里对应记录的 `entry_ref`（锁定的库条目 id）
/// 与 `entry_hash`（锁定时的内容哈希快照）。锁记录是锁定事实的主人——解析以
/// 锁记录的 `entry_ref` 为准，不以条目的 `candidate` 为准（`candidate` 是
/// commit 时的挑选，锁才是锁定后的事实；原则⑤）。
struct GenTables {
    /// gen id → `lock_ref`（`None` = 未锁定）。
    lock_refs: BTreeMap<String, Option<String>>,
    /// gen id → （锁定的库条目 id，锁定时的 `entry_hash`）。
    locks: BTreeMap<String, (String, String)>,
}

/// 锁文件 `locks/generate.lock.json` 的最小读视图（U22 形状 `{entries, format}`）。
/// 只读 `entry_ref` 与 `entry_hash`，其余字段（provider/model/fingerprint/
/// kind/slot/pick/provenance/check）一律忽略——锁记录会演进，load 不拥有它，
/// 所以不用 `deny_unknown_fields`（拥有它的是 `core-collab::generate::LockRecord`）。
#[derive(Deserialize)]
struct GenLockFile {
    #[serde(default)]
    format: u32,
    #[serde(default)]
    entries: BTreeMap<String, GenLockRecord>,
}

/// 一条锁记录的最小读视图。
#[derive(Deserialize)]
struct GenLockRecord {
    /// 锁定的库条目 id；缺失 = 不是库引用锁（U4 只支持库引用锁）。
    #[serde(default)]
    entry_ref: Option<String>,
    /// 锁定时的内容哈希快照；缺失（空串）= 无快照，漂移无法判定。
    #[serde(default)]
    entry_hash: String,
}

/// `{gen:}` 引用的解析方式（U4 ②）：三种状态在 `load` 里一次定死，
/// 不在每个槽位里重判。
enum GenMode<'a> {
    /// content.yaml 里有 `{gen:}`：表已解析，严格解析。
    Resolve(&'a GenTables),
    /// content.yaml 里没有 `{gen:}`：不读表，`shot:`/`cue:` 仍必填（旧行为不变）。
    Direct,
    /// 严格模式但表建不起来（generators.yaml/锁文件本身的错误已记进 cx）：
    /// 带 `{gen:}` 的槽位直接跳过、不另记错——加载本来就会因表错误而失败。
    TablesFailed,
    /// `clip execute` 专用：`gen` 键不解析（execute 只读库、不消费节拍，
    /// 且它正是生产锁的命令——严格解析会死锁：锁还没造出来，load 先拒绝）。
    /// 但槽位要保留：补丁/规则按槽位寻址（`S2.b2.visual[0]`），删槽位会让
    /// 它们的校验失败——所以 gen 槽位填一个结构占位 id（候选条目；候选不可
    /// 用时取库里第一条；库是空的才删槽位）。占位 id 只保结构，execute
    /// 不消费节拍，绝不能把它当成解析结果用。
    Skip(BTreeMap<String, String>),
}

/// 容错读 `generators.yaml` 里的 `candidate`（gen id → 候选库条目 id），
///
/// 只供 `GenMode::Skip` 的结构占位用：文件缺失/损坏/缺字段时返回空表，
/// 不记错——execute 自己会严格读这份文件并报错，这里不能抢它的错。
fn read_gen_candidates(src: &SourceSet) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(text) = src.get("generators.yaml") else {
        return out;
    };
    let Ok(v) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text) else {
        return out;
    };
    let Some(seq) = v.get("generators").and_then(|g| g.as_sequence()) else {
        return out;
    };
    for g in seq {
        let Some(m) = g.as_mapping() else {
            continue;
        };
        let key = |k: &str| serde_yaml_ng::Value::String(k.to_string());
        if let (Some(id), Some(cand)) = (
            m.get(key("id")).and_then(|x| x.as_str()),
            m.get(key("candidate")).and_then(|x| x.as_str()),
        ) {
            out.insert(id.to_string(), cand.to_string());
        }
    }
    out
}

/// Skip 模式的结构占位镜头：候选条目可用就用它（就是将要锁定的那条），
/// 否则取库里第一条（BTreeMap 顺序，确定）；库是空的返回 None（槽位留不住）。
/// Skip 模式的结构占位画面（U24，D90）：候选是图片 id 时填图片、是镜头 id
/// 时填镜头；候选不可用时取库里第一条（先镜头、再图片）；两库都空才删槽位。
/// 只保结构，不保内容（execute 的 stand_in_shot 同口径）。
fn stand_in_visual(candidate: Option<&String>, media: &Media) -> (Option<ShotId>, Option<ImageId>) {
    if let Some(c) = candidate {
        if let Ok(id) = ImageId::parse(c) {
            if media.images.contains_key(&id) {
                return (None, Some(id));
            }
        }
        if let Ok(id) = ShotId::parse(c) {
            if media.shots.contains_key(&id) {
                return (Some(id), None);
            }
        }
    }
    if let Some(s) = media.shots.keys().next() {
        return (Some(s.clone()), None);
    }
    if let Some(i) = media.images.keys().next() {
        return (None, Some(i.clone()));
    }
    (None, None)
}

/// Skip 模式的结构占位配乐（同 `stand_in_visual` 的口径）。
fn stand_in_music(candidate: Option<&String>, media: &Media) -> Option<MusicId> {
    if let Some(c) = candidate {
        if let Ok(id) = MusicId::parse(c) {
            if media.music.contains_key(&id) {
                return Some(id);
            }
        }
    }
    media.music.keys().next().cloned()
}

/// `generators.yaml` 里有 `{gen:}` 引用吗（预扫已解析的 content.yaml）。
/// 有才读表；没有就不碰 `generators.yaml` 与锁文件——旧工程的行为一字节不变。
fn content_has_gen_ref(content: &raw::Content) -> bool {
    content.beats.values().any(|b| {
        b.visual.iter().any(|v| v.gen.is_some())
            || b.music.as_ref().is_some_and(|m| m.gen.is_some())
    })
}

/// content.yaml 里出现过的 `{gen:}` id 集合（D127 孤儿扫描用）。
/// 只看槽位写了什么，不看解析成败——槽位写了引用就不算孤儿
/// （解析失败的错已另记，不再多记一条警告）。
fn content_gen_refs(content: &raw::Content) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for b in content.beats.values() {
        for v in &b.visual {
            if let Some(g) = &v.gen {
                out.insert(g.clone());
            }
        }
        if let Some(m) = &b.music {
            if let Some(g) = &m.gen {
                out.insert(g.clone());
            }
        }
    }
    out
}

/// D127：孤儿锁条目警告——锁文件里有记录、但 content.yaml 里没有任何槽位
/// 引用它的 gen 条目。只告警、不阻塞（D27 漂移警告同口径：`cx.warn` →
/// `Project.warnings` → 编译报告 warnings；`clip validate` 也打印）。
/// 锁文件缺失/损坏/格式不对时静默返回：那种情况 build_gen_tables 已另记
/// 错（或根本没人读锁），这里不抢它的错、不重复报错。
/// 只看带 `entry_ref` 的记录（与 build_gen_tables 的 `locks` 表同口径）：
/// 没有 entry_ref 的记录不是库引用锁，解析时已另有错误。
fn warn_orphan_gen_locks(src: &SourceSet, referenced: &BTreeSet<String>, cx: &mut Ctx) {
    const LOCK: &str = "locks/generate.lock.json";
    let Some(text) = src.get(LOCK) else {
        return;
    };
    let Ok(file) = serde_json::from_str::<GenLockFile>(text) else {
        return;
    };
    if file.format != 1 {
        return;
    }
    for (id, rec) in &file.entries {
        if rec.entry_ref.is_none() || referenced.contains(id) {
            continue;
        }
        cx.warn(
            "gen_orphan_lock",
            LOCK,
            &format!("entries.{id}"),
            format!(
                "gen 条目 {id} 已锁定，但 content.yaml 里没有任何槽位引用它（孤儿条目，成片用不上它）；在 content.yaml 对应槽位写上 {{gen: {id}}} 后再跑 clip execute 补写引用，暂不用可先留着（不影响编译）"
            ),
        );
    }
}

/// 建 `{gen:}` 解析用的两张表。只在 content.yaml 里真有 `{gen:}` 引用时调用。
/// 锁文件只在任一条目已锁定（`lock_ref` 非空）时才读——全是未锁定时锁文件
/// 本就不存在，报错口径应是“未锁定”，不要先报“锁文件缺失”。
fn build_gen_tables(src: &SourceSet, cx: &mut Ctx) -> Option<GenTables> {
    const GENS: &str = "generators.yaml";
    const LOCK: &str = "locks/generate.lock.json";
    let Some(text) = src.get(GENS) else {
        cx.err(
            GENS,
            "文件",
            "content.yaml 里有 {gen:} 引用，但缺少 generators.yaml",
            Some("先用 clip generate 生成该素材，或把槽位改回 shot:/cue:"),
        );
        return None;
    };
    let v: serde_yaml_ng::Value = match serde_yaml_ng::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            cx.err(GENS, "文件", format!("解析失败：{e}"), None);
            return None;
        }
    };
    let Some(seq) = v.get("generators").and_then(|g| g.as_sequence()) else {
        cx.err(GENS, "generators", "顶层须有 generators 序列", None);
        return None;
    };
    let mut lock_refs: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut ok = true;
    for g in seq {
        let Some(m) = g.as_mapping() else {
            cx.err(GENS, "generators", "条目须为映射", None);
            ok = false;
            continue;
        };
        let key = serde_yaml_ng::Value::String("id".to_string());
        let Some(id) = m.get(&key).and_then(|x| x.as_str()) else {
            cx.err(GENS, "generators", "条目缺字符串 id", None);
            ok = false;
            continue;
        };
        let lr_key = serde_yaml_ng::Value::String("lock_ref".to_string());
        let lr = match m.get(&lr_key) {
            None | Some(serde_yaml_ng::Value::Null) => None,
            Some(v) => match v.as_str() {
                Some(s) => Some(s.to_string()),
                None => {
                    cx.err(
                        GENS,
                        &format!("generators.{id}.lock_ref"),
                        "lock_ref 须为字符串或 null",
                        None,
                    );
                    ok = false;
                    None
                }
            },
        };
        lock_refs.insert(id.to_string(), lr);
    }
    if !ok {
        return None;
    }
    let locked: Vec<&str> = lock_refs
        .iter()
        .filter(|(_, lr)| lr.is_some())
        .map(|(id, _)| id.as_str())
        .collect();
    let mut locks: BTreeMap<String, (String, String)> = BTreeMap::new();
    if !locked.is_empty() {
        let Some(text) = src.get(LOCK) else {
            cx.err(
                LOCK,
                "文件",
                format!(
                    "gen 引用 {} 已指向锁文件，但 {LOCK} 不存在",
                    locked.join("、")
                ),
                Some("跑 clip execute 重新锁定"),
            );
            return None;
        };
        let file: GenLockFile = match serde_json::from_str(text) {
            Ok(f) => f,
            Err(e) => {
                cx.err(LOCK, "文件", format!("锁文件解析失败：{e}"), None);
                return None;
            }
        };
        if file.format != 1 {
            cx.err(
                LOCK,
                "format",
                format!("不支持的锁文件格式版本 {}（当前只支持 1）", file.format),
                None,
            );
            return None;
        }
        for (id, rec) in file.entries {
            if let Some(entry_ref) = rec.entry_ref {
                locks.insert(id, (entry_ref, rec.entry_hash));
            }
        }
    }
    Some(GenTables { lock_refs, locks })
}

/// `{gen:}` 解析的目标槽位：visual 只接受镜头，music 只接受配乐。
/// 两种 id 是不同命名空间，靠 `ShotId`/`MusicId` 的解析分流，不靠前缀猜（原则⑦）。
enum GenSlot {
    Visual,
    Music,
}

/// 解析一个 `{gen:}` 引用：gen id → 锁定的库条目 id（字符串）。
/// 锁链缺任一环都报错（不静默当成普通镜头/配乐用——占位是 generators.yaml 里的
/// 状态、由 execute 写，load 不写占位）；漂移只记 warning，不阻塞（§5.2）。
/// 返回 `None` 时错误已记进 cx。
fn resolve_gen_entry(
    cx: &mut Ctx,
    file: &str,
    at: &str,
    gen_id: &str,
    tables: &GenTables,
    media: &Media,
    slot: GenSlot,
) -> Option<String> {
    let direct = match slot {
        GenSlot::Visual => "shot:",
        GenSlot::Music => "cue:",
    };
    let Some(lock_ref) = tables.lock_refs.get(gen_id) else {
        cx.err(
            file,
            at,
            format!("gen 引用 {gen_id} 在 generators.yaml 里没有对应条目"),
            Some(&format!(
                "先用 clip generate 生成该素材，或把槽位改回 {direct}"
            )),
        );
        return None;
    };
    let Some(lr) = lock_ref else {
        cx.err(
            file,
            at,
            format!("gen 引用 {gen_id} 还没锁定（lock_ref 为空）"),
            Some("跑 clip execute 锁定后再编译"),
        );
        return None;
    };
    let Some(frag) = lr.strip_prefix("locks/generate.lock.json#") else {
        cx.err(
            file,
            at,
            format!("gen 条目 {gen_id} 的 lock_ref 指针格式不对：{lr}（应为 locks/generate.lock.json#<gen id>）"),
            Some("检查 generators.yaml 里该条目的 lock_ref"),
        );
        return None;
    };
    if frag != gen_id {
        cx.err(
            file,
            at,
            format!("gen 条目 {gen_id} 的 lock_ref 指针指向了 {frag}，与条目 id 不一致"),
            Some("检查 generators.yaml 里该条目的 lock_ref"),
        );
        return None;
    }
    let Some((entry_ref, snap_hash)) = tables.locks.get(gen_id) else {
        cx.err(
            file,
            at,
            format!("锁文件里没有 {gen_id} 的记录"),
            Some("跑 clip execute 重新锁定"),
        );
        return None;
    };
    // 槽位定库表：visual 查 shots 或 images（U24，D90：按锁记录 `entry_ref`
    // 的 id 前缀分辨——`shot:…` 是镜头，`img:…` 是图片；前缀是 id 命名空间
    // 本身，不猜），music 只查 music；id 类型不对直接报清，不猜、不混。
    let entry = match slot {
        GenSlot::Visual => {
            if let Ok(id) = ShotId::parse(entry_ref) {
                match media.shots.get(&id) {
                    Some(shot) => LibraryEntry::Video(shot),
                    None => {
                        cx.err(
                            file,
                            at,
                            format!("gen 引用 {gen_id} 锁定的库条目 {entry_ref} 已不在库里"),
                            Some("重新 Generate 挑选，或把槽位改回其他镜头"),
                        );
                        return None;
                    }
                }
            } else if let Ok(id) = ImageId::parse(entry_ref) {
                match media.images.get(&id) {
                    Some(img) => LibraryEntry::Image(img),
                    None => {
                        cx.err(
                            file,
                            at,
                            format!("gen 引用 {gen_id} 锁定的库条目 {entry_ref} 已不在库里"),
                            Some("重新 Generate 挑选，或把槽位改回其他图片"),
                        );
                        return None;
                    }
                }
            } else {
                cx.err(
                    file,
                    at,
                    format!("gen 引用 {gen_id} 锁定的条目 {entry_ref} 不是镜头 id 也不是图片 id"),
                    Some("检查锁记录的 entry_ref"),
                );
                return None;
            }
        }
        GenSlot::Music => match MusicId::parse(entry_ref) {
            Ok(id) => match media.music.get(&id) {
                Some(m) => LibraryEntry::Music(m),
                None => {
                    cx.err(
                        file,
                        at,
                        format!("gen 引用 {gen_id} 锁定的库条目 {entry_ref} 已不在库里"),
                        Some("重新 Generate 挑选，或把槽位改回其他配乐"),
                    );
                    return None;
                }
            },
            Err(_) => {
                cx.err(
                    file,
                    at,
                    format!("gen 引用 {gen_id} 锁定的条目 {entry_ref} 不是配乐 id"),
                    Some("检查锁记录的 entry_ref"),
                );
                return None;
            }
        },
    };
    // 漂移（§5.2）：entry_hash 变了但条目还在 → 不阻塞，默认继续用旧版引用
    // （解析结果仍是锁定的 entry_ref，不重新挑选、不跟随新版，§5.8 惯性），
    // 只记一条 warning（进编译报告的 warnings，复用既有通道）。
    if snap_hash.is_empty() {
        cx.warn(
            "gen_entry_hash_missing",
            file,
            at,
            format!("gen 引用 {gen_id} 的锁记录里没有 entry_hash，无法判定库条目 {entry_ref} 是否漂移；继续用锁定的引用"),
        );
    } else {
        let cur = entry_hash(&entry, entry_ref, media);
        if cur != *snap_hash {
            cx.warn(
                "gen_entry_drifted",
                file,
                at,
                format!(
                    "gen 引用 {gen_id} 锁定的库条目 {entry_ref} 已变（entry_hash 与锁记录快照不一致），继续用锁定的旧版引用（§5.2 默认）；如需跟随新版，重新 Generate 该槽位并执行锁定"
                ),
            );
        }
    }
    Some(entry_ref.clone())
}

pub fn load(src: &SourceSet) -> Result<Project, LoadErrors> {
    load_inner(src, true)
}

/// 仅供 `clip execute`：跳过 `{gen:}` 解析的加载（见 `GenMode::Skip`）。
/// execute 只读库（`p.media`），不消费节拍；它正是生产锁的命令，严格解析
/// 会死锁——锁还没造出来，load 先因“未锁定”拒绝。其他入口一律用严格的 `load()`。
pub fn load_for_execute(src: &SourceSet) -> Result<Project, LoadErrors> {
    load_inner(src, false)
}

fn load_inner(src: &SourceSet, resolve_gen: bool) -> Result<Project, LoadErrors> {
    let mut cx = Ctx::default();
    let project: Option<raw::Project> = parse_yaml(src, &mut cx, "project.yaml", true);
    let intent: Option<raw::Intent> = parse_yaml(src, &mut cx, "intent.yaml", true);
    let structure: Option<raw::Structure> = parse_yaml(src, &mut cx, "structure.yaml", true);
    let content: Option<raw::Content> = parse_yaml(src, &mut cx, "content.yaml", true);
    let narration: Option<BTreeMap<String, raw::Narration>> =
        parse_yaml(src, &mut cx, "narration.yaml", true);
    let media: Option<raw::Media> = parse_yaml(src, &mut cx, "media/index.yaml", true);
    // C-M3，U3：静帧图片库是独立文件，可选（旧工程没有也不报错）。
    let images: Option<raw::Images> = parse_yaml(src, &mut cx, "media/images.yaml", false);
    let tts: Option<raw::TtsLock> = parse_json(src, &mut cx, "locks/tts.lock.json", true);
    let overrides: Option<BTreeMap<String, raw::Override>> =
        parse_yaml(src, &mut cx, "overrides.yaml", false);
    let rules: Option<BTreeMap<String, raw::Rule>> = parse_yaml(src, &mut cx, "rules.yaml", false);
    let solver_lock: Option<raw::SolverLock> = parse_json(src, &mut cx, SOLVER_LOCK, false);
    // 阶段 0 只检查语法
    let _: Option<serde_yaml_ng::Value> = parse_yaml(src, &mut cx, "voices.yaml", false);
    let _: Option<serde_yaml_ng::Value> = parse_yaml(src, &mut cx, "queue.yaml", false);

    let config = project.and_then(|p| build_config(&mut cx, p));
    let (
        Some(config),
        Some(intent),
        Some(structure),
        Some(content),
        Some(narration),
        Some(media),
        Some(tts),
    ) = (config, intent, structure, content, narration, media, tts)
    else {
        return Err(LoadErrors(cx.errors));
    };
    let fps = config.fps;

    let narration = build_narration(&mut cx, narration);
    let tts = build_tts(&mut cx, tts, &narration);
    let mut media = build_media(&mut cx, media, &fps);
    // C-M3，U3：图片库独立建表（不进 shots 表）。
    if let Some(images) = images {
        media.images = build_images(&mut cx, images);
    }
    let intent = build_intent(&mut cx, intent, &fps, &tts);
    let (sequence, sections) = build_structure(&mut cx, structure, &fps);
    // U4：`{gen:}` 引用只在 content.yaml 里真有时才读表（懒读）；execute
    // 专用入口跳过解析（见 load_for_execute）。
    let has_gen = content_has_gen_ref(&content);
    // D127：孤儿扫描要的引用集合——content 在 build_beats 里被移走，先算好。
    let referenced = content_gen_refs(&content);
    let tables: Option<GenTables> = if resolve_gen && has_gen {
        build_gen_tables(src, &mut cx)
    } else {
        None
    };
    let gen_mode = if !resolve_gen {
        GenMode::Skip(read_gen_candidates(src))
    } else if has_gen {
        match &tables {
            Some(t) => GenMode::Resolve(t),
            None => GenMode::TablesFailed,
        }
    } else {
        GenMode::Direct
    };
    let beats = build_beats(&mut cx, content, &fps, &narration, &tts, &media, &gen_mode);
    // D127：锁已建但无槽位引用的孤儿条目只告警、不阻塞（D27 漂移警告同口径）。
    // execute 的 load（resolve_gen=false）不扫：它只读库、不消费节拍。
    if resolve_gen {
        warn_orphan_gen_locks(src, &referenced, &mut cx);
    }
    check_membership(&mut cx, &sections, &beats);
    let overrides = overrides
        .map(|o| build_overrides(&mut cx, o, &fps, &tts, &media, &beats))
        .unwrap_or_default();
    let rules = rules
        .map(|r| build_rules(&mut cx, r, &sections, &beats, &overrides))
        .unwrap_or_default();
    let frozen = build_frozen(&mut cx, src, &sections);
    let solver_lock = solver_lock.and_then(|l| build_solver_lock(&mut cx, l));

    if !cx.errors.is_empty() {
        return Err(LoadErrors(cx.errors));
    }
    Ok(Project {
        config,
        intent,
        sequence,
        sections,
        beats,
        narration,
        media,
        tts,
        overrides,
        rules,
        frozen,
        solver_lock,
        warnings: cx.warnings,
    })
}

fn build_config(cx: &mut Ctx, p: raw::Project) -> Option<Config> {
    const F: &str = "project.yaml";
    if p.format != 1 {
        cx.err(
            F,
            "format",
            format!("不支持的格式版本 {}", p.format),
            Some("当前只支持 format: 1"),
        );
    }
    let fps = match Fps::parse(&p.fps.text()) {
        Ok(f) => Some(f),
        Err(e) => {
            cx.err(F, "fps", e, Some("写成 25 或 \"30000/1001\""));
            None
        }
    };
    let sample_rate = match SampleRate::new(p.sample_rate) {
        Ok(s) => Some(s),
        Err(e) => {
            cx.err(F, "sample_rate", e, Some("常用值：48000、44100"));
            None
        }
    };
    Some(Config {
        fps: fps?,
        sample_rate: sample_rate?,
        solver: p.solver,
    })
}

fn build_narration(
    cx: &mut Ctx,
    raw: BTreeMap<String, raw::Narration>,
) -> BTreeMap<NarrationId, Narration> {
    let mut out = BTreeMap::new();
    for (k, v) in raw {
        if let Some(id) = cx.id("narration.yaml", &k, NarrationId::parse(&k)) {
            // 断行点是口语文本里的字符偏移：0 和文末没有意义，超范围是数据错误。
            // 断点在词中间、行超长不是加载错误——那是字幕检查要报的事。
            let spoken_len = spoken_text(&v.text).chars().count();
            let mut bad = false;
            for b in &v.breaks {
                if *b == 0 || *b >= spoken_len {
                    cx.err(
                        "narration.yaml",
                        &format!("{k}.breaks"),
                        format!("断行点 {b} 超出范围（口语文本共 {spoken_len} 字）"),
                        Some("断行点应在 1..口语字数 之间"),
                    );
                    bad = true;
                }
            }
            if bad {
                continue;
            }
            out.insert(
                id,
                Narration {
                    text: v.text,
                    voice: v.voice,
                    breaks: v.breaks,
                },
            );
        }
    }
    out
}

fn build_tts(
    cx: &mut Ctx,
    raw: raw::TtsLock,
    narration: &BTreeMap<NarrationId, Narration>,
) -> BTreeMap<NarrationId, TtsEntry> {
    const F: &str = "locks/tts.lock.json";
    if raw.format != 1 {
        cx.err(
            F,
            "format",
            format!("不支持的格式版本 {}", raw.format),
            None,
        );
    }
    let mut out = BTreeMap::new();
    for (k, e) in raw.entries {
        let Some(id) = cx.id(F, &k, NarrationId::parse(&k)) else {
            continue;
        };
        if !narration.contains_key(&id) {
            cx.err(
                F,
                &k,
                "锁文件中的句子在 narration.yaml 里不存在",
                Some("删除这条锁记录，或补回旁白"),
            );
        }
        let mut ok = e.dur > 0;
        if !ok {
            cx.err(F, &format!("{k}.dur"), "句长必须为正", None);
        }
        let mut words = Vec::new();
        let mut prev_end = 0;
        for (pos, w) in e.words.iter().enumerate() {
            let at = format!("{k}.words[{pos}]");
            let expected = u32::try_from(pos + 1).unwrap_or(u32::MAX);
            if w.i != expected {
                cx.err(
                    F,
                    &at,
                    format!("词序号应为 {expected}，实际为 {}", w.i),
                    None,
                );
                ok = false;
            }
            if w.t0 < prev_end || w.t1 < w.t0 || w.t1 > e.dur {
                cx.err(F, &at, "词时间不单调，或超出句长", None);
                ok = false;
            }
            prev_end = w.t1;
            words.push(WordTiming {
                index: w.i,
                t0: Tick(w.t0),
                t1: Tick(w.t1),
                text: w.txt.clone(),
            });
        }
        if ok {
            out.insert(
                id,
                TtsEntry {
                    audio: e.audio,
                    dur: Tick(e.dur),
                    words,
                    words_estimated: e.words_estimated,
                },
            );
        }
    }
    for id in narration.keys() {
        if !out.contains_key(id) {
            cx.err(
                F,
                id.as_str(),
                "旁白没有可用的 TTS 锁记录",
                Some("阶段 0 使用 TTS 替身：手工补一条锁记录"),
            );
        }
    }
    out
}

fn build_media(cx: &mut Ctx, raw: raw::Media, fps: &Fps) -> Media {
    const F: &str = "media/index.yaml";
    // 阶段 6 C-M1：分析版本与来源哈希原样进内部模型（原则 ⑨：记忆存在工程里）。
    let mut m = Media {
        analysis: raw.analysis,
        sources: raw.sources,
        ..Default::default()
    };
    // C-M3，U3：来源元数据进内部模型；risk 不读存盘值，按 license 重算（决策 33）。
    m.provenance = raw
        .provenance
        .into_iter()
        .map(|(k, v)| {
            let risk = derive_risk(&v.license, &v.attribution).to_string();
            (
                k,
                Provenance {
                    source_url: v.source_url,
                    source_platform: v.source_platform,
                    author: v.author,
                    license: v.license,
                    license_url: v.license_url,
                    attribution: v.attribution,
                    risk,
                    fetched_at: v.fetched_at,
                    content_id: v.content_id,
                    tags: v.tags,
                },
            )
        })
        .collect();
    for (k, s) in raw.shots {
        let id = cx.id(F, &k, ShotId::parse(&k));
        let a = cx.dur(F, &format!("{k}.in"), &s.src_in, fps);
        let b = cx.dur(F, &format!("{k}.out"), &s.src_out, fps);
        let mut cut_points = Vec::new();
        for (i, c) in s.cut_points.iter().enumerate() {
            if let Some(x) = cx.dur(F, &format!("{k}.cut_points[{i}]"), c, fps) {
                cut_points.push(x);
            }
        }
        if let (Some(id), Some(a), Some(b)) = (id, a, b) {
            if b <= a {
                cx.err(F, &k, "out 必须大于 in", None);
                continue;
            }
            if cut_points.iter().any(|&c| c < a || c > b) {
                cx.err(
                    F,
                    &format!("{k}.cut_points"),
                    "可剪点必须在镜头的 in/out 之间（素材坐标）",
                    None,
                );
                continue;
            }
            let focus = match s.focus {
                None => None,
                Some(f) if f.is_finite() && (0.0..=1.0).contains(&f) => Some(f),
                Some(f) => {
                    cx.err(
                        F,
                        &format!("{k}.focus"),
                        format!("focus 应在 0.0–1.0 之间，实际是 {f}"),
                        None,
                    );
                    continue;
                }
            };
            cut_points.sort();
            cut_points.dedup();
            // 阶段 6 C-M1：词时间与 cut_points 同口径——必须在镜头 in/out 内（素材坐标），
            // 超了就报错；排序去重（同一时刻同一词只留一条）。
            let mut words = Vec::new();
            let mut words_ok = true;
            for (i, w) in s.words.iter().enumerate() {
                match cx.dur(F, &format!("{k}.words[{i}].at"), &w.at, fps) {
                    Some(t) => words.push(ShotWord {
                        at: t,
                        text: w.text.clone(),
                    }),
                    None => words_ok = false,
                }
            }
            if words_ok {
                if words.iter().any(|w| w.at < a || w.at > b) {
                    cx.err(
                        F,
                        &format!("{k}.words"),
                        "词时间必须在镜头的 in/out 之间（素材坐标）",
                        None,
                    );
                    continue;
                }
                words.sort_by(|x, y| (x.at, &x.text).cmp(&(y.at, &y.text)));
                words.dedup_by(|x, y| x.at == y.at && x.text == y.text);
            }
            m.shots.insert(
                id,
                Shot {
                    src: s.src,
                    src_in: a,
                    src_out: b,
                    cut_points,
                    focus,
                    authorized: s.authorized,
                    desc: s.desc,
                    // 阶段 6 C-M1：画质只存原始指标（不聚合，阈值未决），focus 保持原样。
                    quality: s.quality.map(|q| Quality {
                        blur: q.blur,
                        shake: q.shake,
                        luma: q.luma,
                        clipped: q.clipped,
                    }),
                    words,
                },
            );
        }
    }
    for (k, e) in raw.events {
        let id = cx.id(F, &k, EventId::parse(&k));
        let shot = cx.id(F, &format!("{k}.shot"), ShotId::parse(&e.shot));
        let at = cx.dur(F, &format!("{k}.at"), &e.at, fps);
        let (Some(id), Some(shot), Some(at)) = (id, shot, at) else {
            continue;
        };
        if id.shot() != shot {
            cx.err(
                F,
                &k,
                format!("事件 ID 属于 {}，但 shot 写的是 {shot}", id.shot()),
                Some("事件 ID 的前半部分必须是所属镜头"),
            );
            continue;
        }
        match m.shots.get(&shot) {
            None => cx.err(F, &format!("{k}.shot"), format!("镜头 {shot} 不存在"), None),
            Some(s) if at < s.src_in || at >= s.src_out => {
                cx.err(
                    F,
                    &format!("{k}.at"),
                    "事件时间不在镜头的 in/out 范围内",
                    None,
                );
            }
            Some(_) => {
                m.events.insert(
                    id,
                    Event {
                        shot,
                        at,
                        kind: e.kind,
                    },
                );
            }
        }
    }
    for (k, mk) in raw.marks {
        let id = cx.id(F, &k, MarkId::parse(&k));
        let shot = cx.id(F, &format!("{k}.shot"), ShotId::parse(&mk.shot));
        let at = cx.dur(F, &format!("{k}.at"), &mk.at, fps);
        let (Some(id), Some(shot), Some(at)) = (id, shot, at) else {
            continue;
        };
        if id.shot() != shot {
            cx.err(
                F,
                &k,
                format!("标记 ID 属于 {}，但 shot 写的是 {shot}", id.shot()),
                Some("标记 ID 的前半部分必须是所属镜头"),
            );
            continue;
        }
        if !valid_author(&mk.by) {
            cx.err(
                F,
                &format!("{k}.by"),
                format!("未知作者 `{}`", mk.by),
                Some("可选：human、ai、ai:<名字>"),
            );
            continue;
        }
        match m.shots.get(&shot) {
            None => cx.err(F, &format!("{k}.shot"), format!("镜头 {shot} 不存在"), None),
            Some(s) if at < s.src_in || at >= s.src_out => {
                cx.err(
                    F,
                    &format!("{k}.at"),
                    "标记时间不在镜头的 in/out 范围内",
                    None,
                );
            }
            Some(_) => {
                m.marks.insert(
                    id,
                    Mark {
                        shot,
                        at,
                        by: mk.by,
                    },
                );
            }
        }
    }
    for (k, mu) in raw.music {
        let id = cx.id(F, &k, MusicId::parse(&k));
        let first = cx.dur(F, &format!("{k}.first_bar"), &mu.first_bar, fps);
        if mu.bpm == 0 || mu.meter == 0 || mu.bars == 0 {
            cx.err(F, &k, "bpm、meter、bars 必须为正", None);
            continue;
        }
        let minute = 60 * FLICKS_PER_SECOND;
        if minute % i64::from(mu.bpm) != 0 {
            cx.err(
                F,
                &format!("{k}.bpm"),
                "这个 bpm 的拍长不是整数个 flick",
                Some("阶段 0 只支持能整除的整数 bpm"),
            );
            continue;
        }
        if let (Some(id), Some(first)) = (id, first) {
            let beat = Tick(minute / i64::from(mu.bpm));
            m.music.insert(
                id,
                Music {
                    src: mu.src,
                    bpm: mu.bpm,
                    meter: mu.meter,
                    first_bar: first,
                    bars: mu.bars,
                    beat,
                    loudness_lufs: mu.loudness_lufs,
                    true_peak_db: mu.true_peak_db,
                },
            );
        }
    }
    m
}

fn check_word(
    cx: &mut Ctx,
    file: &str,
    at: &str,
    w: &WordRef,
    tts: &BTreeMap<NarrationId, TtsEntry>,
) -> bool {
    match tts.get(&w.narration) {
        None => {
            cx.err(file, at, format!("{} 没有 TTS 锁记录", w.narration), None);
            false
        }
        Some(e) if e.word(w.index).is_none() => {
            cx.err(
                file,
                at,
                format!("{} 只有 {} 个词，没有 {w}", w.narration, e.words.len()),
                None,
            );
            false
        }
        Some(_) => true,
    }
}

/// 静帧图片库建表（C-M3，U3）：`media/images.yaml` → `Media.images`。
/// id 非法时记错、跳过该行（与镜头建表同口径）；其余字段原样搬运。
fn build_images(cx: &mut Ctx, raw: raw::Images) -> BTreeMap<ImageId, Image> {
    const F: &str = "media/images.yaml";
    let mut out = BTreeMap::new();
    for (k, img) in raw.images {
        let Some(id) = cx.id(F, &k, ImageId::parse(&k)) else {
            continue;
        };
        out.insert(
            id,
            Image {
                src: img.src,
                desc: img.desc,
                w: img.w,
                h: img.h,
                authorized: img.authorized,
            },
        );
    }
    out
}

fn build_intent(
    cx: &mut Ctx,
    raw: raw::Intent,
    fps: &Fps,
    tts: &BTreeMap<NarrationId, TtsEntry>,
) -> Intent {
    const F: &str = "intent.yaml";
    let target = cx
        .dur(F, "duration.target", &raw.duration.target, fps)
        .unwrap_or(Tick::ZERO);
    let tol = match parse_percent(&raw.duration.tol) {
        Ok(r) => r,
        Err(e) => {
            cx.err(F, "duration.tol", e, Some("例如 10%"));
            Ratio { num: 0, den: 1 }
        }
    };
    let mut must = Vec::new();
    for (i, s) in raw.must.iter().enumerate() {
        let at = format!("must[{i}]");
        if let Some(r) = cx.id(F, &at, WordRange::parse(s)) {
            let a = check_word(cx, F, &at, &r.start(), tts);
            if a {
                check_word(cx, F, &at, &r.end(), tts);
            }
            must.push(r);
        }
    }
    Intent { target, tol, must }
}

fn build_structure(
    cx: &mut Ctx,
    raw: raw::Structure,
    fps: &Fps,
) -> (Vec<SectionId>, BTreeMap<SectionId, Section>) {
    const F: &str = "structure.yaml";
    let mut sections = BTreeMap::new();
    for (k, s) in raw.sections {
        let at = format!("sections.{k}");
        let Some(id) = cx.id(F, &at, SectionId::parse(&k)) else {
            continue;
        };
        let budget = match s.budget.as_deref() {
            Some(b) => cx.dur(F, &format!("{at}.budget"), b, fps),
            None => None,
        };
        let mut beats = Vec::new();
        for (i, b) in s.beats.iter().enumerate() {
            let bat = format!("{at}.beats[{i}]");
            let Some(bid) = cx.id(F, &bat, BeatId::parse(b)) else {
                continue;
            };
            if !bid.as_str().starts_with(&format!("{id}.")) {
                cx.err(
                    F,
                    &bat,
                    format!("节拍 {bid} 不属于段落 {id}"),
                    Some("节拍 ID 必须以所属段落 ID 开头"),
                );
            }
            beats.push(bid);
        }
        sections.insert(
            id,
            Section {
                role: s.role,
                budget,
                beats,
                mood: s.mood,
                template: s.template,
            },
        );
    }
    let mut sequence = Vec::new();
    let mut seen = BTreeSet::new();
    for (i, s) in raw.sequence.iter().enumerate() {
        let at = format!("sequence[{i}]");
        let Some(id) = cx.id(F, &at, SectionId::parse(s)) else {
            continue;
        };
        if !sections.contains_key(&id) {
            cx.err(F, &at, format!("段落 {id} 未在 sections 中定义"), None);
            continue;
        }
        if !seen.insert(id.clone()) {
            cx.err(F, &at, format!("段落 {id} 在 sequence 中重复出现"), None);
            continue;
        }
        sequence.push(id);
    }
    for id in sections.keys() {
        if !seen.contains(id) {
            cx.err(
                F,
                &format!("sections.{id}"),
                "段落没有出现在 sequence 中",
                Some("把它加入 sequence，或删除"),
            );
        }
    }
    (sequence, sections)
}

fn parse_fit(cx: &mut Ctx, file: &str, at: &str, s: &str) -> Option<Fit> {
    match s {
        "rigid" => Some(Fit::Rigid),
        "fill" => Some(Fit::Fill),
        "bars" => Some(Fit::Bars),
        "fixed" => Some(Fit::Fixed),
        other => {
            cx.err(
                file,
                at,
                format!("未知的 fit `{other}`"),
                Some("可选：rigid、fill、bars、fixed"),
            );
            None
        }
    }
}

fn build_beats(
    cx: &mut Ctx,
    raw: raw::Content,
    fps: &Fps,
    narration: &BTreeMap<NarrationId, Narration>,
    tts: &BTreeMap<NarrationId, TtsEntry>,
    media: &Media,
    gen_mode: &GenMode<'_>,
) -> BTreeMap<BeatId, Beat> {
    const F: &str = "content.yaml";
    let mut out = BTreeMap::new();
    for (k, b) in raw.beats {
        let p = format!("beats.{k}");
        let Some(id) = cx.id(F, &p, BeatId::parse(&k)) else {
            continue;
        };

        let voice = match b.voice {
            None => None,
            Some(v) => {
                let at = format!("{p}.voice");
                let n = cx.id(
                    F,
                    &format!("{at}.narration"),
                    NarrationId::parse(&v.narration),
                );
                let fit = parse_fit(cx, F, &format!("{at}.fit"), &v.fit);
                if let Some(n) = &n {
                    if !narration.contains_key(n) {
                        cx.err(
                            F,
                            &at,
                            format!("旁白 {n} 不存在"),
                            Some("先在 narration.yaml 中添加"),
                        );
                    }
                }
                match (n, fit) {
                    (Some(narration), Some(fit)) => Some(Voice { narration, fit }),
                    _ => None,
                }
            }
        };

        let mut visual = Vec::new();
        for (i, v) in b.visual.iter().enumerate() {
            let at = format!("{p}.visual[{i}]");
            // U4/D90：visual 槽位写 `shot:`、`image:`、`{gen:}` 三选一（混写拒绝，不猜）。
            // `{gen:}` 解析出的就是真实 id（镜头或图片，按锁记录 entry_ref 前缀分辨），
            // 走与直接写完全相同的下游路径。
            let (shot, image): (Option<ShotId>, Option<ImageId>) =
                match (gen_mode, &v.shot, &v.image, &v.gen) {
                    (GenMode::Skip(_), Some(s), _, _) => {
                        (cx.id(F, &format!("{at}.shot"), ShotId::parse(s)), None)
                    }
                    (GenMode::Skip(_), None, Some(m), _) => {
                        (None, cx.id(F, &format!("{at}.image"), ImageId::parse(m)))
                    }
                    (GenMode::Skip(cands), None, None, Some(g)) => {
                        stand_in_visual(cands.get(g), media)
                    }
                    (GenMode::Skip(_), None, None, None) => continue,
                    (GenMode::Resolve(t), None, None, Some(g)) => {
                        let gat = format!("{at}.gen");
                        match resolve_gen_entry(cx, F, &gat, g, t, media, GenSlot::Visual) {
                            // 已验证：entry_ref 是镜头或图片 id 且在库里，parse 不会失败。
                            Some(entry_ref) => {
                                if let Ok(id) = ShotId::parse(&entry_ref) {
                                    (Some(id), None)
                                } else {
                                    (None, ImageId::parse(&entry_ref).ok())
                                }
                            }
                            None => (None, None),
                        }
                    }
                    (_, Some(s), None, None) => {
                        (cx.id(F, &format!("{at}.shot"), ShotId::parse(s)), None)
                    }
                    (_, None, Some(m), None) => {
                        (None, cx.id(F, &format!("{at}.image"), ImageId::parse(m)))
                    }
                    (_, Some(_), _, _) | (_, _, Some(_), Some(_)) => {
                        cx.err(
                            F,
                            &at,
                            "visual 槽位只能写 shot:、image:、gen: 中的一个",
                            Some("只留一个，其他删掉"),
                        );
                        (None, None)
                    }
                    (_, None, None, None) => {
                        cx.err(
                            F,
                            &at,
                            "visual 槽位须写 shot:、image: 或 gen: 之一",
                            Some("直接写 shot: 或 image:，或写 {gen:} 引用已锁定的生成素材"),
                        );
                        (None, None)
                    }
                    (GenMode::Direct, None, None, Some(g)) => {
                        // 预扫保证到不了这里（有 gen 键时模式一定是 Resolve 或
                        // TablesFailed）；真到了就是内部错误，报错不静默。
                        cx.err(
                            F,
                            &at,
                            format!("gen 引用 {g} 没有对应的解析表（内部错误）"),
                            None,
                        );
                        (None, None)
                    }
                    (GenMode::TablesFailed, None, None, Some(_)) => continue,
                };
            if shot.is_none() && image.is_none() {
                continue;
            }
            if let Some(shot) = &shot {
                if !media.shots.contains_key(shot) {
                    cx.err(
                        F,
                        &at,
                        format!("镜头 {shot} 不在素材索引中"),
                        Some("检查 media/index.yaml"),
                    );
                }
            }
            if let Some(img) = &image {
                if !media.images.contains_key(img) {
                    cx.err(
                        F,
                        &at,
                        format!("图片 {img} 不在图片库中"),
                        Some("检查 media/images.yaml"),
                    );
                } else if media.images[img].authorized == Some(false) {
                    // D91：授权失效的图片 load 时直接拒绝（图片没有考试要求的
                    // replace_needed 冲突流程，fail fast 并报清）。
                    cx.err(
                        F,
                        &at,
                        format!("图片 {img} 已授权失效，不能进时间线"),
                        Some("换一张已授权的图片，或把该图片从库里去掉"),
                    );
                }
            }
            let role = match v.role.as_str() {
                "a-roll" => Role::ARoll,
                "b-roll" => Role::BRoll,
                other => {
                    cx.err(
                        F,
                        &format!("{at}.role"),
                        format!("未知角色 `{other}`"),
                        Some("可选：a-roll、b-roll"),
                    );
                    continue;
                }
            };
            let fit = match v.fit.as_deref() {
                None => Fit::Fill,
                Some(f) => match parse_fit(cx, F, &format!("{at}.fit"), f) {
                    Some(x) => x,
                    None => continue,
                },
            };
            let len = match v.len.as_deref() {
                None => None,
                Some(s) => {
                    let Some(l) = cx.dur(F, &format!("{at}.len"), s, fps) else {
                        continue;
                    };
                    Some(l)
                }
            };
            match (fit, len) {
                (Fit::Fixed, None) => {
                    cx.err(
                        F,
                        &format!("{at}.len"),
                        "fit: fixed 必须写 len",
                        Some("例如 len: 3.2s"),
                    );
                    continue;
                }
                (Fit::Fixed, Some(l)) if l <= Tick::ZERO => {
                    cx.err(F, &format!("{at}.len"), "len 必须为正", None);
                    continue;
                }
                (Fit::Fixed, Some(_)) | (_, None) => {}
                (_, Some(_)) => {
                    cx.err(
                        F,
                        &format!("{at}.len"),
                        "len 只能和 fit: fixed 一起用",
                        None,
                    );
                    continue;
                }
            }
            // D91：图片没有天然时长，rigid 不适用。
            if image.is_some() && fit == Fit::Rigid {
                cx.err(
                    F,
                    &format!("{at}.fit"),
                    "图片没有天然时长，fit: rigid 不适用",
                    Some("改 fit: fixed + len 定时长，或改 fit: fill 跟随节拍"),
                );
                continue;
            }
            let from = match v.from.as_deref() {
                None => None,
                Some(s) => {
                    let fat = format!("{at}.from");
                    let Some(w) = cx.id(F, &fat, WordRef::parse(s)) else {
                        continue;
                    };
                    if voice.as_ref().map(|vc| &vc.narration) != Some(&w.narration) {
                        cx.err(F, &fat, "from 只能引用本节拍旁白里的词", None);
                    } else {
                        check_word(cx, F, &fat, &w, tts);
                    }
                    Some(w)
                }
            };
            let brief = match &v.brief {
                None => None,
                Some(b) => match validate_brief(b) {
                    Ok(()) => Some(b.clone()),
                    Err(e) => {
                        cx.err(F, &format!("{at}.brief"), e, None);
                        continue;
                    }
                },
            };
            visual.push(Visual {
                shot,
                image,
                role,
                fit,
                from,
                len,
                brief,
            });
        }

        let music = match b.music {
            None => None,
            Some(m) => {
                let at = format!("{p}.music");
                // U4：music 槽位写 `cue:` 或 `{gen:}`，二选一（混写拒绝，不猜）；
                // `{gen:}` 是与 visual 平行的独立键，不把 gen id 塞进 `cue:` 里。
                let cue = match (gen_mode, &m.cue, &m.gen) {
                    (GenMode::Skip(_), Some(c), _) => {
                        cx.id(F, &format!("{at}.cue"), MusicId::parse(c))
                    }
                    (GenMode::Skip(cands), None, Some(g)) => stand_in_music(cands.get(g), media),
                    (GenMode::Skip(_), None, None) => None,
                    (GenMode::Resolve(t), None, Some(g)) => {
                        let gat = format!("{at}.gen");
                        match resolve_gen_entry(cx, F, &gat, g, t, media, GenSlot::Music) {
                            // 已验证：entry_ref 是配乐 id 且在库里，parse 不会失败。
                            Some(entry_ref) => MusicId::parse(&entry_ref).ok(),
                            None => None,
                        }
                    }
                    (_, Some(c), None) => cx.id(F, &format!("{at}.cue"), MusicId::parse(c)),
                    (_, Some(_), Some(_)) => {
                        cx.err(
                            F,
                            &at,
                            "music 槽位同时写了 cue: 与 gen:，只能写一个",
                            Some("只留一个，另一个删掉"),
                        );
                        None
                    }
                    (_, None, None) => {
                        cx.err(
                            F,
                            &at,
                            "music 槽位须写 cue: 或 gen: 之一",
                            Some("直接写 cue:，或写 {gen:} 引用已锁定的生成配乐"),
                        );
                        None
                    }
                    (GenMode::Direct, None, Some(g)) => {
                        // 预扫保证到不了这里；真到了就是内部错误，报错不静默。
                        cx.err(
                            F,
                            &at,
                            format!("gen 引用 {g} 没有对应的解析表（内部错误）"),
                            None,
                        );
                        None
                    }
                    (GenMode::TablesFailed, None, Some(_)) => None,
                };
                let fit = parse_fit(cx, F, &format!("{at}.fit"), &m.fit);
                if let Some(c) = &cue {
                    if !media.music.contains_key(c) {
                        cx.err(F, &at, format!("音乐 {c} 不在素材索引中"), None);
                    }
                }
                let start = match m.start.as_deref() {
                    None => None,
                    Some(s) => match cx.dur(F, &format!("{at}.start"), s, fps) {
                        Some(t) if t < Tick::ZERO => {
                            cx.err(F, &format!("{at}.start"), "start 不能为负", None);
                            None
                        }
                        other => other,
                    },
                };
                let level = match m.level.as_deref() {
                    None => None,
                    Some(s) => match parse_db_level(s) {
                        Ok(v) => Some(v),
                        Err(e) => {
                            cx.err(F, &format!("{at}.level"), e, None);
                            None
                        }
                    },
                };
                match (cue, fit) {
                    (Some(cue), Some(fit)) => Some(MusicUse {
                        cue,
                        fit,
                        start,
                        level,
                    }),
                    _ => None,
                }
            }
        };

        let at = format!("{p}.pause");
        let after = cx.dur(F, &format!("{at}.after"), &b.pause.after, fps);
        let range = match parse_range(&b.pause.flex, Some(fps)) {
            Ok(r) => Some(r),
            Err(e) => {
                cx.err(F, &format!("{at}.flex"), e, Some("例如 0.2s..0.8s"));
                None
            }
        };
        let pause = match (after, range) {
            (Some(a), Some((lo, hi))) => {
                if lo < Tick::ZERO || a < lo || a > hi {
                    cx.err(F, &at, "after 必须落在 flex 区间内，且不能为负", None);
                }
                Pause {
                    after: a,
                    min: lo,
                    max: hi,
                }
            }
            _ => Pause {
                after: Tick::ZERO,
                min: Tick::ZERO,
                max: Tick::ZERO,
            },
        };

        // D91：一个节拍里没有旁白、没有视频镜头、没有 fixed 长度——只有 fill
        // 图片时，时长无人定（求解器 body 会是 0，图片会被静默丢掉）→ 拒绝。
        if voice.is_none()
            && !visual.is_empty()
            && visual.iter().all(|v| v.image.is_some())
            && !visual.iter().any(|v| v.fit == Fit::Fixed)
        {
            cx.err(
                F,
                &p,
                format!(
                    "节拍 {p} 只有图片画面、没有旁白与视频镜头：图片没有天然时长，至少一个图片槽位须用 fit: fixed + len 定时长（或加旁白/视频镜头）"
                ),
                Some("给一个图片槽位写 fit: fixed + len，或加旁白/视频镜头"),
            );
        }

        out.insert(
            id,
            Beat {
                voice,
                visual,
                music,
                pause,
            },
        );
    }
    out
}

fn check_membership(
    cx: &mut Ctx,
    sections: &BTreeMap<SectionId, Section>,
    beats: &BTreeMap<BeatId, Beat>,
) {
    let mut owner: BTreeMap<&BeatId, &SectionId> = BTreeMap::new();
    for (sid, s) in sections {
        for b in &s.beats {
            let at = format!("sections.{sid}");
            if let Some(prev) = owner.insert(b, sid) {
                cx.err(
                    "structure.yaml",
                    &at,
                    format!("节拍 {b} 同时属于 {prev} 和 {sid}"),
                    None,
                );
            }
            if !beats.contains_key(b) {
                cx.err(
                    "structure.yaml",
                    &at,
                    format!("节拍 {b} 在 content.yaml 中不存在"),
                    None,
                );
            }
        }
    }
    for b in beats.keys() {
        if !owner.contains_key(b) {
            cx.err(
                "content.yaml",
                &format!("beats.{b}"),
                "节拍不属于任何段落",
                Some("在 structure.yaml 对应段落的 beats 中加入它"),
            );
        }
    }
}

fn valid_author(by: &str) -> bool {
    by == "human" || by == "ai" || by.starts_with("ai:")
}

fn anchor_spec(
    cx: &mut Ctx,
    file: &str,
    at: &str,
    a: &raw::Anchor,
    fps: &Fps,
    tts: &BTreeMap<NarrationId, TtsEntry>,
    media: &Media,
) -> Option<AnchorSpec> {
    let anchor = cx.id(file, &format!("{at}.at"), Anchor::parse(&a.at, fps))?;
    let ok = match &anchor {
        Anchor::Word(w) => check_word(cx, file, at, w, tts),
        Anchor::Event(e) => {
            let found = media.events.contains_key(e);
            if !found {
                cx.err(file, at, format!("事件 {e} 不在素材索引中"), None);
            }
            found
        }
        Anchor::Mark(m) => {
            let found = media.marks.contains_key(m);
            if !found {
                cx.err(
                    file,
                    at,
                    format!("标记 {m} 不在素材索引中"),
                    Some("在 media/index.yaml 的 marks 里添加"),
                );
            }
            found
        }
        Anchor::Offset(s, off) => match media.shots.get(s) {
            None => {
                cx.err(file, at, format!("镜头 {s} 不在素材索引中"), None);
                false
            }
            Some(shot) if *off < Tick::ZERO || *off >= shot.duration() => {
                cx.err(file, at, "偏移超出镜头长度", None);
                false
            }
            Some(_) => true,
        },
        Anchor::Bar(b) => match media.music.get(&b.music) {
            None => {
                cx.err(file, at, format!("音乐 {} 不在素材索引中", b.music), None);
                false
            }
            Some(m) if b.bar > m.bars || b.beat > m.meter => {
                cx.err(
                    file,
                    at,
                    format!("{} 只有 {} 小节、每小节 {} 拍", b.music, m.bars, m.meter),
                    None,
                );
                false
            }
            Some(_) => true,
        },
    };
    let offset = match a.offset.as_deref() {
        None => Tick::ZERO,
        Some(s) => cx.dur(file, &format!("{at}.offset"), s, fps)?,
    };
    ok.then_some(AnchorSpec { at: anchor, offset })
}

/// `S2.b1.visual[1]` / `S2.b1.voice` → （节拍, 元素）。
fn parse_target(s: &str) -> Option<(BeatId, Slot)> {
    if let Some(beat) = s.strip_suffix(".voice") {
        return BeatId::parse(beat).ok().map(|b| (b, Slot::Voice));
    }
    let (beat, rest) = s.split_once(".visual[")?;
    let idx = rest.strip_suffix(']')?;
    if idx.is_empty() || !idx.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let i: usize = idx.parse().ok()?;
    BeatId::parse(beat).ok().map(|b| (b, Slot::Visual(i)))
}

fn yaml_scalar(v: &serde_yaml_ng::Value) -> Option<String> {
    match v {
        serde_yaml_ng::Value::String(s) => Some(s.clone()),
        serde_yaml_ng::Value::Number(n) => Some(n.to_string()),
        serde_yaml_ng::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn parse_patch(cx: &mut Ctx, at: &str, v: &serde_yaml_ng::Value) -> Option<Patch> {
    const F: &str = "overrides.yaml";
    let serde_yaml_ng::Value::Mapping(m) = v else {
        cx.err(
            F,
            at,
            "patch 必须是映射",
            Some("例如 {cut: in} 或 {exposure: \"+0.3\"}"),
        );
        return None;
    };
    let mut attrs = BTreeMap::new();
    for (k, x) in m {
        let (Some(k), Some(x)) = (yaml_scalar(k), yaml_scalar(x)) else {
            cx.err(F, at, "patch 的键和值都必须是标量", None);
            return None;
        };
        attrs.insert(k, x);
    }
    match attrs.get("cut").map(String::as_str) {
        None => Some(Patch::Attrs(attrs)),
        Some(edge) if attrs.len() > 1 => {
            cx.err(
                F,
                at,
                format!("cut: {edge} 不能和其他属性写在同一个补丁里"),
                None,
            );
            None
        }
        Some("in") => Some(Patch::CutIn),
        Some("out") => Some(Patch::CutOut),
        Some(other) => {
            cx.err(
                F,
                at,
                format!("未知的 cut `{other}`"),
                Some("可选：in、out"),
            );
            None
        }
    }
}

fn build_overrides(
    cx: &mut Ctx,
    raw: BTreeMap<String, raw::Override>,
    fps: &Fps,
    tts: &BTreeMap<NarrationId, TtsEntry>,
    media: &Media,
    beats: &BTreeMap<BeatId, Beat>,
) -> BTreeMap<OverrideId, Override> {
    const F: &str = "overrides.yaml";
    let mut out = BTreeMap::new();
    for (k, o) in raw {
        let Some(id) = cx.id(F, &k, OverrideId::parse(&k)) else {
            continue;
        };
        let Some(anchor) = anchor_spec(cx, F, &format!("{k}.anchor"), &o.anchor, fps, tts, media)
        else {
            continue;
        };
        let mut alt = Vec::new();
        for (i, a) in o.alt.iter().enumerate() {
            if let Some(s) = anchor_spec(cx, F, &format!("{k}.alt[{i}]"), a, fps, tts, media) {
                alt.push(s);
            }
        }
        let target = match parse_target(&o.target) {
            Some((beat, slot)) => match beats.get(&beat) {
                None => {
                    cx.err(
                        F,
                        &format!("{k}.target"),
                        format!("节拍 {beat} 不存在"),
                        None,
                    );
                    None
                }
                Some(b) => {
                    let ok = match slot {
                        Slot::Voice => b.voice.is_some(),
                        Slot::Visual(i) => i < b.visual.len(),
                    };
                    if !ok {
                        cx.err(
                            F,
                            &format!("{k}.target"),
                            format!("`{}` 在节拍里不存在", o.target),
                            None,
                        );
                    }
                    ok.then_some((beat, slot))
                }
            },
            None => {
                cx.err(
                    F,
                    &format!("{k}.target"),
                    format!("无法解析目标 `{}`", o.target),
                    Some("例如 S2.b1.visual[1] 或 S2.b1.voice"),
                );
                None
            }
        };
        let patch = parse_patch(cx, &format!("{k}.patch"), &o.patch);
        if !valid_author(&o.by) {
            cx.err(
                F,
                &format!("{k}.by"),
                format!("未知作者 `{}`", o.by),
                Some("可选：human、ai、ai:<名字>"),
            );
        }
        let (Some((beat, slot)), Some(patch)) = (target, patch) else {
            continue;
        };
        out.insert(
            id,
            Override {
                anchor,
                alt,
                target: o.target,
                beat,
                slot,
                patch,
                by: o.by,
            },
        );
    }
    out
}

fn parse_scope(
    cx: &mut Ctx,
    k: &str,
    v: &serde_yaml_ng::Value,
    sections: &BTreeMap<SectionId, Section>,
    beats: &BTreeMap<BeatId, Beat>,
) -> Option<RuleScope> {
    const F: &str = "rules.yaml";
    let at = format!("{k}.scope");
    let serde_yaml_ng::Value::Mapping(m) = v else {
        cx.err(
            F,
            &at,
            "scope 必须是映射",
            Some("例如 {section: S2, role: b-roll}"),
        );
        return None;
    };
    let mut scope = RuleScope::default();
    let mut ok = true;
    for (key, val) in m {
        let (Some(key), Some(val)) = (yaml_scalar(key), yaml_scalar(val)) else {
            cx.err(F, &at, "scope 的键和值都必须是标量", None);
            ok = false;
            continue;
        };
        let kat = format!("{at}.{key}");
        match key.as_str() {
            "section" => match cx.id(F, &kat, SectionId::parse(&val)) {
                Some(s) if sections.contains_key(&s) => scope.section = Some(s),
                Some(s) => {
                    cx.err(F, &kat, format!("段落 {s} 不存在"), None);
                    ok = false;
                }
                None => ok = false,
            },
            "beat" => match cx.id(F, &kat, BeatId::parse(&val)) {
                Some(b) if beats.contains_key(&b) => scope.beat = Some(b),
                Some(b) => {
                    cx.err(F, &kat, format!("节拍 {b} 不存在"), None);
                    ok = false;
                }
                None => ok = false,
            },
            "role" => match val.as_str() {
                "a-roll" => scope.role = Some(Role::ARoll),
                "b-roll" => scope.role = Some(Role::BRoll),
                other => {
                    cx.err(
                        F,
                        &kat,
                        format!("未知角色 `{other}`"),
                        Some("可选：a-roll、b-roll"),
                    );
                    ok = false;
                }
            },
            other => {
                cx.err(
                    F,
                    &kat,
                    format!("未知的范围 `{other}`"),
                    Some("可选：section、beat、role"),
                );
                ok = false;
            }
        }
    }
    if let (Some(s), Some(b)) = (&scope.section, &scope.beat) {
        if !sections[s].beats.contains(b) {
            cx.err(F, &at, format!("节拍 {b} 不属于段落 {s}"), None);
            ok = false;
        }
    }
    ok.then_some(scope)
}

fn parse_action(cx: &mut Ctx, k: &str, v: &serde_yaml_ng::Value) -> Option<RuleAction> {
    let at = format!("{k}.do");
    if let serde_yaml_ng::Value::Mapping(m) = v {
        if m.len() == 1 {
            if let Some((key, val)) = m.iter().next() {
                if yaml_scalar(key).as_deref() == Some("cut_on")
                    && yaml_scalar(val).as_deref() == Some("beat.strong")
                {
                    return Some(RuleAction::CutOnStrongBeat);
                }
            }
        }
    }
    cx.err(
        "rules.yaml",
        &at,
        "不支持的规则动作",
        Some("阶段 0 只支持 do: {cut_on: beat.strong}"),
    );
    None
}

fn build_rules(
    cx: &mut Ctx,
    raw: BTreeMap<String, raw::Rule>,
    sections: &BTreeMap<SectionId, Section>,
    beats: &BTreeMap<BeatId, Beat>,
    overrides: &BTreeMap<OverrideId, Override>,
) -> BTreeMap<RuleId, Rule> {
    const F: &str = "rules.yaml";
    let mut out = BTreeMap::new();
    for (k, r) in raw {
        let Some(id) = cx.id(F, &k, RuleId::parse(&k)) else {
            continue;
        };
        let scope = parse_scope(cx, &k, &r.scope, sections, beats);
        let action = parse_action(cx, &k, &r.action);
        if !valid_author(&r.by) {
            cx.err(
                F,
                &format!("{k}.by"),
                format!("未知作者 `{}`", r.by),
                Some("可选：human、ai、ai:<名字>"),
            );
        }
        let mut examples = Vec::new();
        for (i, e) in r.examples.iter().enumerate() {
            let at = format!("{k}.examples[{i}]");
            if let Some(o) = cx.id(F, &at, OverrideId::parse(e)) {
                if overrides.contains_key(&o) {
                    examples.push(o);
                } else {
                    cx.err(F, &at, format!("补丁 {o} 不存在"), None);
                }
            }
        }
        if let (Some(scope), Some(action)) = (scope, action) {
            out.insert(
                id,
                Rule {
                    scope,
                    action,
                    by: r.by,
                    examples,
                },
            );
        }
    }
    out
}

fn build_frozen(
    cx: &mut Ctx,
    src: &SourceSet,
    sections: &BTreeMap<SectionId, Section>,
) -> BTreeMap<SectionId, Frozen> {
    let names: Vec<String> = src
        .iter()
        .map(|(n, _)| n.to_string())
        .filter(|n| is_frozen_file(n))
        .collect();
    let mut out = BTreeMap::new();
    for name in names {
        let Some(f) = parse_json::<raw::Frozen>(src, cx, &name, true) else {
            continue;
        };
        let stem = &name["frozen/".len()..name.len() - ".json".len()];
        if f.format != 1 {
            cx.err(
                &name,
                "format",
                format!("不支持的格式版本 {}", f.format),
                None,
            );
            continue;
        }
        let Some(sid) = cx.id(&name, "section", SectionId::parse(&f.section)) else {
            continue;
        };
        if sid.as_str() != stem {
            cx.err(
                &name,
                "section",
                format!("文件名是 {stem}，内容写的是 {sid}"),
                None,
            );
            continue;
        }
        let Some(sec) = sections.get(&sid) else {
            cx.err(
                &name,
                "section",
                format!("段落 {sid} 不存在"),
                Some("删除这个冻结文件，或用 clip unfreeze"),
            );
            continue;
        };
        if f.dur <= 0 {
            cx.err(&name, "dur", "冻结段的时长必须为正", None);
            continue;
        }
        let mut clips = Vec::new();
        let mut ok = true;
        for (i, c) in f.clips.iter().enumerate() {
            let at = format!("clips[{i}]");
            let Some(origin) = cx.id(&name, &format!("{at}.origin"), BeatId::parse(&c.origin))
            else {
                ok = false;
                continue;
            };
            if !sec.beats.contains(&origin) {
                cx.err(&name, &at, format!("节拍 {origin} 不属于段落 {sid}"), None);
                ok = false;
            }
            if !["A1", "V1", "V2"].contains(&c.track.as_str()) {
                cx.err(
                    &name,
                    &format!("{at}.track"),
                    format!("未知轨道 `{}`", c.track),
                    Some("可选：A1、V1、V2"),
                );
                ok = false;
            }
            if c.rec_in < 0 || c.rec_in > c.rec_out || c.rec_out > f.dur || c.src_in > c.src_out {
                cx.err(
                    &name,
                    &at,
                    "片段时间不合法（超出冻结段，或入点晚于出点）",
                    None,
                );
                ok = false;
            }
            clips.push(FrozenClip {
                id: c.id.clone(),
                origin,
                track: c.track.clone(),
                src: c.src.clone(),
                src_in: Tick(c.src_in),
                src_out: Tick(c.src_out),
                rec_in: Tick(c.rec_in),
                rec_out: Tick(c.rec_out),
                attrs: c.attrs.clone(),
                patches: c.patches.clone(),
                rules: c.rules.clone(),
            });
        }
        if ok {
            out.insert(
                sid,
                Frozen {
                    dur: Tick(f.dur),
                    solver: f.solver,
                    clips,
                },
            );
        }
    }
    out
}

fn build_solver_lock(cx: &mut Ctx, l: raw::SolverLock) -> Option<SolverLock> {
    if l.format != 1 {
        cx.err(
            SOLVER_LOCK,
            "format",
            format!("不支持的格式版本 {}", l.format),
            None,
        );
        return None;
    }
    let mut zones = BTreeMap::new();
    for (k, h) in l.zones {
        if let Some(sid) = cx.id(SOLVER_LOCK, &format!("zones.{k}"), SectionId::parse(&k)) {
            zones.insert(sid, h);
        }
    }
    Some(SolverLock {
        solver: l.solver,
        zones,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 最小可加载工程（与 `clip init` 骨架同款），只换 media/index.yaml 的内容。
    fn minimal_src(index_yaml: &str) -> SourceSet {
        let mut src = SourceSet::default();
        src.insert(
            "project.yaml",
            "format: 1\nfps: 25\nsample_rate: 48000\nsolver: \"0.0.1\"\n".to_string(),
        );
        src.insert(
            "intent.yaml",
            "goal: 测试\nduration: {target: 1s, tol: 10%}\nmust: []\nforbid: []\n".to_string(),
        );
        src.insert(
            "structure.yaml",
            "sequence: [S1]\nsections:\n  S1:\n    role: opening\n    beats: [S1.b1]\n".to_string(),
        );
        src.insert(
            "content.yaml",
            "beats:\n  S1.b1:\n    pause: {after: 1s, flex: 0.5s..2s}\n".to_string(),
        );
        src.insert("narration.yaml", "{}\n".to_string());
        src.insert("media/index.yaml", index_yaml.to_string());
        src.insert(
            "locks/tts.lock.json",
            "{\n  \"entries\": {},\n  \"format\": 1\n}\n".to_string(),
        );
        src
    }

    #[test]
    fn tts_lock_with_failed_check_and_asr_text_loads() {
        // D124：resynth 在 asr_permille < 100 时写 failed_check: true（D112），
        // 在转录成功时写 asr_text（D120）；load 的 raw::Tts 必须接受这两个
        // 字段，否则带失败档的锁会让整个工程加载失败。
        let mut src = minimal_src("shots: {}\nevents: {}\nmusic: {}\nmarks: {}\n");
        src.insert(
            "narration.yaml",
            "\"n:S1.1\": {text: 你好世界, voice: narrator}\n".to_string(),
        );
        src.insert(
            "locks/tts.lock.json",
            "{\n  \"entries\": {\n    \"n:S1.1\": {\"audio\": \"gen/n-S1.1.wav\", \"dur\": 705600000, \"hash\": \"mimo:abc\", \"words\": [{\"i\": 1, \"t0\": 0, \"t1\": 705600000, \"txt\": \"你好世界\"}], \"asr_permille\": 50, \"asr_text\": \"你好世界\", \"failed_check\": true}\n  },\n  \"format\": 1\n}\n".to_string(),
        );
        let p = load(&src).unwrap();
        assert!(p.tts.contains_key(&NarrationId::parse("n:S1.1").unwrap()));
    }

    #[test]
    fn media_accepts_new_optional_fields() {
        let src = minimal_src(
            "shots:\n  \"shot:A.1\": {src: media/a.mp4, in: 0s, out: 20s, desc: {景别: 中, 主体: 主持人, 动作: 讲述, 环境: 演播室}, quality: {blur: 120.5, shake: 0.3, luma: 110, clipped: 0.01}, words: [{at: 1.2s, text: 你好}, {at: 1.5s, text: 世界}]}\nevents: {}\nmusic: {}\nmarks: {}\nanalysis: {tool: clip-ingest, asr: faster-whisper small}\nsources: {media/a.mp4: abcdef0123456789}\n",
        );
        let p = load(&src).unwrap();
        let shot = &p.media.shots[&ShotId::parse("shot:A.1").unwrap()];
        assert!((shot.quality.as_ref().unwrap().blur - 120.5).abs() < 1e-9);
        assert!((shot.quality.as_ref().unwrap().clipped - 0.01).abs() < 1e-9);
        assert_eq!(shot.words.len(), 2);
        assert_eq!(shot.words[0].text, "你好");
        assert_eq!(p.media.analysis["tool"], "clip-ingest");
        assert_eq!(p.media.sources["media/a.mp4"], "abcdef0123456789");
    }

    #[test]
    fn media_words_outside_shot_are_rejected() {
        let src = minimal_src(
            "shots:\n  \"shot:A.1\": {src: media/a.mp4, in: 0s, out: 20s, words: [{at: 25s, text: 你好}]}\nevents: {}\nmusic: {}\nmarks: {}\n",
        );
        let err = load(&src).unwrap_err();
        assert!(
            err.0
                .iter()
                .any(|e| e.message.contains("词时间必须在镜头的 in/out 之间")),
            "{err}"
        );
    }

    #[test]
    fn media_without_new_fields_still_loads() {
        let src = minimal_src(
            "shots:\n  \"shot:A.1\": {src: media/a.mp4, in: 0s, out: 20s}\nevents: {}\nmusic: {}\nmarks: {}\n",
        );
        let p = load(&src).unwrap();
        let shot = &p.media.shots[&ShotId::parse("shot:A.1").unwrap()];
        assert!(shot.quality.is_none());
        assert!(shot.words.is_empty());
        assert!(p.media.analysis.is_empty());
        assert!(p.media.sources.is_empty());
    }

    // ---- U4：`{gen:}` 引用解析 ----

    /// 带 `{gen:}` 引用的最小工程：S1.b1 一个 visual + 一个 music。
    const GEN_INDEX: &str = "shots:\n  \"shot:A.1\": {src: media/a.mp4, in: 0s, out: 20s, desc: {景别: 中, 主体: 主持人, 动作: 讲述, 环境: 演播室}}\n  \"shot:B.2\": {src: media/b.mp4, in: 3s, out: 5.5s, desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}}\nevents: {}\nmusic:\n  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\n  M2: {src: media/m2.wav, bpm: 100, meter: 4, first_bar: 0s, bars: 24}\nmarks: {}\nsources: {media/a.mp4: aaaa000000000000, media/b.mp4: bbbb111111111111, media/m1.wav: cccc222222222222, media/m2.wav: dddd333333333333}\n";

    const GEN_CONTENT_BOTH: &str = "beats:\n  S1.b1:\n    visual:\n      - {gen: \"gen:vid.S1.1\", role: a-roll}\n    music: {gen: \"gen:mus.S1\", fit: bars}\n    pause: {after: 1s, flex: 0.5s..2s}\n";

    /// 只有 visual 引用、没有 music 槽位的 content（D127 孤儿用例：music 锁了但没槽位引用它）。
    const GEN_CONTENT_VISUAL_ONLY: &str = "beats:\n  S1.b1:\n    visual:\n      - {gen: \"gen:vid.S1.1\", role: a-roll}\n    pause: {after: 1s, flex: 0.5s..2s}\n";

    const GEN_CONTENT_DIRECT: &str = "beats:\n  S1.b1:\n    visual:\n      - {shot: \"shot:B.2\", role: a-roll}\n    music: {cue: M1, fit: bars}\n    pause: {after: 1s, flex: 0.5s..2s}\n";

    fn gen_src(
        content: &str,
        gens: Option<&str>,
        lock: Option<&str>,
        images: Option<&str>,
    ) -> SourceSet {
        let mut src = SourceSet::default();
        src.insert(
            "project.yaml",
            "format: 1\nfps: 25\nsample_rate: 48000\nsolver: \"0.0.1\"\n".to_string(),
        );
        src.insert(
            "intent.yaml",
            "goal: 测试\nduration: {target: 10s, tol: 10%}\nmust: []\nforbid: []\n".to_string(),
        );
        src.insert(
            "structure.yaml",
            "sequence: [S1]\nsections:\n  S1:\n    role: opening\n    beats: [S1.b1]\n".to_string(),
        );
        src.insert("content.yaml", content.to_string());
        src.insert("narration.yaml", "{}\n".to_string());
        src.insert("media/index.yaml", GEN_INDEX.to_string());
        src.insert(
            "locks/tts.lock.json",
            "{\n  \"entries\": {},\n  \"format\": 1\n}\n".to_string(),
        );
        if let Some(g) = gens {
            src.insert("generators.yaml", g.to_string());
        }
        if let Some(l) = lock {
            src.insert("locks/generate.lock.json", l.to_string());
        }
        if let Some(i) = images {
            src.insert("media/images.yaml", i.to_string());
        }
        src
    }

    /// 不带 generators.yaml 的图片测试源（直接写 `{image: …}`）。
    fn image_src(content: &str, images: &str) -> SourceSet {
        gen_src(content, None, None, Some(images))
    }

    /// 与 `GEN_INDEX` 同值的 `Media`，供 `entry_hash` 用（算锁记录里正确的快照）。
    fn media_for_gen_hash() -> Media {
        let fps = Fps::parse("25").unwrap();
        let mut media = Media::default();
        media.shots.insert(
            ShotId::parse("shot:B.2").unwrap(),
            Shot {
                src: "media/b.mp4".to_string(),
                src_in: parse_duration("3s", Some(&fps)).unwrap(),
                src_out: parse_duration("5.5s", Some(&fps)).unwrap(),
                cut_points: vec![],
                focus: None,
                authorized: None,
                desc: [
                    ("景别".to_string(), "远".to_string()),
                    ("主体".to_string(), "工厂".to_string()),
                    ("动作".to_string(), "静止".to_string()),
                    ("环境".to_string(), "黄昏".to_string()),
                ]
                .into_iter()
                .collect(),
                quality: None,
                words: vec![],
            },
        );
        media.music.insert(
            MusicId::parse("M1").unwrap(),
            Music {
                src: "media/m1.wav".to_string(),
                bpm: 120,
                meter: 4,
                first_bar: Tick::ZERO,
                bars: 16,
                beat: Tick(60 * FLICKS_PER_SECOND / 120),
                loudness_lufs: None,
                true_peak_db: None,
            },
        );
        media
            .sources
            .insert("media/b.mp4".to_string(), "bbbb111111111111".to_string());
        media
            .sources
            .insert("media/m1.wav".to_string(), "cccc222222222222".to_string());
        media
    }

    fn gen_tables_yaml(lock_ref_vid: &str, lock_ref_mus: &str) -> String {
        format!(
            "format: 1\ngenerators:\n  - id: gen:vid.S1.1\n    kind: video\n    status: library_hit\n    candidate: shot:B.2\n    lock_ref: {lock_ref_vid}\n  - id: gen:mus.S1\n    kind: music\n    status: library_hit\n    candidate: M1\n    lock_ref: {lock_ref_mus}\nplaceholders: []\n"
        )
    }

    fn gen_lock_json(vid_hash: &str, mus_hash: &str) -> String {
        serde_json::json!({
            "entries": {
                "gen:vid.S1.1": {"provider": "lib-video", "model": "lib-video", "fingerprint": "lib-video:0000000000000000", "kind": "video", "slot": "S1.b1.visual[0]", "entry_ref": "shot:B.2", "created_by": "human", "entry_hash": vid_hash, "library_version": "0000000000000000", "pick": 1},
                "gen:mus.S1": {"provider": "lib-music", "model": "lib-music", "fingerprint": "lib-music:0000000000000000", "kind": "music", "slot": "S1.b1.music", "entry_ref": "M1", "created_by": "human", "entry_hash": mus_hash, "library_version": "0000000000000000", "pick": 1}
            },
            "format": 1
        })
        .to_string()
    }

    /// 两条都锁定的标准夹具（哈希正确，无漂移警告）。
    fn gen_locked_src(content: &str) -> SourceSet {
        let media = media_for_gen_hash();
        let vid = crate::entry_hash::entry_hash(
            &LibraryEntry::Video(&media.shots[&ShotId::parse("shot:B.2").unwrap()]),
            "shot:B.2",
            &media,
        );
        let mus = crate::entry_hash::entry_hash(
            &LibraryEntry::Music(&media.music[&MusicId::parse("M1").unwrap()]),
            "M1",
            &media,
        );
        let gens = gen_tables_yaml(
            "locks/generate.lock.json#gen:vid.S1.1",
            "locks/generate.lock.json#gen:mus.S1",
        );
        gen_src(content, Some(&gens), Some(&gen_lock_json(&vid, &mus)), None)
    }

    fn beat_id() -> BeatId {
        BeatId::parse("S1.b1").unwrap()
    }

    #[test]
    fn gen_visual_and_music_resolve_to_locked_entries() {
        let p = load(&gen_locked_src(GEN_CONTENT_BOTH)).unwrap();
        assert!(
            p.warnings.is_empty(),
            "哈希正确时不应有警告：{:?}",
            p.warnings
        );
        let b = &p.beats[&beat_id()];
        assert_eq!(b.visual.len(), 1);
        assert_eq!(
            b.visual[0].shot,
            Some(ShotId::parse("shot:B.2").unwrap()),
            "visual {{gen:}} 应解析成锁定的 shot"
        );
        assert_eq!(b.visual[0].role, Role::ARoll);
        assert_eq!(
            b.music.as_ref().unwrap().cue,
            MusicId::parse("M1").unwrap(),
            "music {{gen:}} 应解析成锁定的 cue"
        );
    }

    #[test]
    fn gen_orphan_lock_warns_but_loads() {
        // D127：music 锁已建、但 content.yaml 里没有任何槽位引用它——
        // 只记一条 gen_orphan_lock 警告，不阻塞加载；文案写清条目 id 与建议动作。
        let p = load(&gen_locked_src(GEN_CONTENT_VISUAL_ONLY)).unwrap();
        let orphans: Vec<_> = p
            .warnings
            .iter()
            .filter(|w| w.code == "gen_orphan_lock")
            .collect();
        assert_eq!(orphans.len(), 1, "只应有一条孤儿警告：{:?}", p.warnings);
        assert_eq!(orphans[0].file, "locks/generate.lock.json");
        assert!(
            orphans[0].message.contains("gen:mus.S1"),
            "{}",
            orphans[0].message
        );
        assert!(
            orphans[0].message.contains("孤儿条目"),
            "{}",
            orphans[0].message
        );
        assert!(
            orphans[0].message.contains("clip execute"),
            "建议动作应指去补写引用：{}",
            orphans[0].message
        );
        // 被引用的 visual 条目不应出现在孤儿警告里。
        assert!(
            !p.warnings
                .iter()
                .any(|w| w.code == "gen_orphan_lock" && w.message.contains("gen:vid.S1.1")),
            "{:?}",
            p.warnings
        );
    }

    #[test]
    fn gen_orphan_lock_not_warned_when_all_referenced() {
        // D127 反面：锁里的两条都被 content.yaml 引用时，一条孤儿警告也没有。
        let p = load(&gen_locked_src(GEN_CONTENT_BOTH)).unwrap();
        assert!(
            !p.warnings.iter().any(|w| w.code == "gen_orphan_lock"),
            "{:?}",
            p.warnings
        );
    }

    #[test]
    fn gen_orphan_lock_warns_when_content_has_no_gen_ref_at_all() {
        // D127：content.yaml 里一个 {gen:} 引用都没有、但锁文件有两条记录时，
        // 两条都是孤儿——扫描不依赖“content 里先有引用才读锁表”。
        let p = load(&gen_locked_src(GEN_CONTENT_DIRECT)).unwrap();
        let mut ids: Vec<_> = p
            .warnings
            .iter()
            .filter(|w| w.code == "gen_orphan_lock")
            .map(|w| w.at.clone())
            .collect();
        ids.sort();
        assert_eq!(
            ids,
            vec![
                "entries.gen:mus.S1".to_string(),
                "entries.gen:vid.S1.1".to_string()
            ],
            "{:?}",
            p.warnings
        );
    }

    #[test]
    fn gen_resolved_beat_matches_direct_shot_and_cue() {
        // 同一下游路径：`{gen:}` 解析出的节拍与直接写 shot/cue 的节拍一致。
        let via_gen = load(&gen_locked_src(GEN_CONTENT_BOTH)).unwrap();
        let direct = load(&gen_src(GEN_CONTENT_DIRECT, None, None, None)).unwrap();
        let g = &via_gen.beats[&beat_id()];
        let d = &direct.beats[&beat_id()];
        assert_eq!(g.visual[0].shot, d.visual[0].shot);
        assert_eq!(g.visual[0].role, d.visual[0].role);
        assert_eq!(g.visual[0].fit, d.visual[0].fit);
        assert_eq!(g.music.as_ref().unwrap().cue, d.music.as_ref().unwrap().cue);
        assert_eq!(g.music.as_ref().unwrap().fit, d.music.as_ref().unwrap().fit);
    }

    #[test]
    fn gen_unlocked_is_rejected_with_execute_hint() {
        let gens = gen_tables_yaml("null", "locks/generate.lock.json#gen:mus.S1");
        let media = media_for_gen_hash();
        let mus = crate::entry_hash::entry_hash(
            &LibraryEntry::Music(&media.music[&MusicId::parse("M1").unwrap()]),
            "M1",
            &media,
        );
        let src = gen_src(
            GEN_CONTENT_BOTH,
            Some(&gens),
            Some(&gen_lock_json("0000000000000000", &mus)),
            None,
        );
        let err = load(&src).unwrap_err();
        assert!(
            err.0.iter().any(|e| e.message.contains("gen:vid.S1.1")
                && e.message.contains("还没锁定")
                && e.fix.as_deref().unwrap_or("").contains("clip execute")),
            "{err}"
        );
    }

    #[test]
    fn gen_missing_lock_file_is_rejected() {
        // lock_ref 已指向锁文件，但 SourceSet 里没有锁文件。
        let gens = gen_tables_yaml(
            "locks/generate.lock.json#gen:vid.S1.1",
            "locks/generate.lock.json#gen:mus.S1",
        );
        let src = gen_src(GEN_CONTENT_BOTH, Some(&gens), None, None);
        let err = load(&src).unwrap_err();
        assert!(
            err.0
                .iter()
                .any(|e| e.file == "locks/generate.lock.json" && e.message.contains("不存在")),
            "{err}"
        );
    }

    #[test]
    fn gen_missing_lock_record_is_rejected() {
        let gens = gen_tables_yaml(
            "locks/generate.lock.json#gen:vid.S1.1",
            "locks/generate.lock.json#gen:mus.S1",
        );
        // 锁文件在，但 entries 是空表。
        let src = gen_src(
            GEN_CONTENT_BOTH,
            Some(&gens),
            Some("{\"entries\": {}, \"format\": 1}"),
            None,
        );
        let err = load(&src).unwrap_err();
        assert!(
            err.0
                .iter()
                .any(|e| e.message.contains("锁文件里没有 gen:vid.S1.1 的记录")),
            "{err}"
        );
    }

    #[test]
    fn gen_deleted_entry_is_rejected() {
        let gens = gen_tables_yaml(
            "locks/generate.lock.json#gen:vid.S1.1",
            "locks/generate.lock.json#gen:mus.S1",
        );
        let media = media_for_gen_hash();
        let mus = crate::entry_hash::entry_hash(
            &LibraryEntry::Music(&media.music[&MusicId::parse("M1").unwrap()]),
            "M1",
            &media,
        );
        // 锁记录的 entry_ref 指向库里没有的镜头。
        let lock = serde_json::json!({
            "entries": {
                "gen:vid.S1.1": {"entry_ref": "shot:Z.9", "entry_hash": "aaaaaaaaaaaaaaaa"},
                "gen:mus.S1": {"entry_ref": "M1", "entry_hash": mus}
            },
            "format": 1
        })
        .to_string();
        let src = gen_src(GEN_CONTENT_BOTH, Some(&gens), Some(&lock), None);
        let err = load(&src).unwrap_err();
        assert!(
            err.0
                .iter()
                .any(|e| e.message.contains("shot:Z.9") && e.message.contains("已不在库里")),
            "{err}"
        );
    }

    #[test]
    fn gen_unknown_id_is_rejected() {
        let content = "beats:\n  S1.b1:\n    visual:\n      - {gen: \"gen:vid.S9.9\", role: a-roll}\n    pause: {after: 1s, flex: 0.5s..2s}\n";
        let gens = gen_tables_yaml(
            "locks/generate.lock.json#gen:vid.S1.1",
            "locks/generate.lock.json#gen:mus.S1",
        );
        let src = gen_src(content, Some(&gens), Some(&gen_lock_json("a", "b")), None);
        let err = load(&src).unwrap_err();
        assert!(
            err.0
                .iter()
                .any(|e| e.message.contains("gen:vid.S9.9") && e.message.contains("没有对应条目")),
            "{err}"
        );
    }

    #[test]
    fn gen_mixed_with_shot_or_cue_is_rejected() {
        let content = "beats:\n  S1.b1:\n    visual:\n      - {shot: \"shot:B.2\", gen: \"gen:vid.S1.1\", role: a-roll}\n    music: {cue: M1, gen: \"gen:mus.S1\", fit: bars}\n    pause: {after: 1s, flex: 0.5s..2s}\n";
        let src = gen_locked_src(content);
        let err = load(&src).unwrap_err();
        assert!(
            err.0
                .iter()
                .any(|e| e.message.contains("只能写 shot:、image:、gen: 中的一个")),
            "{err}"
        );
        assert!(
            err.0
                .iter()
                .any(|e| e.message.contains("同时写了 cue: 与 gen:")),
            "{err}"
        );
    }

    #[test]
    fn gen_image_entry_in_visual_resolves_to_image() {
        // U24，D90：`{gen:}` 锁向图片时解析到图片（不再拒绝）。
        let content = "beats:\n  S1.b1:\n    visual:\n      - {gen: \"gen:img.S1.1\", role: a-roll, fit: fixed, len: 2s}\n    pause: {after: 1s, flex: 0.5s..2s}\n";
        let gens = "format: 1\ngenerators:\n  - id: gen:img.S1.1\n    kind: image\n    status: library_hit\n    candidate: img:factory\n    lock_ref: locks/generate.lock.json#gen:img.S1.1\nplaceholders: []\n";
        let lock = serde_json::json!({
            "entries": {"gen:img.S1.1": {"entry_ref": "img:factory", "entry_hash": "aaaaaaaaaaaaaaaa"}},
            "format": 1
        })
        .to_string();
        let images = "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    authorized: true\n";
        let src = gen_src(content, Some(gens), Some(&lock), Some(images));
        let p = load(&src).unwrap();
        let vis = &p.beats[&BeatId::parse("S1.b1").unwrap()].visual[0];
        assert_eq!(vis.shot, None);
        assert_eq!(vis.image, Some(ImageId::parse("img:factory").unwrap()));
        assert_eq!(vis.fit, Fit::Fixed);
    }

    #[test]
    fn direct_image_visual_loads_and_rigid_is_rejected() {
        // U24，D90/D91：槽位可直接写 `{image: img:factory}`；rigid 图片拒绝。
        let images = "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    authorized: true\n";
        let direct = "beats:\n  S1.b1:\n    visual:\n      - {image: img:factory, role: b-roll, fit: fixed, len: 2s}\n    pause: {after: 1s, flex: 0.5s..2s}\n";
        let src = image_src(direct, images);
        let p = load(&src).unwrap();
        let vis = &p.beats[&BeatId::parse("S1.b1").unwrap()].visual[0];
        assert_eq!(vis.image, Some(ImageId::parse("img:factory").unwrap()));
        let rigid = "beats:\n  S1.b1:\n    visual:\n      - {image: img:factory, role: b-roll, fit: rigid}\n    pause: {after: 1s, flex: 0.5s..2s}\n";
        let err = load(&image_src(rigid, images)).unwrap_err();
        assert!(
            err.0
                .iter()
                .any(|e| e.message.contains("fit: rigid 不适用")),
            "{err}"
        );
    }

    #[test]
    fn image_only_beat_without_duration_source_is_rejected() {
        // U24，D91：节拍里只有 fill 图片、没有旁白/视频/fixed 时，时长无人定 → 拒绝。
        let images = "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    authorized: true\n";
        let fill_only = "beats:\n  S1.b1:\n    visual:\n      - {image: img:factory, role: b-roll}\n    pause: {after: 1s, flex: 0.5s..2s}\n";
        let err = load(&image_src(fill_only, images)).unwrap_err();
        assert!(
            err.0.iter().any(|e| e.message.contains("只有图片画面")),
            "{err}"
        );
        // 同一节拍给 fixed + len 就放行。
        let fixed = "beats:\n  S1.b1:\n    visual:\n      - {image: img:factory, role: b-roll, fit: fixed, len: 3s}\n    pause: {after: 1s, flex: 0.5s..2s}\n";
        let p = load(&image_src(fixed, images)).unwrap();
        assert_eq!(
            p.beats[&BeatId::parse("S1.b1").unwrap()].visual[0].fit,
            Fit::Fixed
        );
    }

    #[test]
    fn unauthorized_image_is_rejected_at_load() {
        // U24，D91：authorized=false 的图片 load 时直接拒绝。
        let images = "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    authorized: false\n";
        let content = "beats:\n  S1.b1:\n    visual:\n      - {image: img:factory, role: b-roll, fit: fixed, len: 2s}\n    pause: {after: 1s, flex: 0.5s..2s}\n";
        let err = load(&image_src(content, images)).unwrap_err();
        assert!(
            err.0.iter().any(|e| e.message.contains("已授权失效")),
            "{err}"
        );
    }

    #[test]
    fn visual_shot_and_image_mixed_is_rejected() {
        // U24，D90：同一槽位同时写 shot: 与 image: 拒绝（三选一）。
        let images = "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    authorized: true\n";
        let content = "beats:\n  S1.b1:\n    visual:\n      - {shot: shot:A.1, image: img:factory, role: b-roll}\n    pause: {after: 1s, flex: 0.5s..2s}\n";
        let err = load(&image_src(content, images)).unwrap_err();
        assert!(
            err.0
                .iter()
                .any(|e| e.message.contains("只能写 shot:、image:、gen: 中的一个")),
            "{err}"
        );
    }

    #[test]
    fn gen_drift_warns_but_compiles_with_locked_entry() {
        let media = media_for_gen_hash();
        let mus = crate::entry_hash::entry_hash(
            &LibraryEntry::Music(&media.music[&MusicId::parse("M1").unwrap()]),
            "M1",
            &media,
        );
        let gens = gen_tables_yaml(
            "locks/generate.lock.json#gen:vid.S1.1",
            "locks/generate.lock.json#gen:mus.S1",
        );
        // video 的哈希故意写错（库条目已变），music 的写对。
        let src = gen_src(
            GEN_CONTENT_BOTH,
            Some(&gens),
            Some(&gen_lock_json("0000000000000000", &mus)),
            None,
        );
        let p = load(&src).unwrap();
        assert_eq!(
            p.beats[&beat_id()].visual[0].shot,
            Some(ShotId::parse("shot:B.2").unwrap()),
            "漂移不阻塞：仍用锁定的旧版引用"
        );
        assert!(
            p.warnings.iter().any(|w| w.code == "gen_entry_drifted"
                && w.message.contains("gen:vid.S1.1")
                && w.message.contains("shot:B.2")),
            "漂移须记一条 warning：{:?}",
            p.warnings
        );
        assert!(
            p.warnings
                .iter()
                .all(|w| w.code != "gen_entry_drifted" || !w.message.contains("gen:mus.S1")),
            "没漂移的 music 不应有漂移警告：{:?}",
            p.warnings
        );
    }

    #[test]
    fn gen_missing_entry_hash_warns_but_compiles() {
        let media = media_for_gen_hash();
        let vid = crate::entry_hash::entry_hash(
            &LibraryEntry::Video(&media.shots[&ShotId::parse("shot:B.2").unwrap()]),
            "shot:B.2",
            &media,
        );
        let gens = gen_tables_yaml(
            "locks/generate.lock.json#gen:vid.S1.1",
            "locks/generate.lock.json#gen:mus.S1",
        );
        // music 的锁记录没有 entry_hash：无法判定漂移，警告后继续。
        let lock = serde_json::json!({
            "entries": {
                "gen:vid.S1.1": {"entry_ref": "shot:B.2", "entry_hash": vid},
                "gen:mus.S1": {"entry_ref": "M1"}
            },
            "format": 1
        })
        .to_string();
        let src = gen_src(GEN_CONTENT_BOTH, Some(&gens), Some(&lock), None);
        let p = load(&src).unwrap();
        assert!(
            p.warnings
                .iter()
                .any(|w| w.code == "gen_entry_hash_missing" && w.message.contains("gen:mus.S1")),
            "{:?}",
            p.warnings
        );
    }

    #[test]
    fn load_for_execute_ignores_unresolved_gen() {
        // 未锁定的 gen 引用：严格 load 拒绝，execute 专用入口放行（它只读库）。
        // 槽位保留（补丁按槽位寻址），shot/cue 填结构占位：候选条目就是将要
        // 锁定的那条（gen_tables_yaml 里 candidate 写了 shot:B.2 / M1）。
        let gens = gen_tables_yaml("null", "null");
        let src = gen_src(GEN_CONTENT_BOTH, Some(&gens), None, None);
        let err = load(&src).unwrap_err();
        assert!(
            err.0.iter().any(|e| e.message.contains("还没锁定")),
            "{err}"
        );
        let p = load_for_execute(&src).unwrap();
        assert_eq!(
            p.beats[&beat_id()].visual[0].shot,
            Some(ShotId::parse("shot:B.2").unwrap()),
            "占位 id 取候选条目"
        );
        assert_eq!(
            p.beats[&beat_id()].music.as_ref().unwrap().cue,
            MusicId::parse("M1").unwrap(),
            "占位 id 取候选条目"
        );
        assert_eq!(p.media.shots.len(), 2, "库照常读到");
        assert_eq!(p.media.music.len(), 2);
    }

    #[test]
    fn generators_yaml_ignored_without_gen_refs() {
        // 没有 `{gen:}` 引用的工程：generators.yaml 即使损坏也不影响加载（懒读）。
        let mut src = gen_src(GEN_CONTENT_DIRECT, None, None, None);
        src.insert("generators.yaml", "这不是合法的 YAML：[[[".to_string());
        src.insert("locks/generate.lock.json", "这不是合法的 JSON".to_string());
        let p = load(&src).unwrap();
        assert_eq!(
            p.beats[&beat_id()].visual[0].shot,
            Some(ShotId::parse("shot:B.2").unwrap())
        );
        assert!(p.warnings.is_empty());
    }

    #[test]
    fn gen_malformed_generators_yaml_is_rejected() {
        // Tab 缩进是非法的 YAML，解析必须失败（不是“缺 generators 序列”）。
        let src = gen_src(
            GEN_CONTENT_BOTH,
            Some("format: 1\ngenerators:\n\t- id: gen:vid.S1.1\n"),
            None,
            None,
        );
        let err = load(&src).unwrap_err();
        assert!(
            err.0
                .iter()
                .any(|e| e.file == "generators.yaml" && e.message.contains("解析失败")),
            "{err}"
        );
    }
}

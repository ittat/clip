//! 入库（阶段 6 C-M1，设计 §4）：`clip ingest <工程目录> <视频/音乐文件>...`。
//!
//! 链路：ffmpeg 镜头切分 → faster-whisper 转写（词级时间戳）→ 逐镜头 VLM 描述
//! → 画质评分 → 可剪点与事件锚点 → 写 `media/index.yaml`（不再手写）。
//! 音乐文件入库时算节拍与小节线（供 §6.9 music.snap）。
//!
//! 分工（各写自己的文件，互不碰）：
//! - `segments`：ffmpeg 切分/抽帧、ASR、可剪点、事件、画质原始指标。
//! - `vlm`：Nemotron 视觉模型 provider 包（Magpie 免费档）。
//! - `music`：音乐节拍检测（numpy 谱通量 + 自相关，`scripts/music_beats.py`）。
//! - `index`：`media/index.yaml` 生成与重跑合并。
//! - 本文件（`mod`）：编排 `run_ingest` + 共享类型 + 确定性 helpers。
//!
//! 原则（设计 §1）：③ 看是一次性成本——重跑同一份素材直接复用旧结果
//!（前提是真看过：分析失败无产出不算，D118），不重复调模型；④ 能确定的事交给程序——ID、归一化、合并规则全是确定函数；
//! ⑤ 每条事实只有一个主人——描述只进 index，锚点只按素材坐标。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;

use self::index::{
    check_license, check_risk, check_source_platform, derive_risk, IndexEvent, IndexImage,
    IndexMark, IndexMusic, IndexShot, IndexWord, Provenance,
};
use self::vectors::{VectorEntry, VectorStore};

pub mod emb;
pub mod index;
pub mod music;
pub mod segments;
pub mod vectors;
pub mod vlm;

/// 一个镜头的入库草稿（segments 产，vlm 填 desc，index 落盘）。
#[derive(Clone, Debug, Default)]
pub struct ShotDraft {
    /// 复制进工程后的相对路径，如 `media/arkansas_hailstorm.mp4`。
    pub src_file: String,
    /// 文件词干（清洗后），如 `arkansas_hailstorm`。
    pub stem: String,
    /// 镜头序号（从 1 起，按时间顺序）。
    pub index: usize,
    pub start_s: f64,
    pub end_s: f64,
    /// 抽帧路径（3 帧，25%/50%/75% 处，768px 宽 JPEG），vlm 用。
    pub frames: Vec<PathBuf>,
    /// 画面简述（景别/主体/动作/环境）。无 VLM 且无人填时为空。
    pub desc: BTreeMap<String, String>,
    pub desc_source: DescSource,
    /// 该镜头内的词（素材坐标秒，whisper 词级时间戳）。
    pub words: Vec<WordDraft>,
    /// 可剪点（素材坐标秒，升序）：ASR 停顿中点。
    pub cut_points_s: Vec<f64>,
    /// 事件锚点（不含人工标记）。
    pub events: Vec<EventDraft>,
    /// 画质原始指标（不做 0-1 聚合，阈值未决——见 index.rs 注释）。
    pub quality: Quality,
}

/// 描述的来源（原则 5：描述只有一个主人，写进索引备查）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DescSource {
    /// VLM 填的。
    Vlm,
    /// 人工填的（--desc 文件）。
    Manual,
    /// 没填。
    #[default]
    None,
}

#[derive(Clone, Debug, Default)]
pub struct WordDraft {
    pub text: String,
    pub start_s: f64,
    pub end_s: f64,
}

#[derive(Clone, Debug)]
pub struct EventDraft {
    /// 事件种别：C-M1 只出 `pause`（ASR 停顿，声音事件）；
    /// `action_end`（动作结束点）无确定检测手段，列为未决，不硬编。
    pub kind: String,
    /// 素材坐标秒。
    pub at_s: f64,
}

/// 画质原始指标（segments 实测，不聚合、不分档）。
#[derive(Clone, Debug, Default)]
pub struct Quality {
    /// 清晰度：拉普拉斯方差（越大越清晰），每镜头取抽帧中位数。
    pub blur: f64,
    /// 抖动：相邻采样帧平均绝对差（越大越抖）。
    pub shake: f64,
    /// 曝光：平均亮度 0-255。
    pub luma: f64,
    /// 过曝/欠曝：亮度 <8 或 >247 的像素占比 0-1。
    pub clipped: f64,
}

/// 音乐入库草稿（music 产，index 落盘）。
#[derive(Clone, Debug)]
pub struct MusicDraft {
    pub src_file: String,
    pub bpm: u32,
    /// 拍号：C-M1 只认 4/4（检测拍号超出范围，列为未决）。
    pub meter: u32,
    pub first_bar_s: f64,
    pub bars: u32,
    /// U13：入库时实测的综合响度（ffmpeg loudnorm `input_i`，LUFS）。
    /// 测不出（无 ffmpeg / 数字静音的 -inf）记 None，检查侧按 NotMeasured 处置。
    pub loudness_lufs: Option<f64>,
    /// U13：入库时实测的真峰（ffmpeg loudnorm `input_tp`，dBTP）。
    pub true_peak_db: Option<f64>,
    /// 检测置信度（自相关峰 prominence，相对值）：低于阈值时不写音乐条目。
    // 合同字段：music 侧产、D 的单测断言；编排侧只认 Ok/Err（置信度门在 D 侧，
    // confidence < 2.0 直接 Err），这里不读它。
    #[allow(dead_code)]
    pub confidence: f64,
}

#[derive(Clone, Debug, Default)]
pub struct IngestOptions {
    /// 不调 VLM（离线/无密钥时）：desc 留空或只用 --desc。
    pub no_vlm: bool,
    /// 不算 embedding：向量留空（离线/无密钥时），之后可用 `clip embed` 回填。
    pub no_emb: bool,
    /// 人工描述文件（JSON：{"shot:<stem>.<n>": {"景别":..,"主体":..,"动作":..,"环境":..}}）。
    pub desc_file: Option<PathBuf>,
    /// 人工标记文件（YAML/JSON 列表：{at: "12.3s", label: goal, by: human}，时间是源文件内秒）。
    pub marks_file: Option<PathBuf>,
    /// 音乐 BPM 人工指定（检测不可靠时的兜底）。
    pub bpm: Option<u32>,
    /// 强制重跑全流程（缺省：同一份素材直接复用旧结果）。
    pub force: bool,
}

/// FNV-1a 64 位（resynth.rs 同款思路）：文件内容哈希，16 位 hex。
/// 用途：重跑判定（同一份素材直接复用）与同名不同文件消歧。只做变更检测，不做安全用途。
pub fn fnv_hash_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// 文件词干清洗成 ID 安全字符：小写 ASCII 字母数字下划线，其余变 `_`，
/// 首字符非字母时补 `m`，空时为 `media`。确定函数，同名输入同名输出。
pub fn sanitize_stem(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    let out = out.trim_matches('_').to_string();
    if out.is_empty() {
        return "media".to_string();
    }
    if out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("m{out}")
    } else {
        out
    }
}

/// 镜头 ID：`shot:<stem>.<n>`（n 从 1 起）。同名不同文件时 C-M1 的 index
/// 在 stem 后加 `-<hash 前 8 位>` 再编号（见 index.rs）。
pub fn shot_id(stem: &str, n: usize) -> String {
    format!("shot:{stem}.{n}")
}

/// 事件 ID：`ev:<stem>.<n>.<k>`（k 从 1 起，按时间顺序）。
/// 与现有 `ev:B.2.1`（shot 后缀 + 序号）同一写法。
pub fn event_id(stem: &str, shot_n: usize, k: usize) -> String {
    format!("ev:{stem}.{shot_n}.{k}")
}

/// 标记 ID：`mk:<stem>.<n>.<label>`（D-9：marks 表，`{shot, at, by}`）。
pub fn mark_id(stem: &str, shot_n: usize, label: &str) -> String {
    format!("mk:{stem}.{shot_n}.{label}")
}

/// 秒数写进 YAML 的格式：两位小数去尾零（`20s`、`4.48s`、`0.65s`）。
/// 与现有 index.yaml（`in: 20s`、`at: 4.48s`）同一写法。
// 骨架原有函数，逻辑不动：十进制舍入是入库边界的显示格式，不是求解器状态，
// 浮点运算只出现在这里（与 music.rs 的模块级 allow 同一口径）。
#[allow(clippy::float_arithmetic, clippy::float_cmp)]
pub fn fmt_dur(s: f64) -> String {
    let v = (s * 100.0).round() / 100.0;
    if v == v.trunc() {
        format!("{}s", v as i64)
    } else {
        let t = format!("{v:.2}");
        format!("{}s", t.trim_end_matches('0').trim_end_matches('.'))
    }
}

/// 景别归一化（验收毛边 1：模型 9/10 写双字口语）。
/// `远景→远、全景→全、中景→中、近景→近、特写→特写`；单字原样；其余返回 None。
/// 确定函数，vlm 与人工描述共用同一入口（原则 5：归一化只有一个主人）。
pub fn normalize_scale(s: &str) -> Option<&'static str> {
    match s.trim() {
        "远" | "远景" => Some("远"),
        "全" | "全景" => Some("全"),
        "中" | "中景" => Some("中"),
        "近" | "近景" => Some("近"),
        "特写" => Some("特写"),
        _ => None,
    }
}

/// VLM 免费档限流 20 次/分钟：镜头之间至少间隔 4 秒。
const VLM_SLEEP: Duration = Duration::from_secs(4);

/// 人工标记文件里的一项（at 是源文件内秒）。
#[derive(Clone, Debug)]
struct ManualMark {
    at_s: f64,
    label: String,
    by: String,
}

/// 一个输入文件的处理结果（合并阶段再写进现有索引）。
struct FileOutcome {
    src_rel: String,
    hash: String,
    reused: bool,
    /// 本轮是否新跑了视频（决定 analysis 的 vlm 键留不留）。
    fresh_video: bool,
    shots: Vec<IndexShot>,
    music: Option<IndexMusic>,
    marks: Vec<IndexMark>,
    /// 本文件的 provenance 行（C-M3 D39/D44）：新跑时写入，复用时只在
    /// 旧行缺失时补（sidecar 带来的行优先于上传缺省）。
    provenance: Option<Provenance>,
}

/// 当前 UTC 时间的 ISO 8601 字符串（`fetched_at` 用；只在入库边界上读时钟，
/// 不进求解器状态，与 `mcp.rs` 的 `now_ms` 同款 allow 口径）。
/// 手写民用历转换（Howard Hinnant 算法），不新增时间库依赖。
#[allow(clippy::disallowed_methods)] // fetched_at 是入库元数据：只在入库时读一次时钟
pub(crate) fn now_iso8601() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86400) as i64;
    let tod = secs % 86400;
    let (hh, mm, ss) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    // days since epoch → y/m/d（Hinnant civil_from_days）。
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

/// provenance sidecar 文件名约定（U14 定夺）：`<输入文件>.provenance.json`，
/// 与输入文件同目录。收集器（`crate::collect`）下载到暂存后把 sidecar 写在
/// 暂存文件旁边；`run_ingest` 入库时读它。用户手动上传也可以在文件旁边放
/// 一个同名 sidecar 声明来源（U10 的轻量入口：只声明，不改分析）。
fn sidecar_path(file: &Path) -> PathBuf {
    let mut s = file.as_os_str().to_owned();
    s.push(".provenance.json");
    PathBuf::from(s)
}

fn sidecar_get_str(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

/// 读 provenance sidecar（JSON，8 字段 + 可选 content_id/tags）：
/// 不存在 = `None`（走上传缺省口径）；存在但解析/枚举非法 = 输入错误。
/// `risk` 由 D31 映射表重算（D41：禁止手写）：sidecar 里写了 risk 但与映射
/// 不符时用映射值并返回一条 warning；`fetched_at` 缺省时填当前时间。
/// 返回 `(provenance, Option<warning>)`。
fn read_sidecar(file: &Path) -> Result<(Option<Provenance>, Option<String>), String> {
    let path = sidecar_path(file);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((None, None)),
        Err(e) => {
            return Err(format!(
                "输入错误：读来源 sidecar {} 失败：{e}",
                path.display()
            ));
        }
    };
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        format!(
            "输入错误：来源 sidecar {} 不是合法 JSON：{e}",
            path.display()
        )
    })?;
    let source_platform = sidecar_get_str(&v, "source_platform");
    if source_platform.is_empty() {
        return Err(format!(
            "输入错误：来源 sidecar {} 缺 source_platform",
            path.display()
        ));
    }
    check_source_platform(&source_platform).map_err(|e| format!("输入错误：{e}"))?;
    let license = {
        let s = sidecar_get_str(&v, "license");
        if s.is_empty() {
            "unknown".to_string()
        } else {
            check_license(&s).map_err(|e| format!("输入错误：{e}"))?;
            s
        }
    };
    let attribution = sidecar_get_str(&v, "attribution");
    let (risk, mut warning) = derive_risk(&license, &source_platform, &attribution);
    if let Some(stated) = v.get("risk").and_then(|x| x.as_str()) {
        check_risk(stated).map_err(|e| format!("输入错误：{e}"))?;
        if stated != risk {
            let w = format!(
                "来源 sidecar 的 risk `{stated}` 与 D31 映射推导的 `{risk}` 不符，按映射值写入"
            );
            warning = Some(match warning {
                Some(prev) => format!("{prev}；{w}"),
                None => w,
            });
        }
    }
    let mut tags = Vec::new();
    if let Some(seq) = v.get("tags").and_then(|x| x.as_array()) {
        for t in seq {
            let s = t.as_str().ok_or_else(|| {
                format!(
                    "输入错误：来源 sidecar {} 的 tags 每项应为字符串",
                    path.display()
                )
            })?;
            tags.push(s.to_string());
        }
    }
    let fetched_at = {
        let s = sidecar_get_str(&v, "fetched_at");
        if s.is_empty() {
            now_iso8601()
        } else {
            s
        }
    };
    Ok((
        Some(Provenance {
            source_url: sidecar_get_str(&v, "source_url"),
            source_platform,
            author: sidecar_get_str(&v, "author"),
            license,
            license_url: sidecar_get_str(&v, "license_url"),
            attribution,
            risk,
            fetched_at,
            content_id: v.get("content_id").and_then(|x| x.as_bool()),
            tags,
        }),
        warning,
    ))
}

/// 用户上传缺省 provenance（D49/D106）：无 sidecar 时按上传口径写行
///（source_platform=user_upload、license=own、risk=clean、source_url 为空串）。
fn upload_provenance() -> Provenance {
    Provenance {
        source_url: String::new(),
        source_platform: "user_upload".to_string(),
        author: String::new(),
        license: "own".to_string(),
        license_url: String::new(),
        attribution: String::new(),
        risk: "clean".to_string(),
        fetched_at: now_iso8601(),
        content_id: None,
        tags: Vec::new(),
    }
}

/// 入库编排（设计 §4）：复制素材 → 切分/ASR → VLM 描述 → 人工描述/标记 →
/// 合并写盘。原则 ③：同一份素材重跑直接复用旧结果；原则 ④：ID、归一化、
/// 合并规则全是确定函数；原则 ⑤：描述只有一个主人，人工优先于 VLM；
/// 原则 ⑨：分析版本与来源哈希写进索引，记忆存在工程里。
///
/// 错误分两类（main.rs 按前缀映射退出码）：`输入错误：…` 是用户给的东西
/// 有问题（文件读不到、无音视频流、label/描述不合法），其余是内部错误。
/// 工程目录没有 project.yaml 时，用 main.rs 的 INIT_FILES 骨架初始化
/// （原则 ⑤：骨架只有一个主人，这里不重复写骨架内容）。
/// `run_ingest` 与 `run_ingest_images` 共用。
fn ensure_skeleton(dir: &Path) -> Result<(), String> {
    if !dir.join("project.yaml").exists() {
        for (name, text) in crate::INIT_FILES {
            let path = dir.join(name);
            if path.exists() {
                continue;
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
            }
            std::fs::write(&path, text)
                .map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
        }
    }
    std::fs::create_dir_all(dir.join("media"))
        .map_err(|e| format!("创建 {} 失败：{e}", dir.join("media").display()))?;
    Ok(())
}

pub fn run_ingest(
    dir: &Path,
    files: &[PathBuf],
    opts: &IngestOptions,
) -> Result<serde_json::Value, String> {
    if files.is_empty() {
        return Err("输入错误：没有给入库文件".to_string());
    }
    ensure_skeleton(dir)?;

    let mut existing = index::read_existing(dir)?;
    let manual_desc = match &opts.desc_file {
        Some(p) => Some(read_manual_desc(p)?),
        None => None,
    };
    let manual_marks = match &opts.marks_file {
        Some(p) => Some(read_manual_marks(p)?),
        None => None,
    };
    // VLM provider 只建一次（失败不中断整批：描述留空并记 warning）。
    let mut warnings: Vec<String> = Vec::new();
    let mut vlm_provider = None;
    if !opts.no_vlm && self::vlm::available() {
        match self::vlm::VlmProvider::from_env() {
            Ok(p) => vlm_provider = Some(p),
            Err(e) => warnings.push(format!("VLM 初始化失败（{e}），描述留空")),
        }
    }
    if !opts.no_vlm && !self::vlm::available() {
        warnings.push("VLM 不可用（未配置 Magpie 密钥），描述留空".to_string());
    }

    let mut next_music_n: u32 = existing
        .music
        .keys()
        .filter_map(|id| id.strip_prefix('M'))
        .filter_map(|n| n.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    let mut vlm_calls = 0usize;
    let mut used_vlm = false;
    let mut outcomes: Vec<FileOutcome> = Vec::new();
    let mut seen: std::collections::BTreeSet<PathBuf> = std::collections::BTreeSet::new();
    let mut seq = 0usize;

    for file in files {
        if !seen.insert(file.clone()) {
            continue; // 同一个文件给两次只跑一次
        }
        // 2. 读字节算哈希；复制进 dir/media/<来源子目录>/（D57：按来源分子目录；
        // 同名不同内容改名，同名同内容直接用）。
        let bytes = std::fs::read(file)
            .map_err(|e| format!("输入错误：读 {} 失败：{e}", file.display()))?;
        let hash = fnv_hash_hex(&bytes);
        // 来源 sidecar（U14）：有则按 sidecar 定平台与 provenance 行，
        // 无则按上传缺省口径（D49）。risk 一律按 D31 映射重算（见 read_sidecar）。
        let (sidecar_prov, sidecar_warning) = read_sidecar(file)?;
        if let Some(w) = sidecar_warning {
            warnings.push(w);
        }
        let provenance = sidecar_prov.clone().unwrap_or_else(upload_provenance);
        let subdir = provenance.source_platform.clone();
        let orig_name = file
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("输入错误：文件名不是合法 UTF-8：{}", file.display()))?
            .to_string();
        let file_stem = file
            .file_stem()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("输入错误：文件名不是合法 UTF-8：{}", file.display()))?
            .to_string();
        let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("");
        let media_dir = dir.join("media").join(&subdir);
        std::fs::create_dir_all(&media_dir)
            .map_err(|e| format!("创建 {} 失败：{e}", media_dir.display()))?;
        // 内容寻址去重（D57 迁移、原则③⑤）：同一内容哈希已在索引里
        //（如旧平铺路径 media/<名>）时复用旧条目，不复制、不重复建镜头；
        // `--force` 时不复用，改由合并阶段删旧条目后重建。
        let reuse_src: Option<String> = if opts.force {
            None
        } else {
            existing
                .sources
                .iter()
                .find(|(_, h)| *h == &hash)
                .map(|(k, _)| k.clone())
        };
        if let Some(old) = &reuse_src {
            let new_rel = format!("media/{subdir}/{orig_name}");
            if old != &new_rel {
                warnings.push(format!(
                    "文件内容与已入库的 {old} 相同，复用旧条目，未复制到 {new_rel}"
                ));
            }
        }
        let mut dest_name = orig_name.clone();
        let dest = media_dir.join(&dest_name);
        if reuse_src.is_some() {
            // 内容已在库里：不复制。
        } else if dest.exists() {
            let old =
                std::fs::read(&dest).map_err(|e| format!("读 {} 失败：{e}", dest.display()))?;
            if fnv_hash_hex(&old) != hash {
                // 同名不同内容：改名 <stem>-<hash 前 8 位>.<ext>
                dest_name = if ext.is_empty() {
                    format!("{file_stem}-{}", &hash[..8])
                } else {
                    format!("{file_stem}-{}.{ext}", &hash[..8])
                };
                let dest2 = media_dir.join(&dest_name);
                if dest2.exists() {
                    let old2 = std::fs::read(&dest2)
                        .map_err(|e| format!("读 {} 失败：{e}", dest2.display()))?;
                    if fnv_hash_hex(&old2) != hash {
                        return Err(format!(
                            "输入错误：{} 与工程里已有的 {} 内容不同且重命名目标也已占用",
                            file.display(),
                            dest2.display()
                        ));
                    }
                } else {
                    std::fs::copy(file, &dest2)
                        .map_err(|e| format!("复制到 {} 失败：{e}", dest2.display()))?;
                }
            }
            // 同名同内容：直接用，不复制
        } else {
            std::fs::copy(file, &dest)
                .map_err(|e| format!("复制到 {} 失败：{e}", dest.display()))?;
        }
        let src_rel = match &reuse_src {
            Some(old) => old.clone(),
            None => format!("media/{subdir}/{dest_name}"),
        };
        let stem = sanitize_stem(&file_stem);
        // ID 用词干：同名不同内容时加 _<hash 前 8 位>。不用连字符：
        // ShotId/MarkId 只接受字母数字下划线（core-model id.rs 的 is_word），
        // 连字符会让加载器拒绝整个索引，所以这里用下划线。
        // 复用旧条目时词干从旧镜头 ID 反推（旧条目可能是改名后的词干）。
        let renamed = dest_name != orig_name;
        let id_stem = if let Some(old) = &reuse_src {
            existing
                .shots
                .values()
                .find(|s| s.src == *old)
                .and_then(|s| s.id.strip_prefix("shot:"))
                .and_then(|r| r.rsplit_once('.').map(|(stem, _)| stem.to_string()))
                .unwrap_or_else(|| stem.clone())
        } else if renamed {
            format!("{stem}_{}", &hash[..8])
        } else {
            stem.clone()
        };
        let media_path = media_dir.join(&dest_name);

        // 7. 合并判定（原则 ③ + D118）：哈希一致且该 src 在旧索引里真有
        // 产出条目（镜头或音乐）才复用旧条目，跳过 2–5 步。原则③「看是
        // 一次性成本」的前提是真看过：上次分析失败降级（音乐 python 找不到、
        // 置信度被拒等）时 sources 哈希与 provenance 照样写了盘，但没有任何
        // 产出条目——那不算看过。只认哈希会把失败记成已处理，补好环境重跑
        // 也被静默跳过、音乐永远入不了库（2026-12-06 冰雹样片实测假成功）。
        // 两者皆无就不复用、重新分析，已中毒的旧索引也能自愈。镜头在而
        // desc 空（VLM 失败留空）仍算有产出、照旧复用，那是已接受的降级，
        // 不在本判定内（回填走 --force / clip embed）。
        let hash_known = existing.sources.get(&src_rel).is_some_and(|h| h == &hash);
        let has_output = existing.shots.values().any(|s| s.src == src_rel)
            || existing.music.values().any(|m| m.src == src_rel);
        if !opts.force && hash_known && has_output {
            let old_shots: Vec<IndexShot> = existing
                .shots
                .values()
                .filter(|s| s.src == src_rel)
                .cloned()
                .collect();
            let marks = apply_marks(
                manual_marks.as_deref().unwrap_or(&[]),
                &old_shots,
                &id_stem,
                &src_rel,
            )?;
            outcomes.push(FileOutcome {
                src_rel,
                hash,
                reused: true,
                fresh_video: false,
                shots: Vec::new(),
                music: None,
                marks,
                // 复用时 provenance 行只在旧行缺失时补（sidecar 带来的行优先）。
                provenance: sidecar_prov,
            });
            continue;
        }

        // 自愈重分析（哈希已知但无产出，D118）时旧 provenance 行原样保留
        //（D44），不被上传缺省行覆盖；有 sidecar 时以 sidecar 为准。
        let fresh_provenance = if hash_known && sidecar_prov.is_none() {
            existing
                .provenance
                .get(&src_rel)
                .cloned()
                .unwrap_or_else(|| provenance.clone())
        } else {
            provenance.clone()
        };
        // 内容寻址去重命中时文件没复制到新路径，分析要读已入库的那份。
        let media_path = if reuse_src.is_some() {
            dir.join(&src_rel)
        } else {
            media_path
        };

        // 3. probe 判类型：probe 失败（读不出媒体信息）就是输入错误，直接失败，
        // 不静默走音乐分支再 warning 跳过（原则 ⑦：输入错误要明确失败）。
        // 音频文件 probe 返回 Ok（has_video=false），走音乐分支；
        // 音乐分析的 Err 只记 warning 跳过，绝不混进这一支（决议 D，2026-11-30）。
        let probe = self::segments::probe(&media_path)
            .map_err(|e| format!("输入错误：{src_rel} 无法入库：{e}"))?;
        if !probe.has_video && !probe.has_audio {
            return Err(format!(
                "输入错误：{src_rel} 既无视频流又无音频流，无法入库"
            ));
        }
        let is_video = probe.has_video;
        if is_video {
            seq += 1;
            let work =
                std::env::temp_dir().join(format!("clip-ingest-{}-{seq}", std::process::id()));
            let analyzed = self::segments::analyze_video(&media_path, &work, &src_rel, &id_stem);
            // 注意：这里不能删 work——draft.frames 指着 work/frames 里的抽帧，
            // VLM 描述还要读它们；删了就是上一轮 24 个镜头全报“抽帧不存在”的 bug。
            // 清理放在 VLM 循环之后（循环内 return Err 时漏一个临时目录，可接受）。
            let mut drafts = analyzed.map_err(|e| format!("切分 {} 失败：{e}", src_rel))?;
            // 4. VLM 描述（视频才有）：单镜头失败不中断整批，desc 留空并记 warning。
            for draft in &mut drafts {
                if let Some(p) = &vlm_provider {
                    if vlm_calls > 0 {
                        std::thread::sleep(VLM_SLEEP); // 镜头之间 sleep 4 秒（免费档限流）
                    }
                    vlm_calls += 1;
                    match p.describe(&draft.frames) {
                        Ok(desc) if !desc.is_empty() => {
                            draft.desc = desc;
                            draft.desc_source = DescSource::Vlm;
                            used_vlm = true;
                        }
                        Ok(_) => warnings.push(format!(
                            "VLM 对 {} 未返回描述，留空",
                            shot_id(&id_stem, draft.index)
                        )),
                        Err(e) => warnings.push(format!(
                            "VLM 描述 {} 失败（{e}），留空",
                            shot_id(&id_stem, draft.index)
                        )),
                    }
                }
                // 5. 人工描述（--desc）：归一化 + 校验后覆盖，人工优先于 VLM（原则 ⑤）。
                if let Some(manual) = &manual_desc {
                    let key = shot_id(&id_stem, draft.index);
                    if let Some(d) = manual.get(&key) {
                        let mut norm = d.clone();
                        if let Some(scale) = d.get("景别") {
                            match normalize_scale(scale) {
                                Some(s) => {
                                    norm.insert("景别".to_string(), s.to_string());
                                }
                                None => {
                                    return Err(format!(
                                        "输入错误：人工描述 {key} 的景别 `{scale}` 不合法，应为 远/全/中/近/特写（或 远景/全景/中景/近景）"
                                    ));
                                }
                            }
                        }
                        core_model::validate_brief(&norm)
                            .map_err(|e| format!("输入错误：人工描述 {key} 无效：{e}"))?;
                        draft.desc = norm;
                        draft.desc_source = DescSource::Manual;
                    }
                }
            }
            // VLM 读完了抽帧，临时工作目录（抽帧 + wav）可以清理。
            std::fs::remove_dir_all(&work).ok();
            let shots: Vec<IndexShot> = drafts.iter().map(draft_to_index).collect();
            // 6. 人工标记（--marks）：复用与否都应用（marks 是人随时补的刻度，不走复用）。
            let marks = apply_marks(
                manual_marks.as_deref().unwrap_or(&[]),
                &shots,
                &id_stem,
                &src_rel,
            )?;
            outcomes.push(FileOutcome {
                src_rel,
                hash,
                reused: false,
                fresh_video: true,
                shots,
                music: None,
                marks,
                provenance: Some(fresh_provenance),
            });
        } else {
            // 非视频：走音乐分支；分析出错时只记 warning、跳过该文件音乐条目，
            // 不中断整批（决议 D：音乐条目缺失是可接受的降级，不是硬失败）。
            seq += 1;
            let work =
                std::env::temp_dir().join(format!("clip-ingest-{}-{seq}", std::process::id()));
            let music = ingest_music_file(
                &media_path,
                &work,
                &src_rel,
                opts.bpm,
                &existing.music,
                &mut next_music_n,
                &mut warnings,
            );
            outcomes.push(FileOutcome {
                src_rel,
                hash,
                reused: false,
                fresh_video: false,
                shots: Vec::new(),
                music,
                marks: Vec::new(),
                provenance: Some(fresh_provenance),
            });
        }
    }

    // C-M2：本轮新鲜视频镜头的描述（embedding 用；合并写盘后、写盘前算向量）。
    // 复用 outcome 的镜头 desc 已在旧索引里，不在本轮算（回填走 `clip embed`）。
    let mut fresh_shots: BTreeMap<String, IndexShot> = BTreeMap::new();
    for o in &outcomes {
        if o.fresh_video {
            for s in &o.shots {
                fresh_shots.insert(s.id.clone(), s.clone());
            }
        }
    }

    // 7. 合并写盘：复用的不动；重跑的替换该 src 的旧条目；其他 src 一律不动。
    let mut any_fresh = false;
    let any_fresh_video = outcomes.iter().any(|o| o.fresh_video);
    let mut reused: Vec<String> = Vec::new();
    for o in outcomes {
        if o.reused {
            reused.push(o.src_rel.clone());
            // 复用：旧 provenance 行原样保留（D44）；旧行缺失时才用 sidecar 行补。
            if !existing.provenance.contains_key(&o.src_rel) {
                if let Some(p) = o.provenance {
                    existing.provenance.insert(o.src_rel.clone(), p);
                }
            }
        } else {
            any_fresh = true;
            // `--force` 迁移：内容已在旧路径（如平铺）时，先删旧条目再重建，
            // 不留重复镜头（D57 迁移口径）。
            if let Some(old) = existing
                .sources
                .iter()
                .find(|(_, h)| *h == &o.hash)
                .map(|(k, _)| k.clone())
            {
                if old != o.src_rel {
                    index::drop_src(&mut existing, &old);
                }
            }
            index::drop_src(&mut existing, &o.src_rel);
            for s in o.shots {
                existing.shots.insert(s.id.clone(), s);
            }
            if let Some(m) = o.music {
                existing.music.insert(m.id.clone(), m);
            }
            if let Some(p) = o.provenance {
                existing.provenance.insert(o.src_rel.clone(), p);
            }
        }
        for mk in o.marks {
            existing.marks.insert(mk.id.clone(), mk);
        }
        existing.sources.insert(o.src_rel.clone(), o.hash.clone());
    }
    // 8. embedding（C-M2）：desc 落定后、写盘前。本轮新鲜视频镜头中有非空
    // desc 的才算；sidecar 里模型一致且哈希一致就复用，其余一次批量请求。
    // 失败只记 warning，入库继续成功（同 VLM 口径，原则⑧：降级不丢主流程）。
    let mut emb_done = false;
    if !opts.no_emb && !fresh_shots.is_empty() {
        emb_done = embed_fresh_shots(dir, &fresh_shots, &existing.shots, &mut warnings);
    }
    if any_fresh {
        // 本轮有新跑的文件才刷新 analysis：无 VLM 时不写 vlm 键；全复用时旧 analysis 原样保留。
        // vlm 键只在新跑了视频时才动（纯音乐入库不碰它）。
        existing
            .analysis
            .insert("tool".to_string(), "clip-ingest".to_string());
        existing
            .analysis
            .insert("asr".to_string(), "faster-whisper small".to_string());
        if emb_done {
            existing
                .analysis
                .insert("emb".to_string(), emb::EMB_MODEL_ID.to_string());
        }
        if used_vlm {
            existing.analysis.insert(
                "vlm".to_string(),
                "openrouter/nvidia/nemotron-3.5-super-vl:free".to_string(),
            );
        } else if any_fresh_video {
            existing.analysis.remove("vlm");
        }
    }
    index::write_index(
        dir,
        &existing.shots,
        &existing.music,
        &existing.marks,
        &existing.analysis,
        &existing.sources,
        &existing.provenance,
    )?;

    // 9. 返回汇总（计数是写盘后索引里的总数）。
    Ok(json!({
        "shots": existing.shots.len(),
        "events": existing.shots.values().map(|s| s.events.len()).sum::<usize>(),
        "marks": existing.marks.len(),
        "music": existing.music.len(),
        "reused": reused,
        "warnings": warnings,
        "analysis": existing.analysis,
    }))
}

/// 图片入库（D98）：`clip ingest-image <DIR> <FILE...>`——给图片入库一条正式命令。
///
/// 此前 `clip collect` 只落图片文件 + provenance + sidecar JSON，没有任何命令
/// 写 `media/images.yaml`（U24 live 的 images.yaml 须手写）；本函数是图片的
/// 正式入库入口，与 `run_ingest`（视频/音频）平行：
///
/// - 文件复制进 `media/<来源子目录>/`（D57 同款：内容哈希去重、同名不同内容改名、
///   sidecar 定平台与 provenance 行、risk 按 D31 重算）；
/// - 尺寸用 ffprobe 读宽/高（`probe_image`，图片无时长、不走视频的 `probe`）；
/// - 描述用 C-M1 已有的 VLM 链路（`describe_image`：同一模型、同一四字段结构、
///   推理默认关；单图只发一次——3 张相同图是 3 倍 token 买零信息）；
///   VLM 不可用/失败时 desc 留空并记 warning（与视频同款降级，不中断整批），
///   缺描述的行不进候选（D71 同款）；
/// - 行写进 `media/images.yaml`（`index::write_images`，BTreeMap 排序、逐字节确定）；
///   src→哈希进 index.yaml 的 sources 表、provenance 行合并进 provenance 表
///   （与视频同款：复用时旧行原样保留，缺失才补）；
/// - 复用：同一内容哈希已在库里（且有图片行）时复用旧条目、不调 VLM（原则③）；
///   `--force` 时重描述、重写行；
/// - risk=unknown 的行照常入库（provenance 如实记），`lookup_images` 默认不返回
///   unknown（既有口径，不在本函数另设过滤）；
/// - 向量：写完 images.yaml 后调 `embed_fresh_items` 给新鲜图片算向量
///   （D102：整描述一条 + 三字段各一条，见 `image_embed_items_for`；
///   失败只记 warning，不中断整批，与视频钩子同款；无密钥时跳过）。
///   `clip embed` 回填时图片与镜头同跑一次，不会清掉图片键。
///
/// 错误分两类（与 `run_ingest` 同款）：`输入错误：…` 是用户给的东西有问题
/// （空输入、非图片后缀、读不出宽高），其余是内部错误。
pub fn run_ingest_images(
    dir: &Path,
    files: &[PathBuf],
    opts: &IngestOptions,
) -> Result<serde_json::Value, String> {
    if files.is_empty() {
        return Err("输入错误：没有给入库文件".to_string());
    }
    ensure_skeleton(dir)?;
    let mut existing = index::read_existing(dir)?;
    let mut images = index::read_images(dir)?;
    let mut warnings: Vec<String> = Vec::new();
    let mut vlm_provider = None;
    if !opts.no_vlm && self::vlm::available() {
        match self::vlm::VlmProvider::from_env() {
            Ok(p) => vlm_provider = Some(p),
            Err(e) => warnings.push(format!("VLM 初始化失败（{e}），描述留空")),
        }
    }
    if !opts.no_vlm && !self::vlm::available() {
        warnings.push("VLM 不可用（未配置 Magpie 密钥），描述留空".to_string());
    }
    let mut vlm_calls = 0usize;
    let mut used_vlm = false;
    let mut outcomes: Vec<serde_json::Value> = Vec::new();
    let mut reused: Vec<String> = Vec::new();
    let mut fresh_ids: Vec<String> = Vec::new();
    let mut seen: std::collections::BTreeSet<PathBuf> = std::collections::BTreeSet::new();
    for file in files {
        if !seen.insert(file.clone()) {
            continue; // 同一个文件给两次只跑一次
        }
        let ext = file
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !["jpg", "jpeg", "png", "webp"].contains(&ext.as_str()) {
            return Err(format!(
                "输入错误：{} 不是图片文件（只支持 jpg/jpeg/png/webp）",
                file.display()
            ));
        }
        let bytes = std::fs::read(file)
            .map_err(|e| format!("输入错误：读 {} 失败：{e}", file.display()))?;
        let hash = fnv_hash_hex(&bytes);
        let (sidecar_prov, sidecar_warning) = read_sidecar(file)?;
        if let Some(w) = sidecar_warning {
            warnings.push(w);
        }
        let provenance = sidecar_prov.clone().unwrap_or_else(upload_provenance);
        let subdir = provenance.source_platform.clone();
        let orig_name = file
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("输入错误：文件名不是合法 UTF-8：{}", file.display()))?
            .to_string();
        let file_stem = file
            .file_stem()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("输入错误：文件名不是合法 UTF-8：{}", file.display()))?
            .to_string();
        let media_dir = dir.join("media").join(&subdir);
        std::fs::create_dir_all(&media_dir)
            .map_err(|e| format!("创建 {} 失败：{e}", media_dir.display()))?;
        // 内容寻址去重（D57 同款）：同一内容哈希已在库里且有图片行时复用旧条目。
        let reuse_src: Option<String> = if opts.force {
            None
        } else {
            existing
                .sources
                .iter()
                .find(|(_, h)| *h == &hash)
                .map(|(k, _)| k.clone())
                .filter(|old| images.values().any(|img| &img.src == old))
        };
        if let Some(old) = &reuse_src {
            let new_rel = format!("media/{subdir}/{orig_name}");
            if old != &new_rel {
                warnings.push(format!(
                    "文件内容与已入库的 {old} 相同，复用旧条目，未复制到 {new_rel}"
                ));
            }
        }
        let mut dest_name = orig_name.clone();
        let dest = media_dir.join(&dest_name);
        if reuse_src.is_some() {
            // 内容已在库里：不复制。
        } else if dest.exists() {
            let old =
                std::fs::read(&dest).map_err(|e| format!("读 {} 失败：{e}", dest.display()))?;
            if fnv_hash_hex(&old) != hash {
                dest_name = format!("{}_{}", sanitize_stem(&file_stem), &hash[..8]);
                if !ext.is_empty() {
                    dest_name.push('.');
                    dest_name.push_str(&ext);
                }
                let dest2 = media_dir.join(&dest_name);
                if dest2.exists() {
                    let old2 = std::fs::read(&dest2)
                        .map_err(|e| format!("读 {} 失败：{e}", dest2.display()))?;
                    if fnv_hash_hex(&old2) != hash {
                        return Err(format!(
                            "输入错误：{} 与工程里已有的 {} 内容不同且重命名目标也已占用",
                            file.display(),
                            dest2.display()
                        ));
                    }
                } else {
                    std::fs::copy(file, &dest2)
                        .map_err(|e| format!("复制到 {} 失败：{e}", dest2.display()))?;
                }
            }
            // 同名同内容：直接用，不复制
        } else {
            std::fs::copy(file, &dest)
                .map_err(|e| format!("复制到 {} 失败：{e}", dest.display()))?;
        }
        let src_rel = match &reuse_src {
            Some(old) => old.clone(),
            None => format!("media/{subdir}/{dest_name}"),
        };
        let stem = sanitize_stem(&file_stem);
        // 复用时词干从旧图片行 id 反推；同名不同内容改名时加 _<hash 前 8 位>。
        let renamed = dest_name != orig_name;
        let id_stem = if let Some(old) = &reuse_src {
            images
                .iter()
                .find(|(_, img)| &img.src == old)
                .and_then(|(id, _)| id.strip_prefix("img:"))
                .map(str::to_string)
                .unwrap_or_else(|| stem.clone())
        } else if renamed {
            format!("{stem}_{}", &hash[..8])
        } else {
            stem.clone()
        };
        let id = format!("img:{id_stem}");
        // 同一 src 同一哈希已入库且有行：复用（不重描述、不重写行；回填走 --force）。
        if !opts.force
            && existing.sources.get(&src_rel).is_some_and(|h| h == &hash)
            && images.contains_key(&id)
        {
            reused.push(src_rel.clone());
            if !existing.provenance.contains_key(&src_rel) {
                if let Some(p) = sidecar_prov {
                    existing.provenance.insert(src_rel.clone(), p);
                }
            }
            outcomes.push(json!({"id": id, "src": src_rel, "reused": true, "vlm": false}));
            continue;
        }
        // 尺寸：ffprobe 读宽/高（读不出就是输入错误，不静默入库无尺寸行）。
        let media_path = media_dir.join(&dest_name);
        let (w, h) = self::segments::probe_image(&media_path)
            .map_err(|e| format!("输入错误：{src_rel} 无法入库：{e}"))?;
        // 描述：VLM 单图一次；失败只记 warning、desc 留空，不中断整批。
        let mut desc = BTreeMap::new();
        let mut vlm_used = false;
        if let Some(p) = &vlm_provider {
            if vlm_calls > 0 {
                std::thread::sleep(VLM_SLEEP); // 免费档限流，同视频
            }
            vlm_calls += 1;
            match p.describe_image(&media_path) {
                Ok(d) if !d.is_empty() => {
                    desc = d;
                    vlm_used = true;
                    used_vlm = true;
                }
                Ok(_) => warnings.push(format!("VLM 对 {id} 未返回描述，留空")),
                Err(e) => warnings.push(format!("VLM 描述 {id} 失败（{e}），留空")),
            }
        }
        images.insert(
            id.clone(),
            IndexImage {
                src: src_rel.clone(),
                desc,
                w: Some(w),
                h: Some(h),
                authorized: None,
            },
        );
        fresh_ids.push(id.clone());
        existing.sources.insert(src_rel.clone(), hash);
        // provenance：复用旧行原样保留（D44），旧行缺失时才用 sidecar 行补。
        if !existing.provenance.contains_key(&src_rel) {
            existing.provenance.insert(src_rel.clone(), provenance);
        }
        outcomes.push(json!({"id": id, "src": src_rel, "reused": false, "vlm": vlm_used}));
    }
    // 向量（D102）：给本轮新鲜图片算向量（整描述 + 三字段），失败只 warning。
    // 在写盘前算：analysis["emb"] 随本次写盘一起落，不另起一次写盘。
    let mut fresh_items: BTreeMap<String, String> = BTreeMap::new();
    for id in &fresh_ids {
        if let Some(img) = images.get(id) {
            for (k, t) in image_embed_items_for(id, img) {
                fresh_items.insert(k, t);
            }
        }
    }
    if !fresh_items.is_empty()
        && embed_fresh_items(
            dir,
            &fresh_items,
            |key| vector_key_alive(key, &existing.shots, &images),
            &mut warnings,
        )
    {
        existing
            .analysis
            .insert("emb".to_string(), emb::EMB_MODEL_ID.to_string());
    }
    index::write_images(dir, &images)?;
    // analysis 的 vlm 键只在新调了 VLM 时才写（与 run_ingest 同款口径）。
    if used_vlm {
        existing
            .analysis
            .insert("vlm".to_string(), self::vlm::MODEL_ID.to_string());
    }
    index::write_index(
        dir,
        &existing.shots,
        &existing.music,
        &existing.marks,
        &existing.analysis,
        &existing.sources,
        &existing.provenance,
    )?;
    Ok(json!({
        "images": outcomes,
        "reused": reused,
        "warnings": warnings,
    }))
}

/// 哪些条目要补向量（纯函数，供单测与 ingest 钩子、`run_embed` 共用）。
/// 判定只看三样东西：描述文本（空描述跳过）、sidecar 模型 id、desc_hash。
pub struct EmbedPlan {
    /// 待算向量的条目：(条目键, desc_text)，按键排序。
    pub to_embed: Vec<(String, String)>,
    /// 复用的条数（模型一致且哈希一致，`force` 时为 0）。
    pub reused: usize,
    /// 跳过的条目数（desc 为空，无文本可算）。
    pub skipped: usize,
}

/// 补向量判定（纯函数，不调网络、不读写文件）：
/// - desc_text 为空 → skipped（无文本可算，不是失败）；
/// - `force` 为真 → 全重算（复用判定跳过）；
/// - sidecar 模型 id 与当前模型一致、且该条目的 desc_hash 一致、
///   且存量向量维度为 4096 → reused；
/// - 其余 → to_embed（一次批量请求）。
///
/// `items` 是 (条目键, 文本) 列表，调用方保证按键排序、键不重复。
pub fn plan_embed_items(items: &[(String, String)], store: &VectorStore, force: bool) -> EmbedPlan {
    let mut plan = EmbedPlan {
        to_embed: Vec::new(),
        reused: 0,
        skipped: 0,
    };
    for (key, text) in items {
        if text.is_empty() {
            plan.skipped += 1;
            continue;
        }
        let hash = vectors::desc_hash(text);
        let reused = !force
            && store.model == emb::EMB_MODEL_ID
            && store
                .entries
                .get(key)
                .is_some_and(|e| e.desc_hash == hash && e.vec.len() == emb::EMB_DIM);
        if reused {
            plan.reused += 1;
        } else {
            plan.to_embed.push((key.clone(), text.clone()));
        }
    }
    plan
}

/// 图片的向量条目（D102，带 id）：整描述一条 + 每个非空字段一条。
/// 键：`img:<id>`（整描述）与 `img:<id>#subject|#action|#environment`（单字段）。
/// 文本：整描述走 `desc_text`（四字段顺序拼），单字段取字段原文。
pub fn image_embed_items_for(id: &str, img: &IndexImage) -> Vec<(String, String)> {
    let mut items = Vec::new();
    let whole = vectors::desc_text(&img.desc);
    if !whole.is_empty() {
        items.push((id.to_string(), whole));
    }
    for (field, key) in [
        ("主体", "subject"),
        ("动作", "action"),
        ("环境", "environment"),
    ] {
        if let Some(v) = img.desc.get(field) {
            let v = v.trim();
            if !v.is_empty() {
                items.push((format!("{id}#{key}"), v.to_string()));
            }
        }
    }
    items
}

/// 向量库条目键是否还活着（D102）：`#` 前是条目 id——镜头键看 index shots，
/// 图片键（含 `#field` 派生键）看 images.yaml；两边都没有就清掉。
/// 派生键的主人是图片行（原则⑤），图片删了派生键一并清掉。
pub fn vector_key_alive(
    key: &str,
    shots: &BTreeMap<String, IndexShot>,
    images: &BTreeMap<String, IndexImage>,
) -> bool {
    let base = key.split('#').next().unwrap_or(key);
    shots.contains_key(base) || images.contains_key(base)
}

/// ingest 钩子：给本轮新鲜条目算向量（`run_ingest` 步骤 8、`run_ingest_images`
/// 同款）。`fresh_items` 是 (条目键, 文本) 映射（按键排序）；
/// `keep` 判定 sidecar 里哪些键还活着（D102 清理口径）。
/// 返回 true = 本轮向量库里已有当前模型的有效向量（新算或复用），
/// 调用方据此写 `analysis["emb"]`。任何一步失败都只记 warning，
/// 入库继续成功；无密钥时跳过并记 warning。
/// 损坏的 sidecar 报 warning 后按空库重建（不静默丢：warning 写明原因）。
fn embed_fresh_items(
    dir: &Path,
    fresh_items: &BTreeMap<String, String>,
    keep: impl Fn(&str) -> bool,
    warnings: &mut Vec<String>,
) -> bool {
    let mut store = match vectors::read_store(dir) {
        Ok(s) => s,
        Err(e) => {
            warnings.push(format!("向量库损坏（{e}），按空库重建"));
            VectorStore::default()
        }
    };
    // sidecar 只挂还活着的条目：重跑替换掉的旧条目向量一并清掉
    //（原则⑤：条目只有一个主人 index/images.yaml，sidecar 不能比它多出条目）。
    let before = store.entries.len();
    store.entries.retain(|id, _| keep(id));
    let pruned = store.entries.len() != before;
    let items: Vec<(String, String)> = fresh_items
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let plan = plan_embed_items(&items, &store, false);
    if plan.to_embed.is_empty() {
        if pruned {
            if let Err(e) = vectors::write_store(dir, &store) {
                warnings.push(format!("写向量库失败（{e}），向量留空"));
                return false;
            }
        }
        return plan.reused > 0;
    }
    if !emb::available() {
        warnings.push("embedding 跳过（未配置 Magpie 密钥），向量留空".to_string());
        return false;
    }
    let provider = match emb::EmbProvider::from_env() {
        Ok(p) => p,
        Err(e) => {
            warnings.push(format!("embedding 初始化失败（{e}），向量留空"));
            return false;
        }
    };
    let texts: Vec<String> = plan.to_embed.iter().map(|(_, t)| t.clone()).collect();
    let vecs = match provider.embed(&texts) {
        Ok(v) => v,
        Err(e) => {
            warnings.push(format!("embedding 失败（{e}），向量留空"));
            return false;
        }
    };
    for ((id, text), v) in plan.to_embed.iter().zip(vecs.into_iter()) {
        store.entries.insert(
            id.clone(),
            VectorEntry {
                shot: id.clone(),
                desc_hash: vectors::desc_hash(text),
                vec: v,
            },
        );
    }
    store.model = emb::EMB_MODEL_ID.to_string();
    store.dim = emb::EMB_DIM;
    if let Err(e) = vectors::write_store(dir, &store) {
        warnings.push(format!("写向量库失败（{e}），向量留空"));
        return false;
    }
    true
}

/// 镜头版 `embed_fresh_items`（薄壳：`run_ingest` 步骤 8 用）。
fn embed_fresh_shots(
    dir: &Path,
    fresh_shots: &BTreeMap<String, IndexShot>,
    all_shots: &BTreeMap<String, IndexShot>,
    warnings: &mut Vec<String>,
) -> bool {
    let items: BTreeMap<String, String> = fresh_shots
        .values()
        .map(|shot| (shot.id.clone(), vectors::desc_text(&shot.desc)))
        .collect();
    embed_fresh_items(dir, &items, |id| all_shots.contains_key(id), warnings)
}

/// 向量回填（`clip embed`）：读 index + images.yaml + sidecar，逐条目复用判断
/// （`force` 时全重算），一次批量 embed 缺失的，写 sidecar；
/// index.yaml 只改 `analysis:` 那一行（合并 emb 键，不动其他行）。
/// 镜头与图片同跑一次回填（D102）：图片整描述 + 三字段文本各为一条。
/// embed 本身失败时返回 Err（回填就是它的主流程，不降级）；全部复用时
/// 不调网络、不要求密钥。返回 {embedded, reused, skipped, model} 汇总。
pub fn run_embed(dir: &Path, force: bool) -> Result<serde_json::Value, String> {
    let existing = index::read_existing(dir)?;
    let images = index::read_images(dir)?;
    let mut store = vectors::read_store(dir)?;
    // sidecar 只挂还活着的条目（D102：镜头看 index shots，图片看 images.yaml，
    // `#field` 派生键的主人是图片行）。
    let before = store.entries.len();
    store
        .entries
        .retain(|id, _| vector_key_alive(id, &existing.shots, &images));
    let pruned = store.entries.len() != before;
    let mut items: Vec<(String, String)> = existing
        .shots
        .values()
        .map(|shot| (shot.id.clone(), vectors::desc_text(&shot.desc)))
        .collect();
    for (id, img) in &images {
        items.extend(image_embed_items_for(id, img));
    }
    items.sort();
    let plan = plan_embed_items(&items, &store, force);
    let mut embedded = 0usize;
    if !plan.to_embed.is_empty() {
        let provider = emb::EmbProvider::from_env().map_err(|e| format!("输入错误：{e}"))?;
        let texts: Vec<String> = plan.to_embed.iter().map(|(_, t)| t.clone()).collect();
        let vecs = provider.embed(&texts)?;
        for ((id, text), v) in plan.to_embed.iter().zip(vecs.into_iter()) {
            store.entries.insert(
                id.clone(),
                VectorEntry {
                    shot: id.clone(),
                    desc_hash: vectors::desc_hash(text),
                    vec: v,
                },
            );
        }
        store.model = emb::EMB_MODEL_ID.to_string();
        store.dim = emb::EMB_DIM;
        embedded = plan.to_embed.len();
        vectors::write_store(dir, &store)?;
    } else if pruned {
        vectors::write_store(dir, &store)?;
    }
    // 只有库里已有当前模型向量时，才在 index 里记 emb 版本。
    if !store.model.is_empty() {
        patch_analysis_emb(dir, &store.model, &existing.analysis)?;
    }
    Ok(json!({
        "embedded": embedded,
        "reused": plan.reused,
        "skipped": plan.skipped,
        "model": store.model,
    }))
}

/// 只改 index.yaml 里 `analysis:` 那一行：合并 emb 键，不动其他行；
/// 没有 analysis 行时追加一行。index.yaml 不存在时不建文件。
/// analysis 行不是单行 flow 映射（手写多行块）时报清楚，不硬改。
fn patch_analysis_emb(
    dir: &Path,
    model: &str,
    analysis: &BTreeMap<String, String>,
) -> Result<(), String> {
    let path = dir.join("media/index.yaml");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("读 {} 失败：{e}", path.display())),
    };
    let mut merged = analysis.clone();
    merged.insert("emb".to_string(), model.to_string());
    let new_line = format!("analysis: {}", flow_str_map(&merged));
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    match lines.iter().position(|l| l.starts_with("analysis:")) {
        Some(i) => {
            if !(lines[i].contains('{') && lines[i].contains('}')) {
                return Err(format!(
                    "{} 的 analysis 行不是单行 flow 映射（应为 analysis: {{...}}），先改成单行再回填",
                    path.display()
                ));
            }
            lines[i] = new_line;
            let mut out = lines.join("\n");
            out.push('\n');
            std::fs::write(&path, &out)
                .map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
        }
        None => {
            let mut out = text;
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&new_line);
            out.push('\n');
            std::fs::write(&path, &out)
                .map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
        }
    }
    Ok(())
}

/// analysis 行的 flow 映射写法（与 `index::write_index` 同一风格：
/// 键按 BTreeMap 排序，空表写 `{}`）。只在本文件用（index.rs 的
/// `flow_str_map` 是私有的，这里不重复造第二种写法——值里含冒号等
/// 特殊字符时走 JSON 双引号，与 YAML 双引号转义兼容）。
fn flow_str_map(m: &BTreeMap<String, String>) -> String {
    if m.is_empty() {
        return "{}".to_string();
    }
    let items: Vec<String> = m
        .iter()
        .map(|(k, v)| format!("{}: {}", yaml_scalar(k), yaml_scalar(v)))
        .collect();
    format!("{{{}}}", items.join(", "))
}

/// YAML 标量：安全时裸写，否则双引号（与 index.rs 的 `yaml_str` 同一规则子集）。
fn yaml_scalar(s: &str) -> String {
    let needs_quote = s.is_empty()
        || s != s.trim()
        || s.ends_with(':')
        || s.contains(':')
        || s.contains(" #")
        || s.starts_with("- ")
        || s.starts_with("? ")
        || s.starts_with(": ")
        || s.chars()
            .any(|c| "{}[],&*!|>'\"%@`#".contains(c) || c.is_control())
        || s.parse::<f64>().is_ok()
        || matches!(
            s.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "~" | "yes" | "no" | "on" | "off"
        );
    if needs_quote {
        serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
    } else {
        s.to_string()
    }
}

/// 音乐 ID 分配（原则 ③/⑤：ID 是永久锚点，重跑不漂移）：
/// 同一 src 重跑复用旧 ID（M1 不会漂成 M2）；新 src 才从 next_n 取号，
/// 取号后计数器 +1。旧 ID 复用时不消耗计数器。
fn next_music_id(
    existing_music: &BTreeMap<String, IndexMusic>,
    src: &str,
    next_n: &mut u32,
) -> String {
    if let Some(m) = existing_music.values().find(|m| m.src == src) {
        return m.id.clone();
    }
    let id = format!("M{next_n}");
    *next_n += 1;
    id
}

/// 音乐文件入库（决议 D，2026-11-30）：调 music::analyze；出错时不中断整批——
/// 记一条 warning，跳过该文件的音乐条目，继续处理其他文件。音乐条目缺失是
/// 可接受的降级，不是硬失败。D 侧的置信度门（confidence < 1.5 直接 Err，
/// 不猜 BPM，原则 ⑦）保证了白噪声（实测约 1.01–1.04）不会被当成 174 BPM 入库。
/// 只有 probe 判“既无视频流又无音频流”时，run_ingest 才按原口径报硬失败。
/// 返回 Some = 已入库；None = 本文件无音乐条目（warning 已记）。
/// 临时工作目录成功失败都清理。
fn ingest_music_file(
    media_path: &Path,
    work: &Path,
    src_rel: &str,
    bpm: Option<u32>,
    existing_music: &BTreeMap<String, IndexMusic>,
    next_music_n: &mut u32,
    warnings: &mut Vec<String>,
) -> Option<IndexMusic> {
    let analyzed = self::music::analyze(media_path, work, bpm);
    std::fs::remove_dir_all(work).ok();
    match analyzed {
        Ok(mut draft) => {
            draft.src_file = src_rel.to_string();
            let m = IndexMusic {
                id: next_music_id(existing_music, &draft.src_file, next_music_n),
                src: draft.src_file.clone(),
                bpm: draft.bpm,
                meter: draft.meter,
                first_bar_s: draft.first_bar_s,
                bars: draft.bars,
                loudness_lufs: draft.loudness_lufs,
                true_peak_db: draft.true_peak_db,
            };
            Some(m)
        }
        Err(e) => {
            // warning 写明三点：检测不可靠、D 侧错误里的置信度数值（低置信度时自带，
            // 如“置信度 1.03 低于阈值 2.0”）、可用 --bpm 指定（D 侧错误自带时不再重复）。
            let hint = if e.contains("--bpm") {
                String::new()
            } else {
                "；可用 --bpm 指定 BPM".to_string()
            };
            warnings.push(format!(
                "音乐 {src_rel} 未入库：音乐节拍检测不可靠（{e}）{hint}"
            ));
            None
        }
    }
}

/// 镜头草稿 → 写盘用的 IndexShot：事件按时间顺序编号（`ev:<stem>.<n>.<k>`），
/// 可剪点与词排序去重（确定函数，原则 ④）。词干用草稿自带的 `stem`
///（segments 已按调用方给的 id_stem 填好），不另传一份。
fn draft_to_index(d: &ShotDraft) -> IndexShot {
    let id_stem = &d.stem;
    let id = shot_id(id_stem, d.index);
    let mut cut_points_s = d.cut_points_s.clone();
    cut_points_s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    cut_points_s.dedup();
    let mut words: Vec<IndexWord> = d
        .words
        .iter()
        .map(|w| IndexWord {
            at_s: w.start_s,
            text: w.text.clone(),
        })
        .collect();
    words.sort_by(|a, b| {
        a.at_s
            .partial_cmp(&b.at_s)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.text.cmp(&b.text))
    });
    // 精确去重（同一时刻同一词只留一条）：比较位模式，不做 epsilon 比较
    //（clippy::float_cmp 禁止；重复值来自同一份计算，本来就是按位相同的数）。
    words.dedup_by(|a, b| a.at_s.to_bits() == b.at_s.to_bits() && a.text == b.text);
    let events: Vec<IndexEvent> = d
        .events
        .iter()
        .enumerate()
        .map(|(k, e)| IndexEvent {
            id: event_id(id_stem, d.index, k + 1),
            shot: id.clone(),
            at_s: e.at_s,
            kind: e.kind.clone(),
        })
        .collect();
    IndexShot {
        id,
        src: d.src_file.clone(),
        start_s: d.start_s,
        end_s: d.end_s,
        desc: d.desc.clone(),
        cut_points_s,
        // 画质只存原始指标（不做 0–1 聚合，阈值未决）；focus 保持 None（见汇报未决事项）。
        focus: None,
        authorized: None,
        quality: Some(d.quality.clone()),
        words,
        events,
    }
}

/// 人工标记落到镜头上：按 at 找到所在镜头，ID 用 mark_id(stem, shot_n, label)。
/// label 须符合 MarkId 的字符规则（core-model id.rs：非空 ASCII 字母/数字/下划线），
/// 不合规就 Err 报清楚；by 只认 human / ai / ai:<名字>（与加载器口径一致）。
/// 多个视频输入时，同一条标记对每个文件各落一次（at 是各源文件内秒）；
/// 单个视频输入时 at 落不到任何镜头内是输入错误。
fn apply_marks(
    marks: &[ManualMark],
    shots: &[IndexShot],
    id_stem: &str,
    src_rel: &str,
) -> Result<Vec<IndexMark>, String> {
    let mut out = Vec::new();
    let mut ordered: Vec<&IndexShot> = shots.iter().collect();
    ordered.sort_by(|a, b| {
        a.start_s
            .partial_cmp(&b.start_s)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for m in marks {
        if m.label.is_empty()
            || !m
                .label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(format!(
                "输入错误：标记 label `{}` 不合法：只允许 ASCII 字母、数字、下划线（MarkId 规则，如 mk:{}.1.goal）",
                m.label, id_stem
            ));
        }
        if !(m.by == "human" || m.by == "ai" || m.by.starts_with("ai:")) {
            return Err(format!(
                "输入错误：标记 `{}` 的 by `{}` 不合法，应为 human、ai 或 ai:<名字>",
                m.label, m.by
            ));
        }
        let shot = ordered
            .iter()
            .find(|s| m.at_s >= s.start_s && m.at_s < s.end_s);
        let Some(shot) = shot else {
            return Err(format!(
                "输入错误：标记 `{}` 的 at {} 不在 {} 的任何镜头内",
                m.label,
                fmt_dur(m.at_s),
                src_rel
            ));
        };
        // 从镜头 ID 反推 shot 序号：`shot:<stem>.<n>`。
        let n: usize = shot
            .id
            .strip_prefix("shot:")
            .and_then(|r| r.rsplit_once('.'))
            .and_then(|(_, n)| n.parse().ok())
            .unwrap_or(0);
        out.push(IndexMark {
            id: mark_id(id_stem, n, &m.label),
            shot: shot.id.clone(),
            at_s: m.at_s,
            by: m.by.clone(),
        });
    }
    Ok(out)
}

/// 读人工描述文件（JSON）：{"shot:<stem>.<n>": {"景别":..,"主体":..,"动作":..,"环境":..}}。
/// 这里只做形状检查；景别归一化与 validate_brief 在用到它的镜头上做（run_ingest 步骤 5）。
fn read_manual_desc(path: &Path) -> Result<BTreeMap<String, BTreeMap<String, String>>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("输入错误：读人工描述文件 {} 失败：{e}", path.display()))?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        format!(
            "输入错误：人工描述文件 {} 不是合法 JSON：{e}",
            path.display()
        )
    })?;
    let obj = v
        .as_object()
        .ok_or_else(|| format!("输入错误：人工描述文件 {} 顶层应为对象", path.display()))?;
    let mut out = BTreeMap::new();
    for (k, d) in obj {
        let m = d.as_object().ok_or_else(|| {
            format!("输入错误：人工描述 {k} 应为对象，如 {{\"景别\": \"近\", \"主体\": \"手\"}}")
        })?;
        let mut desc = BTreeMap::new();
        for (fk, fv) in m {
            let s = fv
                .as_str()
                .ok_or_else(|| format!("输入错误：人工描述 {k} 的字段 {fk} 应为字符串"))?;
            desc.insert(fk.clone(), s.to_string());
        }
        out.insert(k.clone(), desc);
    }
    Ok(out)
}

/// 读人工标记文件（YAML 或 JSON 列表）：[{at: "12.3s", label: goal, by: human}]。
/// at 是源文件内秒，可写 "12.3s" 或裸数字 12.3；by 缺省为 human。
fn read_manual_marks(path: &Path) -> Result<Vec<ManualMark>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("输入错误：读人工标记文件 {} 失败：{e}", path.display()))?;
    let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).map_err(|e| {
        format!(
            "输入错误：人工标记文件 {} 不是合法 YAML/JSON：{e}",
            path.display()
        )
    })?;
    let list = v
        .as_sequence()
        .ok_or_else(|| format!("输入错误：人工标记文件 {} 顶层应为列表", path.display()))?;
    let mut out = Vec::new();
    for (i, item) in list.iter().enumerate() {
        let m = item
            .as_mapping()
            .ok_or_else(|| format!("输入错误：人工标记文件第 {} 项应为映射", i + 1))?;
        let at = m
            .get(serde_yaml_ng::Value::String("at".to_string()))
            .ok_or_else(|| format!("输入错误：人工标记文件第 {} 项缺 at", i + 1))?;
        let at_s = match at {
            serde_yaml_ng::Value::Number(n) => n
                .as_f64()
                .ok_or_else(|| format!("输入错误：人工标记文件第 {} 项的 at 不是数字", i + 1))?,
            serde_yaml_ng::Value::String(s) => {
                let t = s.strip_suffix('s').unwrap_or(s);
                t.parse::<f64>().map_err(|_| {
                    format!(
                        "输入错误：人工标记文件第 {} 项的 at `{s}` 应写成 12.3s 这样",
                        i + 1
                    )
                })?
            }
            _ => {
                return Err(format!(
                    "输入错误：人工标记文件第 {} 项的 at 应写成 12.3s 这样",
                    i + 1
                ));
            }
        };
        let label = m
            .get(serde_yaml_ng::Value::String("label".to_string()))
            .and_then(|x| x.as_str())
            .ok_or_else(|| format!("输入错误：人工标记文件第 {} 项缺 label", i + 1))?
            .to_string();
        let by = m
            .get(serde_yaml_ng::Value::String("by".to_string()))
            .and_then(|x| x.as_str())
            .unwrap_or("human")
            .to_string();
        out.push(ManualMark { at_s, label, by });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stem_sanitize_is_deterministic() {
        assert_eq!(
            sanitize_stem("Arkansas_Hailstorm 720x1280"),
            "arkansas_hailstorm_720x1280"
        );
        assert_eq!(sanitize_stem("2026-11-23"), "m2026_11_23");
        assert_eq!(sanitize_stem("!!!"), "media");
        assert_eq!(sanitize_stem("a.mp4"), "a_mp4");
    }

    #[test]
    fn ids_follow_existing_conventions() {
        assert_eq!(
            shot_id("arkansas_hailstorm", 1),
            "shot:arkansas_hailstorm.1"
        );
        assert_eq!(
            event_id("arkansas_hailstorm", 2, 1),
            "ev:arkansas_hailstorm.2.1"
        );
        assert_eq!(mark_id("dymer_rescue", 3, "goal"), "mk:dymer_rescue.3.goal");
    }

    #[test]
    fn dur_format_matches_index_yaml() {
        assert_eq!(fmt_dur(20.0), "20s");
        assert_eq!(fmt_dur(4.48), "4.48s");
        assert_eq!(fmt_dur(0.65), "0.65s");
        assert_eq!(fmt_dur(0.0), "0s");
        assert_eq!(fmt_dur(12.345), "12.35s");
    }

    #[test]
    fn scale_normalization_covers_spoken_forms() {
        assert_eq!(normalize_scale("远景"), Some("远"));
        assert_eq!(normalize_scale("全景"), Some("全"));
        assert_eq!(normalize_scale("中景"), Some("中"));
        assert_eq!(normalize_scale("近景"), Some("近"));
        assert_eq!(normalize_scale("特写"), Some("特写"));
        assert_eq!(normalize_scale("远"), Some("远"));
        assert_eq!(normalize_scale("大特写"), None);
        assert_eq!(normalize_scale(""), None);
    }

    #[test]
    fn fnv_hash_is_stable() {
        assert_eq!(fnv_hash_hex(b"abc"), fnv_hash_hex(b"abc"));
        assert_ne!(fnv_hash_hex(b"abc"), fnv_hash_hex(b"abd"));
    }

    fn two_shots() -> Vec<IndexShot> {
        vec![
            IndexShot {
                id: "shot:demo.1".to_string(),
                src: "media/demo.mp4".to_string(),
                start_s: 0.0,
                end_s: 10.0,
                ..Default::default()
            },
            IndexShot {
                id: "shot:demo.2".to_string(),
                src: "media/demo.mp4".to_string(),
                start_s: 10.0,
                end_s: 20.0,
                ..Default::default()
            },
        ]
    }

    #[test]
    fn marks_land_on_the_shot_containing_at() {
        let shots = two_shots();
        let marks = vec![ManualMark {
            at_s: 12.3,
            label: "goal".to_string(),
            by: "human".to_string(),
        }];
        let out = apply_marks(&marks, &shots, "demo", "media/demo.mp4").unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "mk:demo.2.goal");
        assert_eq!(out[0].shot, "shot:demo.2");
        assert!((out[0].at_s - 12.3).abs() < 1e-9);
    }

    #[test]
    fn marks_reject_bad_label_and_out_of_range_at() {
        let shots = two_shots();
        let bad_label = vec![ManualMark {
            at_s: 1.0,
            label: "进 球".to_string(),
            by: "human".to_string(),
        }];
        assert!(apply_marks(&bad_label, &shots, "demo", "media/demo.mp4").is_err());
        let bad_by = vec![ManualMark {
            at_s: 1.0,
            label: "goal".to_string(),
            by: "someone".to_string(),
        }];
        assert!(apply_marks(&bad_by, &shots, "demo", "media/demo.mp4").is_err());
        let bad_at = vec![ManualMark {
            at_s: 25.0,
            label: "goal".to_string(),
            by: "human".to_string(),
        }];
        assert!(apply_marks(&bad_at, &shots, "demo", "media/demo.mp4").is_err());
    }

    #[test]
    fn manual_desc_and_marks_files_parse() {
        let dir = std::env::temp_dir().join(format!("clip-ingest-test-f-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let desc_path = dir.join("desc.json");
        std::fs::write(
            &desc_path,
            r#"{"shot:demo.1": {"景别": "近景", "主体": "手", "动作": "拧紧螺丝", "环境": "车间"}}"#,
        )
        .unwrap();
        let desc = read_manual_desc(&desc_path).unwrap();
        assert_eq!(desc["shot:demo.1"]["景别"], "近景");
        let marks_path = dir.join("marks.yaml");
        std::fs::write(&marks_path, "- {at: \"12.3s\", label: goal, by: human}\n").unwrap();
        let marks = read_manual_marks(&marks_path).unwrap();
        assert_eq!(marks.len(), 1);
        assert!((marks[0].at_s - 12.3).abs() < 1e-9);
        assert_eq!(marks[0].by, "human");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn music_id_reused_for_same_src_not_bumped() {
        // 同一 src 重跑复用旧 ID（M1 不漂成 M2）；新 src 才取号，且复用不消耗计数器。
        let mut existing = BTreeMap::new();
        existing.insert(
            "M1".to_string(),
            IndexMusic {
                id: "M1".to_string(),
                src: "media/a.m4a".to_string(),
                bpm: 120,
                meter: 4,
                first_bar_s: 0.0,
                bars: 3,
                loudness_lufs: None,
                true_peak_db: None,
            },
        );
        let mut next_n = 2;
        assert_eq!(next_music_id(&existing, "media/a.m4a", &mut next_n), "M1");
        assert_eq!(next_n, 2); // 复用不消耗计数器
        assert_eq!(next_music_id(&existing, "media/b.m4a", &mut next_n), "M2");
        assert_eq!(next_n, 3);
        assert_eq!(
            next_music_id(&BTreeMap::new(), "media/c.m4a", &mut next_n),
            "M3"
        );
    }

    fn plan_shots() -> BTreeMap<String, IndexShot> {
        let mut shots = BTreeMap::new();
        shots.insert(
            "shot:demo.1".to_string(),
            IndexShot {
                id: "shot:demo.1".to_string(),
                src: "media/demo.mp4".to_string(),
                start_s: 0.0,
                end_s: 10.0,
                desc: [
                    ("景别".to_string(), "近".to_string()),
                    ("主体".to_string(), "男子".to_string()),
                    ("动作".to_string(), "说话".to_string()),
                    ("环境".to_string(), "室内".to_string()),
                ]
                .into_iter()
                .collect(),
                ..Default::default()
            },
        );
        shots.insert(
            "shot:demo.2".to_string(),
            IndexShot {
                id: "shot:demo.2".to_string(),
                src: "media/demo.mp4".to_string(),
                start_s: 10.0,
                end_s: 20.0,
                desc: BTreeMap::new(),
                ..Default::default()
            },
        );
        shots
    }

    fn plan_store() -> VectorStore {
        let mut entries = BTreeMap::new();
        entries.insert(
            "shot:demo.1".to_string(),
            VectorEntry {
                shot: "shot:demo.1".to_string(),
                desc_hash: vectors::desc_hash("近，男子，说话，室内"),
                vec: vec![0.0; emb::EMB_DIM],
            },
        );
        VectorStore {
            model: emb::EMB_MODEL_ID.to_string(),
            dim: emb::EMB_DIM,
            entries,
        }
    }

    fn shot_items(shots: &BTreeMap<String, IndexShot>) -> Vec<(String, String)> {
        shots
            .values()
            .map(|shot| (shot.id.clone(), vectors::desc_text(&shot.desc)))
            .collect()
    }

    #[test]
    fn plan_embed_reuses_matching_model_and_hash() {
        let shots = plan_shots();
        let plan = plan_embed_items(&shot_items(&shots), &plan_store(), false);
        assert_eq!(plan.reused, 1, "模型与哈希一致就复用");
        assert!(plan.to_embed.is_empty());
        assert_eq!(plan.skipped, 1, "空 desc 的镜头跳过");
    }

    #[test]
    fn plan_embed_recomputes_on_hash_or_model_change_or_force() {
        let shots = plan_shots();
        // 描述改了 → 哈希变了 → 重算。
        let mut changed = plan_shots();
        changed
            .get_mut("shot:demo.1")
            .unwrap()
            .desc
            .insert("环境".to_string(), "室外".to_string());
        let plan = plan_embed_items(&shot_items(&changed), &plan_store(), false);
        assert_eq!(plan.reused, 0);
        assert_eq!(plan.to_embed.len(), 1);
        assert_eq!(plan.to_embed[0].0, "shot:demo.1");
        assert_eq!(plan.to_embed[0].1, "近，男子，说话，室外");
        // 模型换了 → 全重算。
        let mut other_model = plan_store();
        other_model.model = "openrouter/nvidia/nemotron-3.5-embed-8b:free".to_string();
        let plan = plan_embed_items(&shot_items(&shots), &other_model, false);
        assert_eq!(plan.reused, 0);
        assert_eq!(plan.to_embed.len(), 1);
        // force → 全重算，哪怕哈希一致。
        let plan = plan_embed_items(&shot_items(&shots), &plan_store(), true);
        assert_eq!(plan.reused, 0);
        assert_eq!(plan.to_embed.len(), 1);
        // 空库 → 全算。
        let plan = plan_embed_items(&shot_items(&shots), &VectorStore::default(), false);
        assert_eq!(plan.reused, 0);
        assert_eq!(plan.to_embed.len(), 1);
        assert_eq!(plan.skipped, 1);
    }

    #[test]
    fn image_embed_items_for_builds_whole_and_field_keys() {
        // D102：整描述一条 + 每个非空字段一条（键 `img:<id>` 与 `img:<id>#field`）。
        let mut desc = BTreeMap::new();
        desc.insert("景别".to_string(), "远".to_string());
        desc.insert("主体".to_string(), "工厂".to_string());
        desc.insert("动作".to_string(), "静止".to_string());
        desc.insert("环境".to_string(), "黄昏".to_string());
        let img = IndexImage {
            src: "media/pixabay/factory.jpg".to_string(),
            desc,
            w: Some(1920),
            h: Some(1080),
            authorized: None,
        };
        let items = image_embed_items_for("img:factory", &img);
        assert_eq!(items.len(), 4);
        assert_eq!(
            items[0],
            (
                "img:factory".to_string(),
                "远，工厂，静止，黄昏".to_string()
            )
        );
        assert_eq!(
            items[1],
            ("img:factory#subject".to_string(), "工厂".to_string())
        );
        assert_eq!(
            items[2],
            ("img:factory#action".to_string(), "静止".to_string())
        );
        assert_eq!(
            items[3],
            ("img:factory#environment".to_string(), "黄昏".to_string())
        );
        // 空字段不建条目（整描述只剩非空字段拼）。
        let mut desc2 = BTreeMap::new();
        desc2.insert("主体".to_string(), "工厂".to_string());
        let img2 = IndexImage {
            src: "x".to_string(),
            desc: desc2,
            w: None,
            h: None,
            authorized: None,
        };
        let items2 = image_embed_items_for("img:x", &img2);
        assert_eq!(items2.len(), 2);
        assert_eq!(items2[0], ("img:x".to_string(), "工厂".to_string()));
        assert_eq!(items2[1], ("img:x#subject".to_string(), "工厂".to_string()));
    }

    #[test]
    fn vector_key_alive_keeps_image_keys_and_drops_stale() {
        // D102：`#field` 派生键的主人是图片行——图片在，派生键就活着。
        let shots = plan_shots();
        let mut images = BTreeMap::new();
        images.insert(
            "img:factory".to_string(),
            IndexImage {
                src: "media/pixabay/factory.jpg".to_string(),
                desc: BTreeMap::new(),
                w: None,
                h: None,
                authorized: None,
            },
        );
        assert!(vector_key_alive("shot:demo.1", &shots, &images));
        assert!(vector_key_alive("img:factory", &shots, &images));
        assert!(vector_key_alive("img:factory#subject", &shots, &images));
        assert!(vector_key_alive("img:factory#action", &shots, &images));
        assert!(!vector_key_alive("shot:gone", &shots, &images));
        assert!(!vector_key_alive("img:gone", &shots, &images));
        assert!(!vector_key_alive("img:gone#subject", &shots, &images));
        assert!(!vector_key_alive("foo", &shots, &images));
    }

    #[test]
    fn plan_embed_items_reuses_image_entries_by_hash() {
        // D102：镜头与图片同跑一次回填，复用判定只看模型 + 哈希，与键种类无关。
        let mut store = plan_store();
        store.entries.insert(
            "img:factory".to_string(),
            VectorEntry {
                shot: "img:factory".to_string(),
                desc_hash: vectors::desc_hash("远，工厂，静止，黄昏"),
                vec: vec![0.0; emb::EMB_DIM],
            },
        );
        let items = vec![
            (
                "shot:demo.1".to_string(),
                "近，男子，说话，室内".to_string(),
            ),
            (
                "img:factory".to_string(),
                "远，工厂，静止，黄昏".to_string(),
            ),
            ("img:sea".to_string(), "远，海浪，拍打，海岸".to_string()),
        ];
        let plan = plan_embed_items(&items, &store, false);
        assert_eq!(plan.reused, 2, "镜头与图片各复用一条");
        assert_eq!(plan.to_embed.len(), 1);
        assert_eq!(plan.to_embed[0].0, "img:sea");
    }

    #[test]
    fn patch_analysis_line_only_touches_that_line() {
        let dir = std::env::temp_dir().join(format!("clip-embed-test-a-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("media")).unwrap();
        let before = "shots: {}\nevents: {}\nmusic: {}\nmarks: {}\nanalysis: {asr: faster-whisper small, tool: clip-ingest}\nsources: {}\n";
        std::fs::write(dir.join("media/index.yaml"), before).unwrap();
        let mut analysis = BTreeMap::new();
        analysis.insert("asr".to_string(), "faster-whisper small".to_string());
        analysis.insert("tool".to_string(), "clip-ingest".to_string());
        patch_analysis_emb(&dir, emb::EMB_MODEL_ID, &analysis).unwrap();
        let after = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
        let before_lines: Vec<&str> = before.lines().collect();
        let after_lines: Vec<&str> = after.lines().collect();
        assert_eq!(before_lines.len(), after_lines.len());
        for (i, (b, a)) in before_lines.iter().zip(after_lines.iter()).enumerate() {
            if i == 4 {
                assert!(a.contains("emb: openrouter/qwen/qwen3-embedding-8b"), "{a}");
                assert!(a.contains("tool: clip-ingest"), "{a}");
            } else {
                assert_eq!(b, a, "第 {i} 行不动");
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn patch_analysis_line_appends_when_missing() {
        let dir = std::env::temp_dir().join(format!("clip-embed-test-b-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("media")).unwrap();
        std::fs::write(dir.join("media/index.yaml"), "shots: {}\n").unwrap();
        patch_analysis_emb(&dir, emb::EMB_MODEL_ID, &BTreeMap::new()).unwrap();
        let after = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
        assert_eq!(
            after,
            "shots: {}\nanalysis: {emb: openrouter/qwen/qwen3-embedding-8b}\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn run_embed_all_reused_needs_no_key_and_patches_analysis() {
        // 全复用路径不调网络：环境里有没有密钥都不影响。
        let dir = std::env::temp_dir().join(format!("clip-embed-test-c-{}", std::process::id()));
        let shots = plan_shots();
        let mut analysis = BTreeMap::new();
        analysis.insert("tool".to_string(), "clip-ingest".to_string());
        index::write_index(
            &dir,
            &shots,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &analysis,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        vectors::write_store(&dir, &plan_store()).unwrap();
        let before = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
        let summary = run_embed(&dir, false).unwrap();
        assert_eq!(summary["embedded"].as_u64(), Some(0));
        assert_eq!(summary["reused"].as_u64(), Some(1));
        assert_eq!(summary["skipped"].as_u64(), Some(1));
        assert_eq!(summary["model"].as_str(), Some(emb::EMB_MODEL_ID));
        let after = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
        let before_lines: Vec<&str> = before.lines().collect();
        let after_lines: Vec<&str> = after.lines().collect();
        assert_eq!(before_lines.len(), after_lines.len());
        for (i, (b, a)) in before_lines.iter().zip(after_lines.iter()).enumerate() {
            if b.starts_with("analysis:") {
                assert!(a.contains("emb: openrouter/qwen/qwen3-embedding-8b"), "{a}");
            } else {
                assert_eq!(b, a, "第 {i} 行不动");
            }
        }
        // force 时全重算：无密钥应报缺密钥（不静默跳过）。
        let saved_key = std::env::var("MAGPIE_API_KEY").ok();
        std::env::remove_var("MAGPIE_API_KEY");
        let err = run_embed(&dir, true).unwrap_err();
        assert!(err.contains("MAGPIE_API_KEY"), "{err}");
        match saved_key {
            Some(v) => std::env::set_var("MAGPIE_API_KEY", v),
            None => std::env::remove_var("MAGPIE_API_KEY"),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sidecar_missing_is_upload_default() {
        // 无 sidecar → None，调用方走上传缺省口径（D49）。
        let dir = std::env::temp_dir().join(format!("clip-sidecar-test-a-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("clip.mp4");
        std::fs::write(&file, b"fake").unwrap();
        let (prov, warn) = read_sidecar(&file).unwrap();
        assert!(prov.is_none());
        assert!(warn.is_none());
        let up = upload_provenance();
        assert_eq!(up.source_platform, "user_upload");
        assert_eq!(up.license, "own");
        assert_eq!(up.risk, "clean");
        assert_eq!(up.source_url, "");
        assert!(!up.fetched_at.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sidecar_parses_and_risk_is_rederived() {
        // sidecar 的 risk 按 D31 映射重算：手写 risk=clean 但 license=cc-by
        // 缺 attribution → 按映射记 unknown 并 warning（D37/D41）。
        let dir = std::env::temp_dir().join(format!("clip-sidecar-test-b-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("clip.mp4");
        std::fs::write(&file, b"fake").unwrap();
        std::fs::write(
            sidecar_path(&file),
            r#"{"source_url": "https://incompetech.com/music/royalty-free/index.html", "source_platform": "incompetech", "author": "Kevin MacLeod", "license": "cc-by", "license_url": "https://creativecommons.org/licenses/by/4.0/", "attribution": "", "risk": "clean", "fetched_at": "2026-12-02T08:00:00Z", "tags": ["calm"]}"#,
        )
        .unwrap();
        let (prov, warn) = read_sidecar(&file).unwrap();
        let p = prov.unwrap();
        assert_eq!(p.risk, "unknown", "CC BY 缺 attribution 须记 unknown");
        assert!(warn.is_some(), "{warn:?}");
        assert_eq!(p.tags, vec!["calm".to_string()]);
        assert_eq!(p.fetched_at, "2026-12-02T08:00:00Z");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sidecar_rejects_bad_enum_and_missing_platform() {
        let dir = std::env::temp_dir().join(format!("clip-sidecar-test-c-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("clip.mp4");
        std::fs::write(&file, b"fake").unwrap();
        std::fs::write(
            sidecar_path(&file),
            r#"{"source_platform": "nowhere", "license": "cc0"}"#,
        )
        .unwrap();
        assert!(read_sidecar(&file).is_err());
        std::fs::write(sidecar_path(&file), r#"{"license": "cc0"}"#).unwrap();
        assert!(
            read_sidecar(&file).is_err(),
            "缺 source_platform 须报输入错误"
        );
        std::fs::write(sidecar_path(&file), r#"{"source_platform": "pixabay""#).unwrap();
        assert!(read_sidecar(&file).is_err(), "非法 JSON 须报输入错误");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn now_iso8601_is_utc_shaped() {
        // 形状：YYYY-MM-DDTHH:MM:SSZ；值本身是入库时间，不冻结具体数值。
        let s = now_iso8601();
        assert_eq!(s.len(), 20, "{s}");
        assert!(s.ends_with('Z') && s.as_bytes()[10] == b'T', "{s}");
        assert!(s[..4].parse::<u32>().is_ok() && s[..4].parse::<u32>().unwrap() >= 2026);
    }

    #[test]
    fn draft_to_index_numbers_events_and_sorts_words() {
        let draft = ShotDraft {
            src_file: "media/demo.mp4".to_string(),
            stem: "demo".to_string(),
            index: 2,
            start_s: 10.0,
            end_s: 20.0,
            frames: vec![],
            desc: BTreeMap::new(),
            desc_source: DescSource::None,
            words: vec![
                WordDraft {
                    text: "b".to_string(),
                    start_s: 12.0,
                    end_s: 12.4,
                },
                WordDraft {
                    text: "a".to_string(),
                    start_s: 11.0,
                    end_s: 11.4,
                },
                WordDraft {
                    text: "a".to_string(),
                    start_s: 11.0,
                    end_s: 11.4,
                },
            ],
            cut_points_s: vec![15.0, 13.0, 13.0],
            events: vec![
                EventDraft {
                    kind: "pause".to_string(),
                    at_s: 13.0,
                },
                EventDraft {
                    kind: "pause".to_string(),
                    at_s: 18.0,
                },
            ],
            quality: Quality {
                blur: 10.0,
                shake: 0.1,
                luma: 100.0,
                clipped: 0.0,
            },
        };
        let shot = draft_to_index(&draft);
        assert_eq!(shot.id, "shot:demo.2");
        assert_eq!(shot.cut_points_s, vec![13.0, 15.0]);
        assert_eq!(shot.words.len(), 2, "重复词去重");
        assert_eq!(shot.words[0].text, "a");
        assert_eq!(shot.events[0].id, "ev:demo.2.1");
        assert_eq!(shot.events[1].id, "ev:demo.2.2");
        assert_eq!(shot.focus, None, "C-M1 不出 focus（未决）");
        assert!(shot.quality.is_some());
    }
}

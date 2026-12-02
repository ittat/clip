//! `clip execute`（C-M3 后续 lane，设计 §4.4/§5/U22 已定）：执行命令——
//! 把 `generators.yaml` 里已 commit 的库查找条目锁定：跑反向检查，通过/警告后
//! 写 `locks/generate.lock.json`、把条目 `lock_ref` 写成指针、删占位卡。
//!
//! 五步管线的第④步（锁定）与第⑤步（入库登记）之间的一步：propose/commit 只写
//! 意图（`generators.yaml` + 占位卡，不写锁，D22），本命令是唯一写
//! `locks/generate.lock.json` 的入口（仿 TTS 锁的 `write_tts_lock` 守卫：
//! 变更集绝不能写锁）。
//!
//! 确定性（原则⑦）：全程不调网络、不读时钟、不写时间戳；锁记录里不含时间、
//! 路径以外的过程量。`library_version` 与 `entry_hash` 都是内容的函数。
//! 幂等：已锁定的跳过、不写任何东西；拒绝的条目再次执行得同一结果、文件
//! 不再重复写（只在值真的变了时才写盘）。
//!
//! 本命令不读 `content.yaml`、不写 `{gen:}` 引用——那是 U4 的 lane（消费接线），
//! 不在本 lane 做；执行后内容怎么被 compile/时间线消费，见 U4。

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::process::ExitCode;

use core_collab::generate::{self, LockCheck, LockRecord, ProvenanceSnapshot};
use core_model::{Image, ImageId, Music, MusicId, Project, Shot, ShotId};
use core_store::{load, write_edited, write_generate_lock, SourceSet};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{EXIT_FORMAT, EXIT_INTERNAL};
use crate::generate_check::{
    check_music_beats, classify_loudness, compare_image_desc, FramingOutcome, ImageBrief,
    ImageCheckVerdict, ImageDesc, LoudnessVerdict, MusicBeatCheck, MusicBeatInfo,
};

/// 锁文件相对路径（U22 已定：`locks/generate.lock.json`，与 TTS 锁同族）。
const GENERATE_LOCK_FILE: &str = "locks/generate.lock.json";

/// 生图比对的 interim 阈值（U20 未校准前的临时值，与 resynth 的
/// `ALIGN_MIN_PERMILLE = 500` 同量级；必须写进锁记录的 check 里，校准后重定，
/// 不静默冻结假阈值）。
pub const IMAGE_CHECK_THRESHOLD_PERMILLE: i64 = 500;

type YamlValue = serde_yaml_ng::Value;
type YamlMapping = serde_yaml_ng::Mapping;

/// `locks/generate.lock.json` 的形状：与 TTS 锁同族（`{entries, format}` +
/// pretty JSON + 末尾换行；未动条目重写后逐字节不变）。
#[derive(Serialize, Deserialize)]
struct GenerateLockFile {
    entries: BTreeMap<String, LockRecord>,
    format: u32,
}

impl Default for GenerateLockFile {
    fn default() -> Self {
        GenerateLockFile {
            entries: BTreeMap::new(),
            format: 1,
        }
    }
}

fn yaml_key(key: &str) -> YamlValue {
    YamlValue::String(key.to_string())
}

fn get_str<'a>(m: &'a YamlMapping, key: &str) -> Option<&'a str> {
    m.get(yaml_key(key)).and_then(|v| v.as_str())
}

fn get_u64(m: &YamlMapping, key: &str) -> Option<u64> {
    m.get(yaml_key(key)).and_then(|v| v.as_u64())
}

fn get_mapping<'a>(m: &'a YamlMapping, key: &str) -> Option<&'a YamlMapping> {
    m.get(yaml_key(key)).and_then(|v| v.as_mapping())
}

fn opt_bool_str(v: Option<bool>) -> &'static str {
    match v {
        None => "none",
        Some(true) => "true",
        Some(false) => "false",
    }
}

/// FNV-1a 64 hex（复用 `generate::fnv_mix`，与指纹同款确定性哈希，不依赖 Rust 版本）。
fn fnv_hex(bytes: &[u8]) -> String {
    let h = generate::fnv_mix(0xcbf2_9ce4_8422_2325, bytes);
    format!("{h:016x}")
}

/// 库版本（U22）：FNV-1a hex，对 `media/index.yaml` 字节 + 有
/// `media/images.yaml` 时其字节做哈希；只作审计，不做漂移判定（漂移只看 entry_hash）。
fn library_version(index_bytes: &[u8], images_bytes: Option<&[u8]>) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    h = generate::fnv_mix(h, index_bytes);
    if let Some(b) = images_bytes {
        h = generate::fnv_mix(h, b);
    }
    format!("{h:016x}")
}

/// 条目索引记录的规范化文本（video）：字段按固定顺序、desc 按键排序
/// （BTreeMap 已排序），末尾附 `media.sources` 表里的 src 内容哈希。
/// 同一条目同一文本 → 同一哈希（原则⑦）；任一字段变 → 文本变 → 哈希变。
fn canonical_shot(id: &str, shot: &Shot, src_hash: &str) -> String {
    let mut s = String::from("kind=video\n");
    s.push_str(&format!("id={id}\n"));
    s.push_str(&format!("src={}\n", shot.src));
    s.push_str(&format!("src_in={}\n", shot.src_in.0));
    s.push_str(&format!("src_out={}\n", shot.src_out.0));
    s.push_str("cut_points=");
    for (i, cp) in shot.cut_points.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&cp.0.to_string());
    }
    s.push('\n');
    s.push_str(&format!("authorized={}\n", opt_bool_str(shot.authorized)));
    for (k, v) in &shot.desc {
        s.push_str(&format!("desc.{k}={v}\n"));
    }
    if let Some(f) = shot.focus {
        s.push_str(&format!("focus={f}\n"));
    }
    if let Some(q) = &shot.quality {
        s.push_str(&format!(
            "quality.blur={}\nquality.shake={}\nquality.luma={}\nquality.clipped={}\n",
            q.blur, q.shake, q.luma, q.clipped
        ));
    }
    s.push_str(&format!("src_hash={src_hash}\n"));
    s
}

/// 条目索引记录的规范化文本（image）：同 `canonical_shot` 的口径。
fn canonical_image(id: &str, img: &Image, src_hash: &str) -> String {
    let mut s = String::from("kind=image\n");
    s.push_str(&format!("id={id}\n"));
    s.push_str(&format!("src={}\n", img.src));
    for (k, v) in &img.desc {
        s.push_str(&format!("desc.{k}={v}\n"));
    }
    if let Some(w) = img.w {
        s.push_str(&format!("w={w}\n"));
    }
    if let Some(h) = img.h {
        s.push_str(&format!("h={h}\n"));
    }
    s.push_str(&format!("authorized={}\n", opt_bool_str(img.authorized)));
    s.push_str(&format!("src_hash={src_hash}\n"));
    s
}

/// 条目索引记录的规范化文本（music）：同 `canonical_shot` 的口径。
fn canonical_music(id: &str, m: &Music, src_hash: &str) -> String {
    let mut s = String::from("kind=music\n");
    s.push_str(&format!("id={id}\n"));
    s.push_str(&format!("src={}\n", m.src));
    s.push_str(&format!("bpm={}\n", m.bpm));
    s.push_str(&format!("meter={}\n", m.meter));
    s.push_str(&format!("first_bar={}\n", m.first_bar.0));
    s.push_str(&format!("bars={}\n", m.bars));
    s.push_str(&format!("beat={}\n", m.beat.0));
    s.push_str(&format!("src_hash={src_hash}\n"));
    s
}

/// 库里解出的条目（candidate 已按 kind 解析成对应 ID 并查到表里）。
enum Resolved<'a> {
    Image(&'a Image),
    Video(&'a Shot),
    Music(&'a Music),
}

impl<'a> Resolved<'a> {
    fn src(&self) -> &'a str {
        match self {
            Resolved::Image(img) => &img.src,
            Resolved::Video(shot) => &shot.src,
            Resolved::Music(m) => &m.src,
        }
    }
}

/// 条目内容哈希（U22）：FNV-1a hex，对条目索引记录的规范化文本做哈希。
fn entry_hash(resolved: &Resolved<'_>, candidate: &str, p: &Project) -> String {
    let text = match resolved {
        Resolved::Image(img) => {
            let src_hash = p
                .media
                .sources
                .get(&img.src)
                .map(String::as_str)
                .unwrap_or("");
            canonical_image(candidate, img, src_hash)
        }
        Resolved::Video(shot) => {
            let src_hash = p
                .media
                .sources
                .get(&shot.src)
                .map(String::as_str)
                .unwrap_or("");
            canonical_shot(candidate, shot, src_hash)
        }
        Resolved::Music(m) => {
            let src_hash = p
                .media
                .sources
                .get(&m.src)
                .map(String::as_str)
                .unwrap_or("");
            canonical_music(candidate, m, src_hash)
        }
    };
    fnv_hex(text.as_bytes())
}

/// spec duration 的下限秒数：`60` → 60，`30-120` → 30（与 core-collab 的
/// `parse_min_duration` 同款口径，本 lane 不改它、只在 clip 侧复述解析）。
fn parse_min_duration_secs(spec: &str) -> Result<f64, String> {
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

/// 所需小节数（D62）：`ceil((最小时长秒 - first_bar 秒) / (240 / bpm))`，一小节 = 4 拍 =
/// 240/bpm 秒；无 duration 时调用方传 `required_bars = 1`，不走这里。
/// 口径统一（2026-12-02，原则⑤⑦）：与 propose 侧 `music_duration_secs`（core-collab）
/// 同一时长定义——总秒数 = 小节数 × 4 × 60/bpm + first_bar，即总秒数含 first_bar；
/// 这里反推所需小节数时须先减 first_bar 再 ceil，propose 命中必须蕴含 execute 通过，
/// 同一需求不能两处两样。min_secs <= first_bar 时需 0 小节。
/// bpm == 0 时无法算，返回 `None`（调用方拒绝锁定，不编数字）。
// 工作区禁浮点运算，这里窄 allow：只算 ceil，不进求解（同 `music_duration_secs` 的口径）。
#[allow(clippy::float_arithmetic)]
fn required_bars_for(min_secs: f64, bpm: u32, first_bar_secs: f64) -> Option<u32> {
    if bpm == 0 || !min_secs.is_finite() || min_secs < 0.0 {
        return None;
    }
    let remaining = (min_secs - first_bar_secs).max(0.0);
    let bars = (remaining * f64::from(bpm) / 240.0).ceil();
    if bars > f64::from(u32::MAX) {
        return None;
    }
    Some(bars as u32)
}

/// first_bar（flicks）→ 秒（与 propose 侧 `music_duration_secs` 同款换算）。
// 工作区禁浮点运算，这里窄 allow：只做单位换算，不进求解。
#[allow(clippy::float_arithmetic)]
fn first_bar_secs(m: &Music) -> f64 {
    m.first_bar.0 as f64 / core_model::FLICKS_PER_SECOND as f64
}

/// 一条 generator 条目的处理结果。
#[derive(Debug)]
enum Decision {
    /// 已锁定：写进锁文件的记录（调用方再写 `lock_ref`、删占位卡）。
    /// Box 化：LockRecord 体大，不 Box 会触发 `large_enum_variant`。
    Locked { record: Box<LockRecord> },
    /// 跳过执行：不写锁、不动条目与占位卡。
    Skipped { reason: String },
    /// 拒绝锁定：不写锁；把 check 写进条目、占位卡 reason 更新
    /// （state 仅 stale_ref 时改，其余保持 generating）。
    /// Box 化：LockCheck 体大，不 Box 会触发 `large_enum_variant`。
    Refused {
        check: Box<LockCheck>,
        placeholder_reason: String,
        placeholder_state: Option<String>,
    },
}

fn refused(check: LockCheck, reason: &str) -> Decision {
    Decision::Refused {
        check: Box::new(check),
        placeholder_reason: reason.to_string(),
        placeholder_state: None,
    }
}

fn refused_check(kind: &str, note: &str) -> LockCheck {
    LockCheck {
        kind: kind.to_string(),
        verdict: "refused".to_string(),
        note: note.to_string(),
        ..LockCheck::default()
    }
}

/// 占位卡的轻量视图（只取 execute 需要的两个字段）。
struct PlaceholderLite {
    id: String,
    created_by: String,
}

fn placeholders_of(root: &YamlValue) -> Vec<PlaceholderLite> {
    let Some(items) = root.get("placeholders").and_then(|p| p.as_sequence()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for it in items {
        let Some(m) = it.as_mapping() else {
            continue;
        };
        if let (Some(id), Some(created_by)) = (get_str(m, "id"), get_str(m, "created_by")) {
            out.push(PlaceholderLite {
                id: id.to_string(),
                created_by: created_by.to_string(),
            });
        }
    }
    out
}

/// 对一条 generator 条目做决策（只读，不写盘；写盘由调用方按决策统一做）。
fn decide(
    entry: &YamlMapping,
    placeholders: &[PlaceholderLite],
    p: &Project,
    library_version: &str,
) -> Decision {
    let id = get_str(entry, "id").unwrap_or("?");
    let kind = get_str(entry, "kind").unwrap_or("");
    match kind {
        "tts" => {
            return Decision::Skipped {
                reason: "tts 走 `clip resynth`，不走 execute".to_string(),
            };
        }
        "chart" | "diagram" | "graph" => {
            return Decision::Skipped {
                reason: "chart 未接入插件，不执行（D82）".to_string(),
            };
        }
        "image" | "video" | "music" => {}
        _ => {
            return Decision::Skipped {
                reason: format!("未知 kind `{kind}`，不执行"),
            };
        }
    }
    let status = get_str(entry, "status").unwrap_or("");
    match status {
        "library_miss" => {
            return Decision::Skipped {
                reason: "库里没有（library_miss），不执行".to_string(),
            };
        }
        "library_hit" => {}
        _ => {
            return Decision::Skipped {
                reason: format!("状态 `{status}` 不可执行"),
            };
        }
    }
    if let Some(lr) = get_str(entry, "lock_ref") {
        if !lr.is_empty() {
            return Decision::Skipped {
                reason: "已锁定".to_string(),
            };
        }
    }
    let candidate = match get_str(entry, "candidate") {
        Some(c) if !c.is_empty() => c.to_string(),
        _ => {
            return refused(
                refused_check(kind, "命中条目缺 candidate，无法锁定"),
                "命中条目缺 candidate，无法锁定",
            );
        }
    };
    let fingerprint = match get_str(entry, "fingerprint") {
        Some(f) if !f.is_empty() => f.to_string(),
        _ => {
            return refused(
                refused_check(kind, "指纹缺失，无法锁定"),
                "指纹缺失，无法锁定",
            );
        }
    };
    // model 取条目 fingerprint 的 model 段（即包 id；lib-music 无模型，
    // 生产者就是确定性筛选本身，不编一个模型名）。
    let Some((model, _)) = fingerprint.split_once(':') else {
        return refused(
            refused_check(kind, "指纹格式损坏，无法锁定"),
            "指纹格式损坏，无法锁定",
        );
    };
    let model = model.to_string();
    let package = match get_str(entry, "package") {
        Some(pkg) if !pkg.is_empty() => pkg.to_string(),
        _ => {
            return refused(
                refused_check(kind, "包 id 缺失，无法锁定"),
                "包 id 缺失，无法锁定",
            );
        }
    };
    let slot = get_str(entry, "slot").unwrap_or("").to_string();
    let pick = match get_u64(entry, "pick") {
        Some(v) if v >= 1 && v <= u32::MAX as u64 => v as u32,
        _ => {
            return refused(
                refused_check(kind, "pick 不合法（须 ≥ 1），无法锁定"),
                "pick 不合法（须 ≥ 1），无法锁定",
            );
        }
    };
    let empty_spec = YamlMapping::new();
    let spec = get_mapping(entry, "spec").unwrap_or(&empty_spec);
    let created_by = placeholders
        .iter()
        .find(|ph| ph.id == id)
        .map(|ph| ph.created_by.clone())
        .unwrap_or_else(|| "human".to_string());

    // 先解出库条目：id 不合法或条目不在库里 → stale_ref（§5.2 漂移处理：
    // 占位卡 + 待决，编译不阻塞；reason 写明是“已删”还是“id 不合法”）。
    let stale = |reason: &str| Decision::Refused {
        check: Box::new(refused_check(kind, reason)),
        placeholder_reason: reason.to_string(),
        placeholder_state: Some("stale_ref".to_string()),
    };
    let resolved = match kind {
        "image" => {
            let Ok(id) = ImageId::parse(&candidate) else {
                return stale(&format!("候选 id `{candidate}` 不是合法的图片 id"));
            };
            match p.media.images.get(&id) {
                Some(img) => Resolved::Image(img),
                None => return stale("库条目已删"),
            }
        }
        "video" => {
            let Ok(id) = ShotId::parse(&candidate) else {
                return stale(&format!("候选 id `{candidate}` 不是合法的镜头 id"));
            };
            match p.media.shots.get(&id) {
                Some(shot) => Resolved::Video(shot),
                None => return stale("库条目已删"),
            }
        }
        _ => {
            let Ok(id) = MusicId::parse(&candidate) else {
                return stale(&format!("候选 id `{candidate}` 不是合法的配乐 id"));
            };
            match p.media.music.get(&id) {
                Some(m) => Resolved::Music(m),
                None => return stale("库条目已删"),
            }
        }
    };
    // 来源快照：命中本应有 provenance 行，缺行是数据损坏，拒绝锁定、不编造。
    let Some(prov) = p.media.provenance.get(resolved.src()) else {
        let note = "命中条目缺 provenance 行，拒绝锁定（数据损坏，不编造快照）";
        return refused(refused_check(kind, note), note);
    };
    let snapshot = ProvenanceSnapshot::from_provenance(prov);

    // 反向检查（用 `generate_check.rs` 的纯函数；检查结果写进锁记录或条目 check）。
    let check = match resolved {
        Resolved::Image(img) => {
            let brief = ImageBrief {
                subject: get_str(spec, "subject").unwrap_or("").to_string(),
                action: get_str(spec, "action").unwrap_or("").to_string(),
                environment: get_str(spec, "environment").unwrap_or("").to_string(),
            };
            // spec 提供了哪些字段要记明，供人分辨“未指定”与“不匹配”；
            // 只写了 subject 的一句话 spec，action/environment 留空串，不编造。
            let mut spec_fields = Vec::new();
            for k in ["subject", "action", "environment", "framing"] {
                if spec.get(yaml_key(k)).is_some() {
                    spec_fields.push(k.to_string());
                }
            }
            let spec_framing = get_str(spec, "framing");
            let desc = ImageDesc {
                scale: img.desc.get("景别").cloned().unwrap_or_default(),
                subject: img.desc.get("主体").cloned().unwrap_or_default(),
                action: img.desc.get("动作").cloned().unwrap_or_default(),
                environment: img.desc.get("环境").cloned().unwrap_or_default(),
            };
            let c = compare_image_desc(&brief, spec_framing, &desc, IMAGE_CHECK_THRESHOLD_PERMILLE);
            let framing = match c.framing {
                FramingOutcome::Equal => "equal",
                FramingOutcome::Adjacent => "adjacent",
                FramingOutcome::Conflict => "conflict",
            }
            .to_string();
            let base = LockCheck {
                kind: kind.to_string(),
                verdict: String::new(),
                note: String::new(),
                threshold_permille: Some(IMAGE_CHECK_THRESHOLD_PERMILLE),
                total_permille: Some(c.total_permille),
                subject_permille: Some(c.subject_permille),
                action_permille: Some(c.action_permille),
                environment_permille: Some(c.environment_permille),
                framing: Some(framing),
                spec_fields,
                ..LockCheck::default()
            };
            match c.verdict {
                ImageCheckVerdict::HardFilter => {
                    let note = c.reasons.join("；");
                    return refused(
                        LockCheck {
                            verdict: "refused".to_string(),
                            note: note.clone(),
                            ..base
                        },
                        &note,
                    );
                }
                ImageCheckVerdict::Demote => LockCheck {
                    verdict: "warn".to_string(),
                    note: c.reasons.join("；"),
                    ..base
                },
                ImageCheckVerdict::Pass => LockCheck {
                    verdict: "pass".to_string(),
                    note: format!(
                        "总分 {}‰，阈值 {}‰",
                        c.total_permille, IMAGE_CHECK_THRESHOLD_PERMILLE
                    ),
                    ..base
                },
            }
        }
        Resolved::Video(_) => {
            // D70：视频不新增检查；只验条目仍在库里即可锁，入库结果即检查结果。
            LockCheck {
                kind: kind.to_string(),
                verdict: "pass".to_string(),
                note: "入库结果即检查结果（D70）".to_string(),
                ..LockCheck::default()
            }
        }
        Resolved::Music(m) => {
            let required_bars = match get_str(spec, "duration") {
                None => 1,
                Some(d) => match parse_min_duration_secs(d) {
                    Ok(min) => match required_bars_for(min, m.bpm, first_bar_secs(m)) {
                        Some(b) => b,
                        None => {
                            let note = "BPM 为 0，无法算所需小节数，拒绝锁定";
                            return refused(refused_check(kind, note), note);
                        }
                    },
                    Err(e) => {
                        let note = format!("spec duration 不合法：{e}，拒绝锁定");
                        return refused(refused_check(kind, &note), &note);
                    }
                },
            };
            match check_music_beats(
                &MusicBeatInfo {
                    bpm: m.bpm,
                    meter: m.meter,
                    bars: m.bars,
                },
                required_bars,
            ) {
                MusicBeatCheck::Rejected {
                    required_bars,
                    actual_bars,
                    reason,
                } => {
                    return refused(
                        LockCheck {
                            kind: kind.to_string(),
                            verdict: "refused".to_string(),
                            note: reason.clone(),
                            required_bars: Some(required_bars),
                            actual_bars: Some(actual_bars),
                            ..LockCheck::default()
                        },
                        &reason,
                    );
                }
                MusicBeatCheck::Ok { bars } => {
                    // 响度：不调 ffmpeg 实测——D63 定响度在入库时量、检查只读存量，
                    // 但 IndexMusic 无响度字段、入库时根本没量，所以本次响度一律
                    // 走 `classify_loudness(None, …)` 的 NotMeasured → Incomplete
                    // （D10：标注后继续锁定）。阈值参数在未测量时不起作用
                    // （函数先短路返回 NotMeasured），传 0.0 占位、不冻结任何真实阈值。
                    let loudness = classify_loudness(None, 0.0, 0.0, 0.0, 0.0);
                    debug_assert!(matches!(loudness, LoudnessVerdict::NotMeasured));
                    LockCheck {
                        kind: kind.to_string(),
                        verdict: "incomplete".to_string(),
                        note: format!(
                            "节拍通过（{bars} 小节 ≥ 需 {required_bars} 小节）；响度未实测（U13）：入库时未量响度，本次不阻塞锁定"
                        ),
                        required_bars: Some(required_bars),
                        actual_bars: Some(bars),
                        loudness: Some("not_measured".to_string()),
                        ..LockCheck::default()
                    }
                }
            }
        }
    };

    Decision::Locked {
        record: Box::new(LockRecord {
            provider: package,
            model,
            fingerprint,
            kind: kind.to_string(),
            slot,
            entry_ref: Some(candidate.clone()),
            created_by,
            entry_hash: entry_hash(&resolved, &candidate, p),
            library_version: library_version.to_string(),
            pick,
            provenance: snapshot,
            check,
        }),
    }
}

/// 每条的处理结果（输出用）。
struct ItemResult {
    id: String,
    kind: String,
    outcome: &'static str,
    reason: String,
}

fn print_results(results: &[ItemResult], json_out: bool) {
    let locked = results.iter().filter(|r| r.outcome == "locked").count();
    let skipped = results.iter().filter(|r| r.outcome == "skipped").count();
    let refused = results.iter().filter(|r| r.outcome == "refused").count();
    if json_out {
        println!(
            "{}",
            json!({
                "status": "ok",
                "results": results.iter().map(|r| json!({
                    "id": r.id,
                    "kind": r.kind,
                    "result": r.outcome,
                    "reason": r.reason,
                })).collect::<Vec<_>>(),
                "locked": locked,
                "skipped": skipped,
                "refused": refused,
            })
        );
    } else {
        for r in results {
            println!("{} {}：{}", r.id, r.outcome, r.reason);
        }
        println!("锁定 {locked} 条，跳过 {skipped} 条，拒绝 {refused} 条");
    }
}

fn print_empty_note(json_out: bool, note: &str) {
    if json_out {
        println!("{}", json!({ "status": "ok", "results": [], "note": note }));
    } else {
        println!("{note}");
    }
}

fn read_generate_lock(dir: &Path) -> Result<GenerateLockFile, String> {
    match fs::read_to_string(dir.join(GENERATE_LOCK_FILE)) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("锁文件解析失败：{e}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(GenerateLockFile::default()),
        Err(e) => Err(format!("读锁文件失败：{e}")),
    }
}

/// 写锁文件：与已存在的文件字节相同则不写（未动条目逐字节不变）。
fn write_generate_lock_if_changed(dir: &Path, lock: &GenerateLockFile) -> Result<(), String> {
    let mut text =
        serde_json::to_string_pretty(lock).map_err(|e| format!("锁文件序列化失败：{e}"))?;
    text.push('\n');
    let existing = fs::read_to_string(dir.join(GENERATE_LOCK_FILE)).unwrap_or_default();
    if existing == text {
        return Ok(());
    }
    write_generate_lock(dir, text.as_bytes()).map_err(|e| format!("写锁文件失败：{e}"))
}

/// 执行命令：`clip execute <dir> [--id <gen-id>] [--json]`。
/// 全部条目处理完即退出 0（refused/skip 是记录在案的结果，不是错误，仿 find 的
/// 退出码 0 口径）；工程目录无效、generators.yaml 损坏等才按既有口径报错
/// （format 2 / internal 3，仿 `resynth_cmd`）。
pub fn execute_cmd(dir: &Path, only_id: Option<&str>, json_out: bool) -> ExitCode {
    let gen_path = dir.join("generators.yaml");
    if !gen_path.exists() {
        print_empty_note(json_out, "没有待执行的 generate 条目");
        return ExitCode::SUCCESS;
    }
    let original_text = match fs::read_to_string(&gen_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("读 generators.yaml 失败：{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    };
    let mut root: YamlValue = match serde_yaml_ng::from_str(&original_text) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("generators.yaml 解析失败：{e}");
            return ExitCode::from(EXIT_FORMAT);
        }
    };
    let Some(root_map) = root.as_mapping_mut() else {
        eprintln!("generators.yaml 顶层不是映射");
        return ExitCode::from(EXIT_FORMAT);
    };
    let gen_count = match root_map.get(yaml_key("generators")) {
        None => 0,
        Some(v) => match v.as_sequence() {
            Some(s) => s.len(),
            None => {
                eprintln!("generators.yaml 的 generators 不是序列");
                return ExitCode::from(EXIT_FORMAT);
            }
        },
    };
    if gen_count == 0 {
        print_empty_note(json_out, "没有待执行的 generate 条目");
        return ExitCode::SUCCESS;
    }
    // 先校验：每条须是映射且有字符串 id（损坏的生成记录是格式错误，不静默跳过）。
    for g in root_map
        .get(yaml_key("generators"))
        .and_then(|v| v.as_sequence())
        .into_iter()
        .flatten()
    {
        let Some(m) = g.as_mapping() else {
            eprintln!("generators.yaml 里有非映射的条目");
            return ExitCode::from(EXIT_FORMAT);
        };
        if get_str(m, "id").is_none() {
            eprintln!("generators.yaml 里有缺 id 的条目");
            return ExitCode::from(EXIT_FORMAT);
        }
    }
    if let Some(want) = only_id {
        let found = root_map
            .get(yaml_key("generators"))
            .and_then(|v| v.as_sequence())
            .is_some_and(|s| {
                s.iter()
                    .any(|g| g.as_mapping().and_then(|m| get_str(m, "id")) == Some(want))
            });
        if !found {
            print_empty_note(json_out, &format!("没有 id 为 {want} 的 generate 条目"));
            return ExitCode::SUCCESS;
        }
    }

    // 工程索引（shots/music/images/provenance/sources）：复用现有的读盘入口
    // （SourceSet + load，与 resynth 同款），不另发明 loader。
    let src = match SourceSet::read_dir(dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取工程失败：{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    };
    let p = match load(&src) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("工程无效：{e}");
            return ExitCode::from(EXIT_FORMAT);
        }
    };
    let mut lock = match read_generate_lock(dir) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(EXIT_FORMAT);
        }
    };
    let index_bytes = fs::read(dir.join("media/index.yaml")).unwrap_or_default();
    let images_bytes = fs::read(dir.join("media/images.yaml")).ok();
    let lib_version = library_version(&index_bytes, images_bytes.as_deref());

    // 第一遍：只读决策（不写盘）。
    let placeholders = placeholders_of(&root);
    let mut decisions: Vec<(usize, Decision)> = Vec::new();
    for i in 0..gen_count {
        let entry = root
            .get("generators")
            .and_then(|v| v.as_sequence())
            .and_then(|s| s.get(i))
            .and_then(|v| v.as_mapping())
            .expect("已校验过条目是映射");
        let id = get_str(entry, "id").unwrap_or("?");
        if let Some(want) = only_id {
            if id != want {
                continue;
            }
        }
        let d = decide(entry, &placeholders, &p, &lib_version);
        decisions.push((i, d));
    }

    // 第二遍：按决策写盘（只在值真的变了时才改，幂等：二次执行不写任何东西）。
    let mut gens_changed = false;
    let mut lock_changed = false;
    let mut results: Vec<ItemResult> = Vec::new();
    for (i, d) in decisions {
        let entry_id = root
            .get("generators")
            .and_then(|v| v.as_sequence())
            .and_then(|s| s.get(i))
            .and_then(|v| v.as_mapping())
            .and_then(|m| get_str(m, "id"))
            .unwrap_or("?")
            .to_string();
        let kind = root
            .get("generators")
            .and_then(|v| v.as_sequence())
            .and_then(|s| s.get(i))
            .and_then(|v| v.as_mapping())
            .and_then(|m| get_str(m, "kind"))
            .unwrap_or("")
            .to_string();
        match d {
            Decision::Locked { record } => {
                let candidate = record.entry_ref.clone().unwrap_or_default();
                let warn_note = if record.check.verdict == "warn" {
                    format!("（警告：{}）", record.check.note)
                } else if record.check.verdict == "incomplete" {
                    format!("（{}）", record.check.note)
                } else {
                    String::new()
                };
                // 写锁记录（已存在则合并：同 key 覆盖，内容由同一输入算出、逐字节相同）。
                lock.entries.insert(entry_id.clone(), *record);
                lock_changed = true;
                // 条目 lock_ref 写成指针。
                let entry = root
                    .get_mut("generators")
                    .and_then(|v| v.as_sequence_mut())
                    .and_then(|s| s.get_mut(i))
                    .and_then(|v| v.as_mapping_mut())
                    .expect("已校验过条目是映射");
                entry.insert(
                    yaml_key("lock_ref"),
                    YamlValue::String(format!("{GENERATE_LOCK_FILE}#{entry_id}")),
                );
                gens_changed = true;
                // 占位卡已解决：从 placeholders 表里删掉（D27 的出口检查读的就是这张表）。
                if let Some(phs) = root
                    .get_mut("placeholders")
                    .and_then(|v| v.as_sequence_mut())
                {
                    if let Some(pos) = phs.iter().position(|ph| {
                        ph.as_mapping().and_then(|m| get_str(m, "id")) == Some(entry_id.as_str())
                    }) {
                        phs.remove(pos);
                        gens_changed = true;
                    }
                }
                results.push(ItemResult {
                    id: entry_id,
                    kind,
                    outcome: "locked",
                    reason: format!("已锁定 {candidate}{warn_note}"),
                });
            }
            Decision::Skipped { reason } => {
                results.push(ItemResult {
                    id: entry_id,
                    kind,
                    outcome: "skipped",
                    reason,
                });
            }
            Decision::Refused {
                check,
                placeholder_reason,
                placeholder_state,
            } => {
                let reason = check.note.clone();
                // 条目存本次 check 记录（lock_ref 保持 null）；与已存的相同则不写。
                let check_value = serde_yaml_ng::to_value(&check).unwrap_or(YamlValue::Null);
                {
                    let entry = root
                        .get_mut("generators")
                        .and_then(|v| v.as_sequence_mut())
                        .and_then(|s| s.get_mut(i))
                        .and_then(|v| v.as_mapping_mut())
                        .expect("已校验过条目是映射");
                    if entry.get(yaml_key("check")) != Some(&check_value) {
                        entry.insert(yaml_key("check"), check_value);
                        gens_changed = true;
                    }
                }
                // 占位卡 reason 更新（state 保持 generating，stale_ref 除外）。
                if let Some(phs) = root
                    .get_mut("placeholders")
                    .and_then(|v| v.as_sequence_mut())
                {
                    if let Some(ph) = phs.iter_mut().find(|ph| {
                        ph.as_mapping().and_then(|m| get_str(m, "id")) == Some(entry_id.as_str())
                    }) {
                        if let Some(m) = ph.as_mapping_mut() {
                            if get_str(m, "reason") != Some(placeholder_reason.as_str()) {
                                m.insert(yaml_key("reason"), YamlValue::String(placeholder_reason));
                                gens_changed = true;
                            }
                            if let Some(state) = placeholder_state {
                                if get_str(m, "state") != Some(state.as_str()) {
                                    m.insert(yaml_key("state"), YamlValue::String(state));
                                    gens_changed = true;
                                }
                            }
                        }
                    }
                }
                results.push(ItemResult {
                    id: entry_id,
                    kind,
                    outcome: "refused",
                    reason,
                });
            }
        }
    }

    if gens_changed {
        let text = serde_yaml_ng::to_string(&root).unwrap_or_default();
        if text != original_text {
            if let Err(e) = write_edited(dir, "generators.yaml", &text) {
                eprintln!("写 generators.yaml 失败：{e}");
                return ExitCode::from(EXIT_INTERNAL);
            }
        }
    }
    if lock_changed {
        if let Err(e) = write_generate_lock_if_changed(dir, &lock) {
            eprintln!("{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    }
    print_results(&results, json_out);
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_model::tick::Tick;
    use core_model::{Quality, ShotWord};

    fn shot_fixture() -> Shot {
        Shot {
            src: "media/b.mp4".to_string(),
            src_in: Tick(0),
            src_out: Tick(20 * 705_600_000),
            cut_points: vec![Tick(5 * 705_600_000)],
            focus: Some(0.8),
            authorized: Some(true),
            desc: [
                ("景别".to_string(), "远".to_string()),
                ("主体".to_string(), "工厂".to_string()),
                ("动作".to_string(), "静止".to_string()),
                ("环境".to_string(), "黄昏".to_string()),
            ]
            .into_iter()
            .collect(),
            quality: Some(Quality {
                blur: 12.5,
                shake: 0.3,
                luma: 120.0,
                clipped: 0.01,
            }),
            words: vec![ShotWord {
                at: Tick(0),
                text: "工厂".to_string(),
            }],
        }
    }

    #[test]
    fn entry_hash_is_deterministic_and_sensitive() {
        let shot = shot_fixture();
        let a = fnv_hex(canonical_shot("shot:B.2", &shot, "aaaa0000").as_bytes());
        let b = fnv_hex(canonical_shot("shot:B.2", &shot, "aaaa0000").as_bytes());
        assert_eq!(a, b, "同一输入两次 entry_hash 相同");
        assert_eq!(a.len(), 16);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        // 换一个条目描述则 entry_hash 变。
        let mut shot2 = shot.clone();
        shot2.desc.insert("主体".to_string(), "夜市".to_string());
        let c = fnv_hex(canonical_shot("shot:B.2", &shot2, "aaaa0000").as_bytes());
        assert_ne!(a, c, "描述变了 entry_hash 必须变");
        // src 内容哈希变了也变（sources 表是哈希输入的一部分）。
        let d = fnv_hex(canonical_shot("shot:B.2", &shot, "bbbb1111").as_bytes());
        assert_ne!(a, d, "src 内容哈希变了 entry_hash 必须变");
        // 换一个条目 id 也变（id 是规范化文本的一部分）。
        let e = fnv_hex(canonical_shot("shot:B.3", &shot, "aaaa0000").as_bytes());
        assert_ne!(a, e, "条目 id 变了 entry_hash 必须变");
    }

    #[test]
    fn library_version_is_deterministic_and_sensitive() {
        let a = library_version(b"index-bytes", Some(b"images-bytes"));
        let b = library_version(b"index-bytes", Some(b"images-bytes"));
        assert_eq!(a, b, "同一输入两次 library_version 相同");
        assert_eq!(a.len(), 16);
        // index 字节变了则变。
        assert_ne!(a, library_version(b"index-bytes-2", Some(b"images-bytes")));
        // images 字节变了则变。
        assert_ne!(a, library_version(b"index-bytes", Some(b"images-bytes-2")));
        // 无 images.yaml 时只算 index（与有空 images 不是同一值也不必相同，
        // 只要确定：同一输入同一值）。
        let c = library_version(b"index-bytes", None);
        assert_eq!(c, library_version(b"index-bytes", None));
    }

    #[test]
    fn required_bars_derives_from_duration_and_bpm() {
        // 120 BPM 一小节 2 秒：30 秒需 15 小节（first_bar=0）。
        assert_eq!(required_bars_for(30.0, 120, 0.0), Some(15));
        // 33 秒需 ceil(16.5) = 17 小节（first_bar=0）。
        assert_eq!(required_bars_for(33.0, 120, 0.0), Some(17));
        // first_bar=2 秒时先减再 ceil：33 秒需 ceil((33-2)/2) = 16 小节。
        assert_eq!(required_bars_for(33.0, 120, 2.0), Some(16));
        // 需求被 first_bar 盖过：min_secs <= first_bar 时需 0 小节。
        assert_eq!(required_bars_for(2.0, 120, 2.0), Some(0));
        assert_eq!(required_bars_for(1.0, 120, 2.0), Some(0));
        // 100 BPM 一小节 2.4 秒：60 秒需 25 小节（first_bar=0）。
        assert_eq!(required_bars_for(60.0, 100, 0.0), Some(25));
        // 0 秒需 0 小节。
        assert_eq!(required_bars_for(0.0, 120, 0.0), Some(0));
        // BPM 为 0 无法算，不编数字。
        assert_eq!(required_bars_for(30.0, 0, 0.0), None);
        // 非法输入不编数字。
        assert_eq!(required_bars_for(-1.0, 120, 0.0), None);
        assert_eq!(required_bars_for(f64::NAN, 120, 0.0), None);
    }

    #[test]
    fn parse_min_duration_secs_matches_collab() {
        // f64 不用 assert_eq（工作区禁浮点比较）：用差值断言。
        assert!((parse_min_duration_secs("60").unwrap() - 60.0).abs() < 1e-9);
        assert!((parse_min_duration_secs("30-120").unwrap() - 30.0).abs() < 1e-9);
        assert!((parse_min_duration_secs(" 30 - 120 ").unwrap() - 30.0).abs() < 1e-9);
        assert!(parse_min_duration_secs("abc").is_err());
        assert!(parse_min_duration_secs("120-30").is_err());
        assert!(parse_min_duration_secs("-5").is_err());
    }

    #[test]
    fn lock_file_merge_keeps_untouched_entries_byte_stable() {
        // 仿 TTS 锁“未动条目逐字节不变”：已有条目不动、新增一条后，
        // 已有条目在文件里的文本块逐字节相同（只比块，不比整文件——
        // 整文件多了新条目的行；嵌套后的缩进与独立序列化不同，所以
        // 按行抽块比对，不直接拿独立序列化的文本做子串）。
        fn entry_block(text: &str, key: &str) -> String {
            let lines: Vec<&str> = text.lines().collect();
            let start = lines
                .iter()
                .position(|l| l.contains(&format!("\"{key}\"")))
                .unwrap_or_else(|| panic!("锁文件里找不到 {key}：\n{text}"));
            let mut end = start;
            for (i, l) in lines.iter().enumerate().skip(start + 1) {
                if *l == "    }" || *l == "    }," {
                    end = i;
                    break;
                }
            }
            // 块尾闭合行的逗号只表示“后面还有条目”，不是条目内容本身：
            // 比对时只去掉最后一行的尾逗号，块内值行的逗号不动。
            let mut block: Vec<&str> = lines[start..=end].to_vec();
            if let Some(last) = block.last_mut() {
                *last = last.strip_suffix(',').unwrap_or(last);
            }
            block.join("\n")
        }
        let mut lock = GenerateLockFile::default();
        let rec1 = LockRecord {
            provider: "lib-image".to_string(),
            model: "lib-image".to_string(),
            fingerprint: "lib-image:0000000000000001".to_string(),
            kind: "image".to_string(),
            slot: "S2.b1.visual[1]".to_string(),
            entry_ref: Some("img:factory".to_string()),
            created_by: "human".to_string(),
            entry_hash: "aaaaaaaaaaaaaaaa".to_string(),
            library_version: "bbbbbbbbbbbbbbbb".to_string(),
            pick: 1,
            provenance: ProvenanceSnapshot::default(),
            check: LockCheck {
                kind: "image".to_string(),
                verdict: "pass".to_string(),
                note: "总分 1000‰，阈值 500‰".to_string(),
                ..LockCheck::default()
            },
        };
        lock.entries
            .insert("gen:img.S2.1".to_string(), rec1.clone());
        let before = serde_json::to_string_pretty(&lock).unwrap();
        // 新增第二条（排在后面的 key）。
        let mut rec2 = rec1.clone();
        rec2.fingerprint = "lib-video:0000000000000002".to_string();
        rec2.kind = "video".to_string();
        rec2.entry_ref = Some("shot:D.1".to_string());
        lock.entries.insert("gen:vid.S2.2".to_string(), rec2);
        let after = serde_json::to_string_pretty(&lock).unwrap();
        assert_eq!(
            entry_block(&before, "gen:img.S2.1"),
            entry_block(&after, "gen:img.S2.1"),
            "未动条目重写后逐字节不变：\n{after}"
        );
        // 合并后读回，两条都在、第一条的值与写入时一致。
        let back: GenerateLockFile = serde_json::from_str(&after).unwrap();
        assert_eq!(back.entries.len(), 2);
        assert_eq!(back.entries["gen:img.S2.1"], rec1);
    }
}

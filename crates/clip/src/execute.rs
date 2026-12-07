//! `clip execute`（C-M3 后续 lane，设计 §4.4/§5/U22 已定）：执行命令——
//! 把 `generators.yaml` 里已 commit 的库查找条目锁定：跑反向检查，通过/警告后
//! 写 `locks/generate.lock.json`、把条目 `lock_ref` 写成指针、删占位卡，
//! 并把 `{gen:}` 引用写进 `content.yaml` 对应槽位（D88 写侧：锁定成功时写，
//! 锁与引用同一刻成立，写完后 load 立即可解析；image 引用照常写，见 U24/D95）。
//!
//! 五步管线的第④步（锁定）与第⑤步（入库登记）之间的一步：propose/commit 只写
//! 意图（`generators.yaml` + 占位卡，不写锁，D22），本命令是唯一写
//! `locks/generate.lock.json` 的入口（仿 TTS 锁的 `write_tts_lock` 守卫：
//! 变更集绝不能写锁）。
//!
//! 确定性（原则⑦）：除 image 检查的 spec 向量外不调网络（D103：
//! spec 字段向量在检查时一次批量 embed；无密钥/调用失败时向量记 None、
//! 检查降级警告，仍锁定）、不读时钟、不写时间戳；锁记录里不含时间、
//! 路径以外的过程量。`library_version` 与 `entry_hash` 都是内容的函数。
//! 幂等：已锁定的跳过、不写任何东西；拒绝的条目再次执行得同一结果、文件
//! 不再重复写（只在值真的变了时才写盘）。
//!
//! 执行后内容怎么被 compile/时间线消费，见 U4（`{gen:}` 引用在 load 时解析）。

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::process::ExitCode;

use core_collab::gen_ref::{read_slot_ref, write_gen_ref};
use core_collab::generate::{self, LockCheck, LockRecord, ProvenanceSnapshot};
use core_model::{BeatId, Fit, ImageId, Music, MusicId, Project, SectionId, ShotId};
use core_store::{
    entry_hash, load_for_execute, write_edited, write_generate_lock, LibraryEntry, SourceSet,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{EXIT_FORMAT, EXIT_INTERNAL};
use crate::generate_check::{
    check_music_beats, classify_loudness, compare_image_desc, FieldVecs, FramingOutcome,
    ImageCheckVerdict, ImageDesc, LoudnessMeasurement, LoudnessVerdict, MusicBeatCheck,
    MusicBeatInfo, LOUDNESS_CLIP_TRUE_PEAK_DB, LOUDNESS_MAX_ATTEN_DB, LOUDNESS_SILENCE_FLOOR_LUFS,
    LOUDNESS_TARGET_LUFS,
};
use crate::ingest::emb;
use crate::ingest::vectors::{self, VectorStore};

/// 锁文件相对路径（U22 已定：`locks/generate.lock.json`，与 TTS 锁同族）。
const GENERATE_LOCK_FILE: &str = "locks/generate.lock.json";

/// 生图比对的阈值（D103 语义度量已校准，2026-12-04 样本扩充后仍维持）：
/// 650‰（余弦 0.65）。校准样本：真实 VLM 描述（A7 样片 5 镜头 + C-M1
/// 验收库 + U24 真帧）；匹配 25 对最低 0.638、跨事件不匹配 440 对最高
/// 0.629，650 落在间隙 (0.629, 0.638) 上沿：匹配通过 24/25、跨事件误通过
/// 0/440。D97 的 300‰ 是字符级 Levenshtein 分数的阈值，已作废（度量换了，
/// 阈值不能沿用）。必须写进锁记录的 check 里；换描述模型重校准（D68/D103）。
pub const IMAGE_CHECK_THRESHOLD_PERMILLE: i64 = 650;

/// 生图比对的失败档（D112，U7 校准 2026-12-04）：总分低于 200‰ 时记
/// `failed_check` 进待决队列（仍锁定、不阻塞、不删除）。校准依据：540 对
/// 不匹配全部 ≥222‰，200 低于全部不匹配，是保守 tripwire；匹配侧最低
/// 0.638，失败档远在其下。零字段总分 0 不算失败（无可比对字段，不是“完全
/// 无关”）：`image_failed_check` 要求至少一个字段有分。
pub const IMAGE_FAILED_CHECK_PERMILLE: i64 = 200;

/// 生图失败档判定（D112）：总分低于失败档，且至少一个字段有可比对分数
/// （零字段总分 0 是“无证据”，不是“完全无关”，不进失败档）。
fn image_failed_check(total_permille: i64, fields: [Option<i64>; 3]) -> bool {
    total_permille < IMAGE_FAILED_CHECK_PERMILLE && fields.iter().any(|f| f.is_some())
}

type YamlValue = serde_yaml_ng::Value;
type YamlMapping = serde_yaml_ng::Mapping;

/// `locks/generate.lock.json` 的形状：与 TTS 锁同族（`{entries, format}` +
/// pretty JSON + 末尾换行；未动条目重写后逐字节不变）。
#[derive(Serialize, Deserialize)]
pub(crate) struct GenerateLockFile {
    pub(crate) entries: BTreeMap<String, LockRecord>,
    pub(crate) format: u32,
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

/// 槽位所属的段落（D88 冻结检查用）：music 的 slot 本身就是段落 id；
/// visual 的 slot `S2.b1.visual[0]` → 节拍 `S2.b1` → 含它的段落。
/// slot 不认识时返回 None（调用方不因它多报错，写引用时再报清）。
fn section_of_slot(p: &Project, slot: &str) -> Option<SectionId> {
    if let Ok(sid) = SectionId::parse(slot) {
        return Some(sid);
    }
    let (beat, _) = slot.split_once(".visual[")?;
    let bid = BeatId::parse(beat).ok()?;
    p.sections
        .iter()
        .find(|(_, s)| s.beats.contains(&bid))
        .map(|(sid, _)| sid.clone())
}

/// music slot（段落 id）→ 该段落的节拍 id 列表（structure 顺序）；visual 时为空。
fn section_beats_of_slot(p: &Project, slot: &str) -> Vec<String> {
    let Ok(sid) = SectionId::parse(slot) else {
        return Vec::new();
    };
    p.sections
        .get(&sid)
        .map(|s| s.beats.iter().map(|b| b.to_string()).collect())
        .unwrap_or_default()
}

/// spec 提供了哪些字段（D100）：spec 映射里出现的键；
/// 供人分辨“未指定”与“不匹配”，framing 也记（不进总分）。
fn spec_fields_of(spec: &YamlMapping) -> Vec<String> {
    let mut out = Vec::new();
    for k in ["subject", "action", "environment", "framing"] {
        if spec.get(yaml_key(k)).is_some() {
            out.push(k.to_string());
        }
    }
    out
}

/// spec 已指定字段的语义向量（D103）：一次批量 embed，按
/// [subject, action, environment] 顺序；未指定的字段记 None。
/// 无密钥或调用失败时全记 None（调用方按 D103 降级处理，不报错、不阻塞锁定）。
fn embed_spec_fields(spec: &YamlMapping, specified: &[String]) -> [Option<Vec<f32>>; 3] {
    let mut out: [Option<Vec<f32>>; 3] = [None, None, None];
    if !emb::available() {
        return out;
    }
    let fields = ["subject", "action", "environment"];
    let mut idx: Vec<usize> = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    for (i, f) in fields.iter().enumerate() {
        if !specified.iter().any(|k| k == f) {
            continue;
        }
        if let Some(s) = get_str(spec, f) {
            if !s.trim().is_empty() {
                idx.push(i);
                texts.push(s.to_string());
            }
        }
    }
    if texts.is_empty() {
        return out;
    }
    let Ok(provider) = emb::EmbProvider::from_env() else {
        return out;
    };
    let Ok(vecs) = provider.embed(&texts) else {
        return out;
    };
    for (i, v) in idx.into_iter().zip(vecs.into_iter()) {
        out[i] = Some(v);
    }
    out
}

/// 对一条 generator 条目做决策（只读，不写盘；写盘由调用方按决策统一做）。
/// `vec_store` 是 vectors.bin 的入库字段向量（D103；模型/维度不符时调用方
/// 传空库）；`spec_vecs` 是本条目 spec 已指定字段的语义向量（D103，
/// 调用方在第一遍里一次批量 embed；无向量时记 None）。
fn decide(
    entry: &YamlMapping,
    placeholders: &[PlaceholderLite],
    p: &Project,
    library_version: &str,
    vec_store: &VectorStore,
    spec_vecs: &[Option<Vec<f32>>; 3],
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
    // D88：visual 引用写进已冻结段落时整条锁定跳过（锁与引用是一次操作，
    // 写不进就不锁——否则锁了也落不了引用，二次 execute 又因“已锁定”跳过，
    // 引用永远落不了）；music 不冻结（D87/D-10），不查。
    if kind == "image" || kind == "video" {
        if let Some(sid) = section_of_slot(p, &slot) {
            if p.frozen.contains_key(&sid) {
                return Decision::Skipped {
                    reason: format!(
                        "段落 {sid} 已冻结：锁定后引用写不进 content.yaml，先解冻再执行"
                    ),
                };
            }
        }
    }
    // D95：image + rigid 槽位拒绝锁定——图片没有天然时长，rigid 不适用；
    // 改 fit: fixed + len 或 fit: fill。
    if kind == "image" {
        if let Some((beat, rest)) = slot.split_once(".visual[") {
            if let (Ok(bid), Some(idx)) = (
                BeatId::parse(beat),
                rest.strip_suffix(']').and_then(|n| n.parse::<usize>().ok()),
            ) {
                if let Some(vis) = p.beats.get(&bid).and_then(|b| b.visual.get(idx)) {
                    if vis.fit == Fit::Rigid {
                        let note =
                            "图片没有天然时长，fit: rigid 不适用，改 fit: fixed + len 或 fit: fill";
                        return refused(refused_check(kind, note), note);
                    }
                }
            }
        }
    }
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
                Some(img) => LibraryEntry::Image(img),
                None => return stale("库条目已删"),
            }
        }
        "video" => {
            let Ok(id) = ShotId::parse(&candidate) else {
                return stale(&format!("候选 id `{candidate}` 不是合法的镜头 id"));
            };
            match p.media.shots.get(&id) {
                Some(shot) => LibraryEntry::Video(shot),
                None => return stale("库条目已删"),
            }
        }
        _ => {
            let Ok(id) = MusicId::parse(&candidate) else {
                return stale(&format!("候选 id `{candidate}` 不是合法的配乐 id"));
            };
            match p.media.music.get(&id) {
                Some(m) => LibraryEntry::Music(m),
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
        LibraryEntry::Image(img) => {
            // spec 提供了哪些字段要记明，供人分辨“未指定”与“不匹配”；
            // D100：一句话 spec 只比写了的字段——没写的字段不参与总分
            // （`expand_image_brief_fields` 从 spec_fields 算出），不编 0 分。
            let spec_fields = spec_fields_of(spec);
            let specified = crate::generate_check::expand_image_brief_fields(&spec_fields);
            let spec_framing = get_str(spec, "framing");
            let desc = ImageDesc {
                scale: img.desc.get("景别").cloned().unwrap_or_default(),
                subject: img.desc.get("主体").cloned().unwrap_or_default(),
                action: img.desc.get("动作").cloned().unwrap_or_default(),
                environment: img.desc.get("环境").cloned().unwrap_or_default(),
            };
            // D103：入库字段向量来自 vectors.bin 的 `img:<id>#field` 键
            // （入库时算好）；spec 向量由调用方一次批量 embed。
            // 任一侧缺失时该字段记 None、不参与总分（不编 0 分）。
            let desc_vecs: [Option<Vec<f32>>; 3] = ["subject", "action", "environment"]
                .iter()
                .map(|f| {
                    vec_store
                        .entries
                        .get(&format!("{candidate}#{f}"))
                        .map(|e| e.vec.clone())
                })
                .collect::<Vec<_>>()
                .try_into()
                .unwrap_or([None, None, None]);
            let field_vecs = FieldVecs {
                spec: spec_vecs.clone(),
                desc: desc_vecs,
            };
            let c = compare_image_desc(
                spec_framing,
                &desc,
                IMAGE_CHECK_THRESHOLD_PERMILLE,
                &specified,
                Some(&field_vecs),
            );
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
                subject_permille: c.subject_permille,
                action_permille: c.action_permille,
                environment_permille: c.environment_permille,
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
                ImageCheckVerdict::Demote => {
                    // D112：总分低于失败档且有可比对字段 → failed_check
                    // （仍锁定、不阻塞、不删除，只进待决队列）。
                    if image_failed_check(
                        c.total_permille,
                        [
                            c.subject_permille,
                            c.action_permille,
                            c.environment_permille,
                        ],
                    ) {
                        LockCheck {
                            verdict: "failed_check".to_string(),
                            note: format!(
                                "{}（总分低于失败档 {}‰，已进待决队列）",
                                c.reasons.join("；"),
                                IMAGE_FAILED_CHECK_PERMILLE
                            ),
                            ..base
                        }
                    } else {
                        LockCheck {
                            verdict: "warn".to_string(),
                            note: c.reasons.join("；"),
                            ..base
                        }
                    }
                }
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
        LibraryEntry::Video(_) => {
            // D70：视频不新增检查；只验条目仍在库里即可锁，入库结果即检查结果。
            LockCheck {
                kind: kind.to_string(),
                verdict: "pass".to_string(),
                note: "入库结果即检查结果（D70）".to_string(),
                ..LockCheck::default()
            }
        }
        LibraryEntry::Music(m) => {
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
                    // 响度：D63——入库时量一次（`Music.loudness_lufs` / `true_peak_db`），
                    // 检查只读存量，不对音频重算。旧库无字段 → NotMeasured → Incomplete
                    // （D10：标注后继续锁定；回填走 `clip ingest --force`）。
                    // 阈值是已校准常量（U13，D96）：目标 -16 LUFS、可补 12 dB、
                    // 静音下限 -60 LUFS、削波上限 +1.0 dBTP。
                    let stored = match (m.loudness_lufs, m.true_peak_db) {
                        (Some(l), Some(t)) => Some(LoudnessMeasurement {
                            integrated_lufs: l,
                            true_peak_db: t,
                        }),
                        _ => None,
                    };
                    let loudness = classify_loudness(
                        stored.as_ref(),
                        LOUDNESS_TARGET_LUFS,
                        LOUDNESS_MAX_ATTEN_DB,
                        LOUDNESS_SILENCE_FLOOR_LUFS,
                        LOUDNESS_CLIP_TRUE_PEAK_DB,
                    );
                    let base = LockCheck {
                        kind: kind.to_string(),
                        verdict: String::new(),
                        note: String::new(),
                        required_bars: Some(required_bars),
                        actual_bars: Some(bars),
                        loudness_lufs: m.loudness_lufs,
                        true_peak_db: m.true_peak_db,
                        ..LockCheck::default()
                    };
                    let beat_note = format!("节拍通过（{bars} 小节 ≥ 需 {required_bars} 小节）");
                    match loudness {
                        LoudnessVerdict::Pass => LockCheck {
                            verdict: "pass".to_string(),
                            note: format!(
                                "{beat_note}；响度通过（{:.1} LUFS，目标 {:.1} LUFS）",
                                m.loudness_lufs.unwrap_or(f64::NAN),
                                LOUDNESS_TARGET_LUFS
                            ),
                            loudness: Some("pass".to_string()),
                            ..base
                        },
                        LoudnessVerdict::WarnCorrectable {
                            suggested_level_db,
                        } => LockCheck {
                            verdict: "warn".to_string(),
                            note: format!(
                                "{beat_note}；响度偏响（{:.1} LUFS，比目标 {:.1} LUFS 高），建议 level {suggested_level_db}dB",
                                m.loudness_lufs.unwrap_or(f64::NAN),
                                LOUDNESS_TARGET_LUFS
                            ),
                            loudness: Some("warn".to_string()),
                            suggested_level_db: Some(suggested_level_db),
                            ..base
                        },
                        LoudnessVerdict::NotMeasured => LockCheck {
                            verdict: "incomplete".to_string(),
                            note: format!(
                                "{beat_note}；响度未实测：旧库无响度字段（`clip ingest --force` 回填），本次不阻塞锁定"
                            ),
                            loudness: Some("not_measured".to_string()),
                            ..base
                        },
                        LoudnessVerdict::Reject { reason } => {
                            return refused(
                                LockCheck {
                                    verdict: "refused".to_string(),
                                    note: format!("{beat_note}；响度拒绝锁定：{reason}"),
                                    loudness: Some("reject".to_string()),
                                    ..base
                                },
                                &reason,
                            );
                        }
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
            entry_hash: entry_hash(&resolved, &candidate, &p.media),
            // D115：重找键随锁写下（src 内容哈希 + 视频窗口）；旧锁缺失即 None。
            src_hash: p.media.sources.get(resolved.src()).cloned(),
            src_in: match &resolved {
                LibraryEntry::Video(shot) => Some(shot.src_in.0),
                _ => None,
            },
            src_out: match &resolved {
                LibraryEntry::Video(shot) => Some(shot.src_out.0),
                _ => None,
            },
            library_version: library_version.to_string(),
            pick,
            provenance: snapshot,
            check,
        }),
    }
}

/// 每条的处理结果（输出用）。`failed_check` 为真时该条已进待决队列
/// （D112：仍锁定、不阻塞、不删除）。
/// `ref_written`（D127）：已锁定条目的引用是否写进 content.yaml——
/// locked 且 false = 锁了但引用未写入（汇总要单列）；backfilled 为 true；
/// 其余 outcome 不用此字段（false）。
struct ItemResult {
    id: String,
    kind: String,
    outcome: &'static str,
    reason: String,
    failed_check: bool,
    ref_written: bool,
}

/// execute 汇总计数（D127）：锁定条目按“引用是否写进 content.yaml”拆开——
/// 只报“锁定 N 条”会把“锁了但片里没用上”藏起来（D121 的静默缺失）。
/// `locked_ref_written + locked_ref_missing == locked` 恒成立；
/// backfilled 是已锁定条目的补写，单列、不进锁定计数。
struct ExecuteSummary {
    locked: usize,
    locked_ref_written: usize,
    locked_ref_missing: usize,
    locked_ref_missing_ids: Vec<String>,
    skipped: usize,
    refused: usize,
    backfilled: usize,
    failed_check: usize,
}

fn summarize(results: &[ItemResult]) -> ExecuteSummary {
    let locked = results.iter().filter(|r| r.outcome == "locked").count();
    let locked_ref_written = results
        .iter()
        .filter(|r| r.outcome == "locked" && r.ref_written)
        .count();
    let locked_ref_missing_ids: Vec<String> = results
        .iter()
        .filter(|r| r.outcome == "locked" && !r.ref_written)
        .map(|r| r.id.clone())
        .collect();
    ExecuteSummary {
        locked,
        locked_ref_written,
        locked_ref_missing: locked_ref_missing_ids.len(),
        locked_ref_missing_ids,
        skipped: results.iter().filter(|r| r.outcome == "skipped").count(),
        refused: results.iter().filter(|r| r.outcome == "refused").count(),
        backfilled: results.iter().filter(|r| r.outcome == "backfilled").count(),
        failed_check: results.iter().filter(|r| r.failed_check).count(),
    }
}

fn print_results(results: &[ItemResult], json_out: bool) {
    let s = summarize(results);
    if json_out {
        println!(
            "{}",
            json!({
                "status": "ok",
                "results": results.iter().map(|r| {
                    let mut o = json!({
                        "id": r.id,
                        "kind": r.kind,
                        "result": r.outcome,
                        "reason": r.reason,
                    });
                    if r.outcome == "locked" || r.outcome == "backfilled" {
                        o["ref_written"] = json!(r.ref_written);
                    }
                    o
                }).collect::<Vec<_>>(),
                "locked": s.locked,
                "locked_ref_written": s.locked_ref_written,
                "locked_ref_missing": s.locked_ref_missing,
                "locked_ref_missing_ids": s.locked_ref_missing_ids,
                "skipped": s.skipped,
                "refused": s.refused,
                "backfilled": s.backfilled,
                "failed_check": s.failed_check,
            })
        );
    } else {
        for r in results {
            println!("{} {}：{}", r.id, r.outcome, r.reason);
        }
        println!(
            "锁定 {} 条（引用已写入 {} 条，引用未写入 {} 条），跳过 {} 条，拒绝 {} 条",
            s.locked, s.locked_ref_written, s.locked_ref_missing, s.skipped, s.refused
        );
        if s.locked_ref_missing > 0 {
            println!(
                "引用未写入 {} 条：{}",
                s.locked_ref_missing,
                s.locked_ref_missing_ids.join("、")
            );
        }
        if s.backfilled > 0 {
            println!("补写引用 {} 条", s.backfilled);
        }
        if s.failed_check > 0 {
            println!("失败检查 {} 条（已进待决队列，不阻塞）", s.failed_check);
        }
    }
}

fn print_empty_note(json_out: bool, note: &str) {
    if json_out {
        println!("{}", json!({ "status": "ok", "results": [], "note": note }));
    } else {
        println!("{note}");
    }
}

/// 读锁文件（渲染复用同一份解析——锁文件格式只有一个主人，原则⑤；
/// 缺文件时为空表，调用方按无锁处理）。
pub(crate) fn read_generate_lock(dir: &Path) -> Result<GenerateLockFile, String> {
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
    let p = match load_for_execute(&src) {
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
    // D103：image 检查用的入库字段向量（vectors.bin；模型/维度不符或损坏
    // 按无向量处理——检查降级警告，不因此拒绝锁定）。
    let vec_store = match vectors::read_store(dir) {
        Ok(s) if s.model == emb::EMB_MODEL_ID && s.dim == emb::EMB_DIM => s,
        Ok(s) if s.model.is_empty() && s.entries.is_empty() => s,
        _ => VectorStore::default(),
    };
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
        // D103：只有走到 image 检查的条目才 embed spec（一次批量调用）；
        // 其余条目不花这次调用。
        let kind = get_str(entry, "kind").unwrap_or("");
        let status = get_str(entry, "status").unwrap_or("");
        let locked = get_str(entry, "lock_ref").is_some_and(|s| !s.is_empty());
        let spec_vecs = if kind == "image" && status == "library_hit" && !locked {
            match entry.get(yaml_key("spec")).and_then(|v| v.as_mapping()) {
                Some(spec) => {
                    let fields = spec_fields_of(spec);
                    embed_spec_fields(spec, &fields)
                }
                None => [None, None, None],
            }
        } else {
            [None, None, None]
        };
        let d = decide(
            entry,
            &placeholders,
            &p,
            &lib_version,
            &vec_store,
            &spec_vecs,
        );
        decisions.push((i, d));
    }

    // 第二遍：按决策写盘（只在值真的变了时才改，幂等：二次执行不写任何东西）。
    // D88：content.yaml 按需读一次；多条锁定共用同一份演进中的文本，只在真写了
    // 引用时才写盘。
    let mut content_text = fs::read_to_string(dir.join("content.yaml")).ok();
    let mut content_changed = false;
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
                let slot = record.slot.clone();
                let failed_check = record.check.verdict == "failed_check";
                let warn_note = if failed_check {
                    format!("（失败检查：{}）", record.check.note)
                } else if record.check.verdict == "warn" {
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
                // D88/D95：锁定成功后把 `{gen:}` 引用写进 content.yaml 对应槽位
                // （image 与 video 同款；引用写失败不影响锁本身，reason 写明）。
                // D127：引用写没写进去要记下来，汇总按它拆分锁定计数。
                let mut ref_written = false;
                let ref_note = match &content_text {
                    None => "（content.yaml 读不到，引用未写入）".to_string(),
                    Some(text) => {
                        let beats = section_beats_of_slot(&p, &slot);
                        match write_gen_ref(text, &kind, &slot, &entry_id, &beats) {
                            Ok((new_text, replaced)) => {
                                // 旧 shot/image/cue 记进条目 `replaced`（地址 → 旧 id）。
                                if !replaced.is_empty() {
                                    let mut rep = YamlMapping::new();
                                    for (addr, old) in &replaced {
                                        rep.insert(yaml_key(addr), YamlValue::String(old.clone()));
                                    }
                                    let entry = root
                                        .get_mut("generators")
                                        .and_then(|v| v.as_sequence_mut())
                                        .and_then(|s| s.get_mut(i))
                                        .and_then(|v| v.as_mapping_mut())
                                        .expect("已校验过条目是映射");
                                    entry.insert(yaml_key("replaced"), YamlValue::Mapping(rep));
                                    gens_changed = true;
                                }
                                content_text = Some(new_text);
                                content_changed = true;
                                ref_written = true;
                                format!("，引用已写入 {slot}")
                            }
                            Err(e) => format!("（引用未写入：{e}）"),
                        }
                    }
                };
                results.push(ItemResult {
                    id: entry_id,
                    kind,
                    outcome: "locked",
                    reason: format!("已锁定 {candidate}{ref_note}{warn_note}"),
                    failed_check,
                    ref_written,
                });
            }
            Decision::Skipped { reason } => {
                // D104：已锁定条目再次 execute 时，若 content.yaml 里对应槽位
                // 缺引用（被手删），补写引用；引用已在则仍跳过幂等；引用指另
                // 一条目时跳过不覆盖（原则⑤：槽位只有一个主人，覆盖会毁另一条
                // 锁）；冻结段跳过（D88 同款）；content.yaml 读不到时跳过并报清。
                // 判定口径：以条目 lock_ref（非空）+ 锁记录仍在为准，不靠 reason 文本。
                let entry_map = root
                    .get("generators")
                    .and_then(|v| v.as_sequence())
                    .and_then(|s| s.get(i))
                    .and_then(|v| v.as_mapping());
                let entry_slot = entry_map
                    .and_then(|m| get_str(m, "slot"))
                    .unwrap_or("")
                    .to_string();
                let entry_locked = entry_map
                    .and_then(|m| get_str(m, "lock_ref"))
                    .is_some_and(|s| !s.is_empty());
                if entry_locked && lock.entries.contains_key(&entry_id) {
                    let frozen = (kind == "image" || kind == "video")
                        && section_of_slot(&p, &entry_slot)
                            .is_some_and(|sid| p.frozen.contains_key(&sid));
                    if frozen {
                        results.push(ItemResult {
                            id: entry_id,
                            kind,
                            outcome: "skipped",
                            failed_check: false,
                            ref_written: false,
                            reason: "已锁定：段落已冻结，引用不补写".to_string(),
                        });
                    } else {
                        match &content_text {
                            None => results.push(ItemResult {
                                id: entry_id,
                                kind,
                                outcome: "skipped",
                                failed_check: false,
                                ref_written: false,
                                reason: "已锁定：content.yaml 读不到，引用不补写".to_string(),
                            }),
                            Some(text) => {
                                let beats = section_beats_of_slot(&p, &entry_slot);
                                match read_slot_ref(text, &kind, &entry_slot, &beats) {
                                    Ok(None) => match write_gen_ref(
                                        text,
                                        &kind,
                                        &entry_slot,
                                        &entry_id,
                                        &beats,
                                    ) {
                                        Ok((new_text, replaced)) => {
                                            if !replaced.is_empty() {
                                                // 旧值记进条目 `replaced`（D88 同款；
                                                // 已有 replaced 时合并，不丢旧记录）。
                                                let entry = root
                                                    .get_mut("generators")
                                                    .and_then(|v| v.as_sequence_mut())
                                                    .and_then(|s| s.get_mut(i))
                                                    .and_then(|v| v.as_mapping_mut())
                                                    .expect("已校验过条目是映射");
                                                let mut rep = entry
                                                    .get(yaml_key("replaced"))
                                                    .and_then(|v| v.as_mapping())
                                                    .cloned()
                                                    .unwrap_or_default();
                                                for (addr, old) in &replaced {
                                                    rep.insert(
                                                        yaml_key(addr),
                                                        YamlValue::String(old.clone()),
                                                    );
                                                }
                                                entry.insert(
                                                    yaml_key("replaced"),
                                                    YamlValue::Mapping(rep),
                                                );
                                                gens_changed = true;
                                            }
                                            content_text = Some(new_text);
                                            content_changed = true;
                                            results.push(ItemResult {
                                                id: entry_id,
                                                kind,
                                                outcome: "backfilled",
                                                failed_check: false,
                                                ref_written: true,
                                                reason: format!(
                                                    "已锁定：引用已补写进 {entry_slot}"
                                                ),
                                            });
                                        }
                                        Err(e) => results.push(ItemResult {
                                            id: entry_id,
                                            kind,
                                            outcome: "skipped",
                                            failed_check: false,
                                            ref_written: false,
                                            reason: format!("已锁定：引用补写失败：{e}"),
                                        }),
                                    },
                                    Ok(Some(other)) if other == entry_id => {
                                        results.push(ItemResult {
                                            id: entry_id,
                                            kind,
                                            outcome: "skipped",
                                            failed_check: false,
                                            ref_written: false,
                                            reason: "已锁定，引用已在".to_string(),
                                        });
                                    }
                                    Ok(Some(other)) => results.push(ItemResult {
                                        id: entry_id,
                                        kind,
                                        outcome: "skipped",
                                        failed_check: false,
                                        ref_written: false,
                                        reason: format!("已锁定：引用已指向 {other}，不覆盖"),
                                    }),
                                    Err(e) => results.push(ItemResult {
                                        id: entry_id,
                                        kind,
                                        outcome: "skipped",
                                        failed_check: false,
                                        ref_written: false,
                                        reason: format!(
                                            "已锁定：槽位引用状态读不到（{e}），不补写"
                                        ),
                                    }),
                                }
                            }
                        }
                    }
                } else if entry_locked {
                    results.push(ItemResult {
                        id: entry_id,
                        kind,
                        outcome: "skipped",
                        failed_check: false,
                        ref_written: false,
                        reason: "已锁定：锁记录不在 locks/generate.lock.json，引用不补写"
                            .to_string(),
                    });
                } else {
                    results.push(ItemResult {
                        id: entry_id,
                        kind,
                        outcome: "skipped",
                        failed_check: false,
                        ref_written: false,
                        reason,
                    });
                }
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
                    failed_check: false,
                    ref_written: false,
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
    if content_changed {
        if let Some(text) = &content_text {
            if let Err(e) = write_edited(dir, "content.yaml", text) {
                eprintln!("写 content.yaml 失败：{e}");
                return ExitCode::from(EXIT_INTERNAL);
            }
        }
    }
    print_results(&results, json_out);
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_splits_locked_by_ref_written() {
        // D127：汇总按“引用是否写进 content.yaml”拆分锁定计数——
        // 锁了但引用未写入的条目单列 id，不藏进“锁定 N 条”里；
        // locked_ref_written + locked_ref_missing == locked 恒成立。
        let results = vec![
            ItemResult {
                id: "gen:vid.S2.2".to_string(),
                kind: "video".to_string(),
                outcome: "locked",
                reason: "已锁定 shot:D.1，引用已写入 S2.b2.visual[0]".to_string(),
                failed_check: false,
                ref_written: true,
            },
            ItemResult {
                id: "gen:mus.S2".to_string(),
                kind: "music".to_string(),
                outcome: "locked",
                reason: "已锁定 M1（引用未写入：段落 S2 里没有 music 槽位，引用无处写）"
                    .to_string(),
                failed_check: false,
                ref_written: false,
            },
            ItemResult {
                id: "gen:img.S2.1".to_string(),
                kind: "image".to_string(),
                outcome: "skipped",
                reason: "已锁定，引用已在".to_string(),
                failed_check: false,
                ref_written: false,
            },
        ];
        let s = summarize(&results);
        assert_eq!(s.locked, 2);
        assert_eq!(s.locked_ref_written, 1);
        assert_eq!(s.locked_ref_missing, 1);
        assert_eq!(s.locked_ref_missing_ids, vec!["gen:mus.S2".to_string()]);
        assert_eq!(s.skipped, 1);
        assert_eq!(s.refused, 0);
        assert_eq!(s.backfilled, 0);
        // backfilled 不进锁定计数（它是已锁定条目的补写，单列）。
        let mut with_backfill = results;
        with_backfill.push(ItemResult {
            id: "gen:img.S2.1".to_string(),
            kind: "image".to_string(),
            outcome: "backfilled",
            reason: "已锁定：引用已补写进 S2.b1.visual[1]".to_string(),
            failed_check: false,
            ref_written: true,
        });
        let s = summarize(&with_backfill);
        assert_eq!(s.locked, 2, "backfilled 不算新锁定");
        assert_eq!(s.backfilled, 1);
        assert_eq!(s.locked_ref_written, 1, "backfilled 不进已写入计数");
    }

    #[test]
    fn image_failed_check_needs_score_below_floor_and_a_comparable_field() {
        // D112：总分 <200 且有字段分 → 失败；零字段总分 0 是“无证据”不算失败；
        // 总分 ≥200 不算失败（哪怕低于 650 阈值、只记 warn）。
        assert!(image_failed_check(199, [Some(199), None, None]));
        assert!(image_failed_check(0, [Some(0), None, None]));
        assert!(!image_failed_check(0, [None, None, None]));
        assert!(!image_failed_check(200, [Some(200), None, None]));
        assert!(!image_failed_check(333, [Some(333), Some(400), None]));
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
    fn image_rigid_slot_is_refused_at_decide() {
        // U24，D95：image + rigid 槽位在锁定决策时拒绝（锁定的最后一道门；
        // load 也会拒绝 rigid 图片，这里是 decide 层的独立守卫）。
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../golden/fixtures/min_explainer");
        let src = core_store::SourceSet::read_dir(&dir).unwrap();
        let mut p = core_store::load(&src).unwrap();
        // 内存里把 S2.b1.visual[1] 改成 rigid 图片（load 本身不允许这么写，
        // 所以直接改内存里的 Project，不走 load）。
        let bid = core_model::BeatId::parse("S2.b1").unwrap();
        let vis = &mut p.beats.get_mut(&bid).unwrap().visual[1];
        vis.shot = None;
        vis.image = Some(core_model::ImageId::parse("img:factory").unwrap());
        vis.fit = core_model::Fit::Rigid;
        let mut entry = YamlMapping::new();
        for (k, v) in [
            ("id", "gen:img.S2.1"),
            ("kind", "image"),
            ("status", "library_hit"),
            ("candidate", "img:factory"),
            ("fingerprint", "lib-image:0000000000000000"),
            ("package", "lib-image"),
            ("slot", "S2.b1.visual[1]"),
        ] {
            entry.insert(yaml_key(k), YamlValue::String(v.to_string()));
        }
        entry.insert(yaml_key("pick"), YamlValue::Number(1.into()));
        let d = decide(
            &entry,
            &[],
            &p,
            "test",
            &VectorStore::default(),
            &[None, None, None],
        );
        match d {
            Decision::Refused {
                placeholder_reason, ..
            } => assert!(
                placeholder_reason.contains("fit: rigid 不适用"),
                "{placeholder_reason}"
            ),
            other => panic!("rigid 图片槽位应拒绝锁定，得到了 {other:?}"),
        }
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
            src_hash: None,
            src_in: None,
            src_out: None,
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

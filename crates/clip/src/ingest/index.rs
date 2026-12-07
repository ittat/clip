//! `media/index.yaml` 的写盘与重跑合并（阶段 6 C-M1，设计 §4）。
//!
//! 手写 YAML 发射器（不用 serde_yaml_ng 序列化），输出样式与
//! `golden/fixtures/min_explainer/media/index.yaml` 一致：shots/events/music/marks
//! 四表，键按 BTreeMap 排序，shot 行用 flow map，空表写 `{}`，末尾换行。
//! 确定性（原则 ⑦）：同一输入 → 逐字节相同输出。
//!
//! 合并（原则 ③ 看是一次性成本 + ⑨ 记忆存在工程里）：重跑同一份素材时，
//! `sources[src]` 的哈希一致且该 src 真有产出条目（镜头/音乐）才复用旧
//! 条目（D118：分析失败无产出不算看过），不一致才替换该 src 的旧条目，
//! 其他 src 的条目一律不动。读现有文件用 serde_yaml_ng::Value 直接解析
//! （load.rs 的 `raw::Media` 是私有的，这里不碰它）。

use std::collections::BTreeMap;
use std::path::Path;

use super::{fmt_dur, Quality};

/// 写盘用的一个镜头（含它名下的事件锚点）。
#[derive(Clone, Debug, Default)]
pub struct IndexShot {
    pub id: String,
    pub src: String,
    pub start_s: f64,
    pub end_s: f64,
    pub desc: BTreeMap<String, String>,
    pub cut_points_s: Vec<f64>,
    pub focus: Option<f32>,
    pub authorized: Option<bool>,
    /// 画质原始指标（不聚合，阈值未决——见 `Quality` 注释）；`None` = 未测。
    pub quality: Option<Quality>,
    pub words: Vec<IndexWord>,
    pub events: Vec<IndexEvent>,
}

/// 写盘用的镜头内的一个词（at 是素材坐标秒）。
#[derive(Clone, Debug)]
pub struct IndexWord {
    pub at_s: f64,
    pub text: String,
}

/// 写盘用的一个事件锚点（at 是素材坐标秒）。
#[derive(Clone, Debug)]
pub struct IndexEvent {
    pub id: String,
    pub shot: String,
    pub at_s: f64,
    pub kind: String,
}

/// 写盘用的一段音乐。
#[derive(Clone, Debug)]
pub struct IndexMusic {
    pub id: String,
    pub src: String,
    pub bpm: u32,
    pub meter: u32,
    pub first_bar_s: f64,
    pub bars: u32,
    /// U13：入库时实测的综合响度（LUFS），与 `bpm` 同口径存字段；旧库无此字段记 None。
    pub loudness_lufs: Option<f64>,
    /// U13：入库时实测的真峰（dBTP）；旧库无此字段记 None。
    pub true_peak_db: Option<f64>,
}

/// 写盘用的一个人工标记（at 是素材坐标秒）。
#[derive(Clone, Debug)]
pub struct IndexMark {
    pub id: String,
    pub shot: String,
    pub at_s: f64,
    pub by: String,
}

/// 来源元数据（C-M3 §7.2，D38–D45）：文件级事实，键是 `src`（与 `sources` 同键）。
/// 8 个必填字段 + 2 个可选字段（`content_id` D56、`tags` U12 定夺：配乐风格/
/// 情绪 tags 的落点是 `provenance.tags`；配乐检索的唯一实现在 core-collab 的
/// `lookup_music`（设计 D55），本 crate 不再另存一份筛选实现）。
/// `risk` 由收集器按 D31 映射表推导写入，禁止手写（D41）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Provenance {
    /// 原始页面 / 帖子链接；不存下载直链（D42）；用户上传为空串。
    pub source_url: String,
    /// 枚举（D40）：user_upload/x/youtube/pixabay/pexels/openverse/archive/
    /// wikimedia/nasa/incompetech/fma。
    pub source_platform: String,
    /// 作者 / 频道名原文；未知为空串，不编造。
    pub author: String,
    /// 枚举（D40）：cc0/pd/cc-by/cc-by-sa/pixabay/pexels/nasa/own/unknown。
    pub license: String,
    /// 许可原文链接；未知为空串。
    pub license_url: String,
    /// 署名串原文；CC BY 类必填（D37）。
    pub attribution: String,
    /// clean/attribution/unknown，按 D31 映射推导。
    pub risk: String,
    /// 抓取时间（ISO 8601）；首次抓取时间，哈希复用时保留不动（D44）。
    pub fetched_at: String,
    /// Content ID 注册标记（D56）：Some(true/false) = 已核查，None = 未核查。
    pub content_id: Option<bool>,
    /// 风格 / 情绪 tags（U12 定夺：`IndexMusic` 不加字段，tags 只进 provenance）。
    /// 配乐筛选（D55）读它；视频/图片收集时一般为空。
    pub tags: Vec<String>,
}

/// `license` 枚举值（D40 写死；D106 加 `own`：自有素材）。
pub const LICENSES: &[&str] = &[
    "cc0", "pd", "cc-by", "cc-by-sa", "pixabay", "pexels", "nasa", "own", "unknown",
];

/// `source_platform` 枚举值（D40 写死）。
pub const SOURCE_PLATFORMS: &[&str] = &[
    "user_upload",
    "x",
    "youtube",
    "pixabay",
    "pexels",
    "openverse",
    "archive",
    "wikimedia",
    "nasa",
    "incompetech",
    "fma",
];

/// `risk` 三档（D31/D40 的取值范围；`Risk` 枚举见 `crate::recall`）。
pub const RISKS: &[&str] = &["clean", "attribution", "unknown"];

/// 校验 `license` 枚举值；非法时报 Err（D45：非法枚举值读盘报 Err）。
pub fn check_license(v: &str) -> Result<(), String> {
    if LICENSES.contains(&v) {
        Ok(())
    } else {
        Err(format!(
            "license `{v}` 不合法，应为 {}",
            LICENSES.join(" / ")
        ))
    }
}

/// 校验 `source_platform` 枚举值；非法时报 Err（D45）。
pub fn check_source_platform(v: &str) -> Result<(), String> {
    if SOURCE_PLATFORMS.contains(&v) {
        Ok(())
    } else {
        Err(format!(
            "source_platform `{v}` 不合法，应为 {}",
            SOURCE_PLATFORMS.join(" / ")
        ))
    }
}

/// 校验 `risk` 枚举值；非法时报 Err（D45）。
pub fn check_risk(v: &str) -> Result<(), String> {
    if RISKS.contains(&v) {
        Ok(())
    } else {
        Err(format!(
            "risk `{v}` 不合法，应为 clean / attribution / unknown"
        ))
    }
}

/// D31 映射表（原则④：映射是确定函数，不是每次现判）+ D37：
/// `license` → `risk`，CC BY 类缺 `attribution` 时记 `unknown` 并返回 warning。
/// D106：`own` → `clean`（自有素材）；`user_upload` 例外已删——权利归属由 `license`
/// 一条线定，平台字段不再旁路映射表。返回 `(risk, Option<warning>)`。
pub fn derive_risk(
    license: &str,
    _source_platform: &str,
    attribution: &str,
) -> (String, Option<String>) {
    let base = match license {
        "cc0" | "pd" => "clean",
        "pixabay" | "pexels" => "clean",
        "own" => "clean",
        "cc-by" | "cc-by-sa" => "attribution",
        "nasa" => "attribution",
        _ => "unknown",
    };
    if base == "attribution" && attribution.trim().is_empty() {
        return (
            "unknown".to_string(),
            Some(format!(
                "license 为 {license} 但缺 attribution（署名串），risk 记 unknown：请补署名串再入库"
            )),
        );
    }
    (base.to_string(), None)
}

/// D109 读盘 risk 重算校验（纯函数）：对 `provenance` 表全量跑一遍 D31 映射，
/// 存盘 `risk` 与推导值不一致的行各记一条 warning（运行时用存盘值，不悄悄改写）。
/// 行按 `src` 排序（BTreeMap 顺序），输出顺序确定。CC BY 缺 attribution 时推导
/// 值为 `unknown`（D37），与之不符同样报。
pub fn provenance_risk_warnings(provenance: &BTreeMap<String, Provenance>) -> Vec<String> {
    let mut out = Vec::new();
    for (src, row) in provenance {
        let (derived, _) = derive_risk(&row.license, &row.source_platform, &row.attribution);
        if derived != row.risk {
            out.push(format!(
                "provenance {src}：存盘 risk `{}` 与 D31 映射推导的 `{derived}` 不符（license={}，source_platform={}），按存盘值使用；用 `clip provenance set {src}` 修复",
                row.risk, row.license, row.source_platform
            ));
        }
    }
    out
}

/// 现有 `media/index.yaml` 解析后的内容（合并用）。
#[derive(Clone, Debug, Default)]
pub struct ExistingIndex {
    pub shots: BTreeMap<String, IndexShot>,
    pub music: BTreeMap<String, IndexMusic>,
    pub marks: BTreeMap<String, IndexMark>,
    pub analysis: BTreeMap<String, String>,
    pub sources: BTreeMap<String, String>,
    pub provenance: BTreeMap<String, Provenance>,
}

/// 读现有 `media/index.yaml`（不存在 = 空索引，刚初始化的工程）。
/// 解析失败（文件损坏）时返回 Err，不静默丢数据（原则 ⑦：可预测比最优重要）。
pub fn read_existing(dir: &Path) -> Result<ExistingIndex, String> {
    let path = dir.join("media/index.yaml");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ExistingIndex::default()),
        Err(e) => return Err(format!("读 {} 失败：{e}", path.display())),
    };
    let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text)
        .map_err(|e| format!("解析 {} 失败：{e}，先修好它再入库", path.display()))?;
    let mut out = ExistingIndex {
        analysis: string_map(&v, "analysis"),
        sources: string_map(&v, "sources"),
        ..Default::default()
    };
    if let Some(shots) = v.get("shots").and_then(|x| x.as_mapping()) {
        for (k, s) in shots {
            let id = k
                .as_str()
                .ok_or_else(|| format!("media/index.yaml：镜头 ID 不是字符串：{k:?}"))?
                .to_string();
            let shot = parse_shot(&id, s).map_err(|e| format!("media/index.yaml {id}：{e}"))?;
            out.shots.insert(id, shot);
        }
    }
    if let Some(events) = v.get("events").and_then(|x| x.as_mapping()) {
        for (k, e) in events {
            let id = k
                .as_str()
                .ok_or_else(|| format!("media/index.yaml：事件 ID 不是字符串：{k:?}"))?
                .to_string();
            let ev = parse_event(&id, e).map_err(|e| format!("media/index.yaml {id}：{e}"))?;
            match out.shots.get_mut(&ev.shot) {
                Some(shot) => shot.events.push(ev),
                None => {
                    return Err(format!(
                        "media/index.yaml：事件 {id} 属于不存在的镜头 {}",
                        ev.shot
                    ));
                }
            }
        }
    }
    // 事件在镜头内按 ID 排（写盘时 events 表按 BTreeMap 键排序，与之一致）。
    for shot in out.shots.values_mut() {
        shot.events.sort_by(|a, b| a.id.cmp(&b.id));
    }
    if let Some(music) = v.get("music").and_then(|x| x.as_mapping()) {
        for (k, m) in music {
            let id = k
                .as_str()
                .ok_or_else(|| format!("media/index.yaml：音乐 ID 不是字符串：{k:?}"))?
                .to_string();
            let mu = parse_music(&id, m).map_err(|e| format!("media/index.yaml {id}：{e}"))?;
            out.music.insert(id, mu);
        }
    }
    if let Some(marks) = v.get("marks").and_then(|x| x.as_mapping()) {
        for (k, m) in marks {
            let id = k
                .as_str()
                .ok_or_else(|| format!("media/index.yaml：标记 ID 不是字符串：{k:?}"))?
                .to_string();
            let mk = parse_mark(&id, m).map_err(|e| format!("media/index.yaml {id}：{e}"))?;
            out.marks.insert(id, mk);
        }
    }
    // provenance 表（D43/D45）：缺表 = 空表，不报错；单行缺字段按缺省补
    //（license/risk 缺省 unknown，其余空串）；非法枚举值报 Err。
    if let Some(prov) = v.get("provenance").and_then(|x| x.as_mapping()) {
        for (k, p) in prov {
            let src = k
                .as_str()
                .ok_or_else(|| format!("media/index.yaml：来源 src 不是字符串：{k:?}"))?
                .to_string();
            let row = parse_provenance(&src, p)
                .map_err(|e| format!("media/index.yaml provenance {src}：{e}"))?;
            out.provenance.insert(src, row);
        }
    }
    Ok(out)
}

/// 从现有索引里删掉属于 `src` 的全部条目（镜头及名下事件、标记、音乐），
/// 供重跑替换用；其他 src 的条目一律不动（原则 ③：只重算变了的那份素材）。
pub fn drop_src(idx: &mut ExistingIndex, src: &str) {
    let dead_shots: Vec<String> = idx
        .shots
        .iter()
        .filter(|(_, s)| s.src == src)
        .map(|(id, _)| id.clone())
        .collect();
    for id in &dead_shots {
        idx.shots.remove(id);
    }
    idx.marks
        .retain(|_, m| !dead_shots.iter().any(|s| &m.shot == s));
    idx.music.retain(|_, m| m.src != src);
    idx.sources.remove(src);
    idx.provenance.remove(src);
}

/// 解析一行 provenance（D45）：缺字段按缺省补（license/risk 缺省 unknown，
/// 其余空串，content_id/tags 缺省为空）；非法枚举值报 Err。
fn parse_provenance(_src: &str, v: &serde_yaml_ng::Value) -> Result<Provenance, String> {
    let m = v.as_mapping().ok_or_else(|| "来源行应为映射".to_string())?;
    let get = |key: &str| {
        m.get(serde_yaml_ng::Value::String(key.to_string()))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let license = {
        let s = get("license");
        if s.is_empty() {
            "unknown".to_string()
        } else {
            check_license(&s)?;
            s
        }
    };
    let risk = {
        let s = get("risk");
        if s.is_empty() {
            "unknown".to_string()
        } else {
            check_risk(&s)?;
            s
        }
    };
    let source_platform = {
        let s = get("source_platform");
        if !s.is_empty() {
            check_source_platform(&s)?;
        }
        s
    };
    let content_id = m
        .get(serde_yaml_ng::Value::String("content_id".to_string()))
        .and_then(|v| v.as_bool());
    let mut tags = Vec::new();
    if let Some(seq) = m
        .get(serde_yaml_ng::Value::String("tags".to_string()))
        .and_then(|x| x.as_sequence())
    {
        for t in seq {
            let s = t
                .as_str()
                .ok_or_else(|| "tags 每项应为字符串".to_string())?;
            tags.push(s.to_string());
        }
    }
    Ok(Provenance {
        source_url: get("source_url"),
        source_platform,
        author: get("author"),
        license,
        license_url: get("license_url"),
        attribution: get("attribution"),
        risk,
        fetched_at: get("fetched_at"),
        content_id,
        tags,
    })
}

/// 只改 `media/index.yaml` 的 provenance 表：读现有索引，插入/覆盖一行后
/// 原样写回（其余表不动）。供图片入库等不走 `run_ingest` 全流程的落盘用
///（U3 过渡口径：图片的 provenance 行经此进入索引，shots 表不动）。
/// `fetched_at` 为空时不补——调用方负责填首次抓取时间。
pub fn merge_provenance(dir: &Path, src: &str, row: Provenance) -> Result<(), String> {
    let mut idx = read_existing(dir)?;
    idx.provenance.insert(src.to_string(), row);
    write_index(
        dir,
        &idx.shots,
        &idx.music,
        &idx.marks,
        &idx.analysis,
        &idx.sources,
        &idx.provenance,
    )
}

/// 静帧图片库的一行（D98：`media/images.yaml` 的写盘形状，与 load.rs 的
/// `raw::Image` 同款：src 必填；desc 四字段（缺描述不进候选，D71 同款）；
/// w/h 可选；authorized 缺省 None——未标注视为已授权（C-M2 D1 同款）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IndexImage {
    pub src: String,
    pub desc: BTreeMap<String, String>,
    pub w: Option<u32>,
    pub h: Option<u32>,
    pub authorized: Option<bool>,
}

/// 读现有 `media/images.yaml`（不存在 = 空表；解析失败报 Err，不静默丢数据，
/// 原则⑦）。行不是映射、缺 src 时报清（不跳过损坏行）。
pub fn read_images(dir: &Path) -> Result<BTreeMap<String, IndexImage>, String> {
    let path = dir.join("media/images.yaml");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(BTreeMap::new());
        }
        Err(e) => return Err(format!("读 {} 失败：{e}", path.display())),
    };
    let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text)
        .map_err(|e| format!("解析 {} 失败：{e}，先修好它再入库", path.display()))?;
    let mut out = BTreeMap::new();
    if let Some(images) = v.get("images").and_then(|x| x.as_mapping()) {
        for (k, img) in images {
            let id = k
                .as_str()
                .ok_or_else(|| "media/images.yaml：图片 ID 不是字符串".to_string())?;
            let m = img
                .as_mapping()
                .ok_or_else(|| format!("media/images.yaml {id}：图片行应为映射"))?;
            let get_s = |key: &str| {
                m.get(serde_yaml_ng::Value::String(key.to_string()))
                    .and_then(|x| x.as_str())
                    .map(str::to_string)
            };
            let src = get_s("src").ok_or_else(|| format!("media/images.yaml {id}：缺 src"))?;
            let mut desc = BTreeMap::new();
            if let Some(d) = m
                .get(serde_yaml_ng::Value::String("desc".to_string()))
                .and_then(|x| x.as_mapping())
            {
                for (dk, dv) in d {
                    if let (Some(dk), Some(dv)) = (dk.as_str(), dv.as_str()) {
                        desc.insert(dk.to_string(), dv.to_string());
                    }
                }
            }
            let get_u32 = |key: &str| {
                m.get(serde_yaml_ng::Value::String(key.to_string()))
                    .and_then(|x| x.as_u64())
                    .and_then(|n| u32::try_from(n).ok())
            };
            let authorized = m
                .get(serde_yaml_ng::Value::String("authorized".to_string()))
                .and_then(|x| x.as_bool());
            out.insert(
                id.to_string(),
                IndexImage {
                    src,
                    desc,
                    w: get_u32("w"),
                    h: get_u32("h"),
                    authorized,
                },
            );
        }
    }
    Ok(out)
}

/// 写 `media/images.yaml`：手写发射器，样式与既有夹具一致——顶层 `images:`，
/// 行按 BTreeMap 排序；desc 用 `flow_desc`（四字段固定顺序）；w/h/authorized
/// 只在 Some 时写；空表写 `images: {}`。同一输入逐字节相同（原则⑦）。
pub fn write_images(dir: &Path, images: &BTreeMap<String, IndexImage>) -> Result<(), String> {
    let mut out = String::new();
    if images.is_empty() {
        out.push_str("images: {}\n");
    } else {
        out.push_str("images:\n");
        for (id, img) in images {
            out.push_str(&format!("  {}:\n", yaml_str(id)));
            out.push_str(&format!("    src: {}\n", yaml_str(&img.src)));
            out.push_str(&format!("    desc: {}\n", flow_desc(&img.desc)));
            if let Some(w) = img.w {
                out.push_str(&format!("    w: {w}\n"));
            }
            if let Some(h) = img.h {
                out.push_str(&format!("    h: {h}\n"));
            }
            if let Some(a) = img.authorized {
                out.push_str(&format!("    authorized: {a}\n"));
            }
        }
    }
    // D119：与 write_index 同款——media/ 不存在时先建目录再写文件，
    // 不让调用方猜目录在不在（ingest-image 主流程会先建 media/<子目录>，
    // 但直接调本函数时不应因此失败）。
    let media = dir.join("media");
    std::fs::create_dir_all(&media).map_err(|e| format!("创建 {} 失败：{e}", media.display()))?;
    std::fs::write(dir.join("media/images.yaml"), out)
        .map_err(|e| format!("写 {} 失败：{e}", dir.join("media/images.yaml").display()))
}

fn string_map(v: &serde_yaml_ng::Value, key: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(m) = v.get(key).and_then(|x| x.as_mapping()) {
        for (k, val) in m {
            if let (Some(k), Some(val)) = (k.as_str(), val.as_str()) {
                out.insert(k.to_string(), val.to_string());
            }
        }
    }
    out
}

/// 时长值：`"20s"` 字符串或裸数字（都按秒算）。
fn parse_dur(v: &serde_yaml_ng::Value) -> Option<f64> {
    match v {
        serde_yaml_ng::Value::Number(n) => n.as_f64(),
        serde_yaml_ng::Value::String(s) => s
            .strip_suffix('s')
            .and_then(|n| n.parse::<f64>().ok())
            .or_else(|| s.parse::<f64>().ok()),
        _ => None,
    }
}

fn req_str<'a>(m: &'a serde_yaml_ng::Mapping, key: &str) -> Result<&'a str, String> {
    m.get(serde_yaml_ng::Value::String(key.to_string()))
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("缺字段 {key}（应为字符串）"))
}

fn req_dur(m: &serde_yaml_ng::Mapping, key: &str) -> Result<f64, String> {
    m.get(serde_yaml_ng::Value::String(key.to_string()))
        .and_then(parse_dur)
        .ok_or_else(|| format!("缺字段 {key}（应为时长，如 20s）"))
}

fn req_u32(m: &serde_yaml_ng::Mapping, key: &str) -> Result<u32, String> {
    m.get(serde_yaml_ng::Value::String(key.to_string()))
        .and_then(|v| v.as_u64())
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| format!("缺字段 {key}（应为正整数）"))
}

/// 可选浮点字段（U13 响度：旧库行无此字段时记 None，不报错）。
fn opt_f64(m: &serde_yaml_ng::Mapping, key: &str) -> Option<f64> {
    m.get(serde_yaml_ng::Value::String(key.to_string()))
        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
}

fn parse_shot(id: &str, v: &serde_yaml_ng::Value) -> Result<IndexShot, String> {
    let m = v.as_mapping().ok_or_else(|| "镜头应为映射".to_string())?;
    let mut desc = BTreeMap::new();
    if let Some(d) = m
        .get(serde_yaml_ng::Value::String("desc".to_string()))
        .and_then(|x| x.as_mapping())
    {
        for (k, val) in d {
            if let (Some(k), Some(val)) = (k.as_str(), val.as_str()) {
                desc.insert(k.to_string(), val.to_string());
            }
        }
    }
    let mut cut_points_s = Vec::new();
    if let Some(cps) = m
        .get(serde_yaml_ng::Value::String("cut_points".to_string()))
        .and_then(|x| x.as_sequence())
    {
        for c in cps {
            cut_points_s.push(parse_dur(c).ok_or_else(|| "cut_points 应为时长列表".to_string())?);
        }
    }
    let quality = m
        .get(serde_yaml_ng::Value::String("quality".to_string()))
        .and_then(|x| x.as_mapping())
        .map(|q| -> Result<Quality, String> {
            let num = |k: &str| {
                q.get(serde_yaml_ng::Value::String(k.to_string()))
                    .and_then(|v| v.as_f64())
                    .ok_or_else(|| format!("quality 缺字段 {k}（应为数字）"))
            };
            Ok(Quality {
                blur: num("blur")?,
                shake: num("shake")?,
                luma: num("luma")?,
                clipped: num("clipped")?,
            })
        })
        .transpose()?;
    let mut words = Vec::new();
    if let Some(ws) = m
        .get(serde_yaml_ng::Value::String("words".to_string()))
        .and_then(|x| x.as_sequence())
    {
        for w in ws {
            let wm = w
                .as_mapping()
                .ok_or_else(|| "words 每项应为映射".to_string())?;
            words.push(IndexWord {
                at_s: req_dur(wm, "at")?,
                text: req_str(wm, "text")?.to_string(),
            });
        }
    }
    Ok(IndexShot {
        id: id.to_string(),
        src: req_str(m, "src")?.to_string(),
        start_s: req_dur(m, "in")?,
        end_s: req_dur(m, "out")?,
        desc,
        cut_points_s,
        focus: m
            .get(serde_yaml_ng::Value::String("focus".to_string()))
            .and_then(|v| v.as_f64())
            .map(|f| f as f32),
        authorized: m
            .get(serde_yaml_ng::Value::String("authorized".to_string()))
            .and_then(|v| v.as_bool()),
        quality,
        words,
        events: Vec::new(),
    })
}

fn parse_event(id: &str, v: &serde_yaml_ng::Value) -> Result<IndexEvent, String> {
    let m = v.as_mapping().ok_or_else(|| "事件应为映射".to_string())?;
    Ok(IndexEvent {
        id: id.to_string(),
        shot: req_str(m, "shot")?.to_string(),
        at_s: req_dur(m, "at")?,
        kind: req_str(m, "kind")?.to_string(),
    })
}

fn parse_music(id: &str, v: &serde_yaml_ng::Value) -> Result<IndexMusic, String> {
    let m = v.as_mapping().ok_or_else(|| "音乐应为映射".to_string())?;
    Ok(IndexMusic {
        id: id.to_string(),
        src: req_str(m, "src")?.to_string(),
        bpm: req_u32(m, "bpm")?,
        meter: req_u32(m, "meter")?,
        first_bar_s: req_dur(m, "first_bar")?,
        bars: req_u32(m, "bars")?,
        // U13：旧库行无响度字段 → None（检查侧 NotMeasured），不报错。
        loudness_lufs: opt_f64(m, "loudness_lufs"),
        true_peak_db: opt_f64(m, "true_peak_db"),
    })
}

fn parse_mark(id: &str, v: &serde_yaml_ng::Value) -> Result<IndexMark, String> {
    let m = v.as_mapping().ok_or_else(|| "标记应为映射".to_string())?;
    Ok(IndexMark {
        id: id.to_string(),
        shot: req_str(m, "shot")?.to_string(),
        at_s: req_dur(m, "at")?,
        by: req_str(m, "by")?.to_string(),
    })
}

/// 写 `media/index.yaml`：shots/events/music/marks 四表 + analysis/sources +
/// provenance 表（D43：表顺序放在 sources 之后、文件末尾；已有四表 +
/// analysis/sources 的顺序与逐字节确定性不动）。
/// 事件从各镜头的 `events` 里汇总（按 ID 排序）；同一输入逐字节相同。
pub fn write_index(
    dir: &Path,
    shots: &BTreeMap<String, IndexShot>,
    music: &BTreeMap<String, IndexMusic>,
    marks: &BTreeMap<String, IndexMark>,
    analysis: &BTreeMap<String, String>,
    sources: &BTreeMap<String, String>,
    provenance: &BTreeMap<String, Provenance>,
) -> Result<(), String> {
    let mut out = String::new();
    // shots 表
    if shots.is_empty() {
        out.push_str("shots: {}\n");
    } else {
        out.push_str("shots:\n");
        for (id, s) in shots {
            out.push_str(&format!("  {}: {}\n", yaml_str(id), shot_row(s)));
        }
    }
    // events 表（从镜头汇总，按 ID 排序）
    let mut events: BTreeMap<String, &IndexEvent> = BTreeMap::new();
    for s in shots.values() {
        for e in &s.events {
            events.insert(e.id.clone(), e);
        }
    }
    if events.is_empty() {
        out.push_str("events: {}\n");
    } else {
        out.push_str("events:\n");
        for (id, e) in &events {
            out.push_str(&format!(
                "  {}: {{shot: {}, at: {}, kind: {}}}\n",
                yaml_str(id),
                yaml_str(&e.shot),
                fmt_dur(e.at_s),
                yaml_str(&e.kind),
            ));
        }
    }
    // music 表
    if music.is_empty() {
        out.push_str("music: {}\n");
    } else {
        out.push_str("music:\n");
        for (id, m) in music {
            // U13：有实测响度时追加两个字段（保留一位小数）；旧库行无字段时
            // 不写，保证未动条目逐字节不变。
            let loud = match (m.loudness_lufs, m.true_peak_db) {
                (Some(l), Some(t)) => format!(", loudness_lufs: {l:.1}, true_peak_db: {t:.1}"),
                (Some(l), None) => format!(", loudness_lufs: {l:.1}"),
                (None, Some(t)) => format!(", true_peak_db: {t:.1}"),
                (None, None) => String::new(),
            };
            out.push_str(&format!(
                "  {}: {{src: {}, bpm: {}, meter: {}, first_bar: {}, bars: {}{}}}\n",
                yaml_str(id),
                yaml_str(&m.src),
                m.bpm,
                m.meter,
                fmt_dur(m.first_bar_s),
                m.bars,
                loud,
            ));
        }
    }
    // marks 表
    if marks.is_empty() {
        out.push_str("marks: {}\n");
    } else {
        out.push_str("marks:\n");
        for (id, m) in marks {
            out.push_str(&format!(
                "  {}: {{shot: {}, at: {}, by: {}}}\n",
                yaml_str(id),
                yaml_str(&m.shot),
                fmt_dur(m.at_s),
                yaml_str(&m.by),
            ));
        }
    }
    // analysis / sources 表（空表也写 {}，与旧骨架 `shots: {}` 同一写法）
    out.push_str(&format!("analysis: {}\n", flow_str_map(analysis)));
    out.push_str(&format!("sources: {}\n", flow_str_map(sources)));
    // provenance 表（D43）：放在 sources 之后、文件末尾；空表写 {}。
    if provenance.is_empty() {
        out.push_str("provenance: {}\n");
    } else {
        out.push_str("provenance:\n");
        for (src, p) in provenance {
            out.push_str(&format!("  {}: {}\n", yaml_str(src), provenance_row(p)));
        }
    }
    let media = dir.join("media");
    std::fs::create_dir_all(&media).map_err(|e| format!("创建 {} 失败：{e}", media.display()))?;
    let path = media.join("index.yaml");
    std::fs::write(&path, &out).map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
    Ok(())
}

fn shot_row(s: &IndexShot) -> String {
    let mut parts: Vec<String> = vec![
        format!("src: {}", yaml_str(&s.src)),
        format!("in: {}", fmt_dur(s.start_s)),
        format!("out: {}", fmt_dur(s.end_s)),
    ];
    if !s.desc.is_empty() {
        parts.push(format!("desc: {}", flow_desc(&s.desc)));
    }
    if !s.cut_points_s.is_empty() {
        let cps: Vec<String> = s.cut_points_s.iter().map(|c| fmt_dur(*c)).collect();
        parts.push(format!("cut_points: [{}]", cps.join(", ")));
    }
    if let Some(f) = s.focus {
        parts.push(format!("focus: {f}"));
    }
    if let Some(a) = s.authorized {
        parts.push(format!("authorized: {a}"));
    }
    if let Some(q) = &s.quality {
        parts.push(format!(
            "quality: {{blur: {}, shake: {}, luma: {}, clipped: {}}}",
            fmt_num(q.blur),
            fmt_num(q.shake),
            fmt_num(q.luma),
            fmt_num(q.clipped),
        ));
    }
    if !s.words.is_empty() {
        let ws: Vec<String> = s
            .words
            .iter()
            .map(|w| format!("{{at: {}, text: {}}}", fmt_dur(w.at_s), yaml_str(&w.text)))
            .collect();
        parts.push(format!("words: [{}]", ws.join(", ")));
    }
    format!("{{{}}}", parts.join(", "))
}

/// desc 的键顺序：先设计 §4 的固定四字段（景别/主体/动作/环境），再是其余键的 BTreeMap 顺序。
/// 这样写出的行与手写 fixture（`{景别: 中, 主体: …, 动作: …, 环境: …}`）同一写法。
fn flow_desc(desc: &BTreeMap<String, String>) -> String {
    let mut items: Vec<String> = Vec::new();
    for k in ["景别", "主体", "动作", "环境"] {
        if let Some(v) = desc.get(k) {
            items.push(format!("{}: {}", yaml_str(k), yaml_str(v)));
        }
    }
    for (k, v) in desc {
        if !["景别", "主体", "动作", "环境"].contains(&k.as_str()) {
            items.push(format!("{}: {}", yaml_str(k), yaml_str(v)));
        }
    }
    format!("{{{}}}", items.join(", "))
}

fn flow_str_map(m: &BTreeMap<String, String>) -> String {
    if m.is_empty() {
        return "{}".to_string();
    }
    let items: Vec<String> = m
        .iter()
        .map(|(k, v)| format!("{}: {}", yaml_str(k), yaml_str(v)))
        .collect();
    format!("{{{}}}", items.join(", "))
}

/// provenance 一行的 flow map（D39 字段顺序：8 必填 + content_id + tags；
/// content_id 为 None、tags 为空时省略该键，缺省即“未核查/无 tags”）。
fn provenance_row(p: &Provenance) -> String {
    let mut parts: Vec<String> = vec![
        format!("source_url: {}", yaml_str(&p.source_url)),
        format!("source_platform: {}", yaml_str(&p.source_platform)),
        format!("author: {}", yaml_str(&p.author)),
        format!("license: {}", yaml_str(&p.license)),
        format!("license_url: {}", yaml_str(&p.license_url)),
        format!("attribution: {}", yaml_str(&p.attribution)),
        format!("risk: {}", yaml_str(&p.risk)),
        format!("fetched_at: {}", yaml_str(&p.fetched_at)),
    ];
    if let Some(c) = p.content_id {
        parts.push(format!("content_id: {c}"));
    }
    if !p.tags.is_empty() {
        let tags: Vec<String> = p.tags.iter().map(|t| yaml_str(t)).collect();
        parts.push(format!("tags: [{}]", tags.join(", ")));
    }
    format!("{{{}}}", parts.join(", "))
}

/// f64 写进 YAML：f64 的 Display 本来就是最短表示（120.0 → "120"，0.01 → "0.01"），
/// 不用再拿 `f == f.trunc()` 判断是不是整数（clippy::float_cmp 禁止）。
/// 非有限值不该来自 segments，防御性地写 0。
fn fmt_num(f: f64) -> String {
    if f.is_finite() {
        format!("{f}")
    } else {
        "0".to_string()
    }
}

/// YAML 标量：安全时裸写，否则双引号（JSON 转义与 YAML 双引号转义兼容）。
/// 裸写禁：空串、会被读成数字/布尔/null 的串、含 `: `、` #`、流指示符、
/// 首尾空白、起首 `- ` / `? ` / `: `、结尾 `:`。
fn yaml_str(s: &str) -> String {
    let needs_quote = s.is_empty()
        || s != s.trim()
        || s.ends_with(':')
        || s.contains(':') // 含冒号一律加引号（镜头/事件 ID 如 shot:A.1，fixture 同款写法）
        || s.contains(" #")
        || s.starts_with("- ")
        || s.starts_with("? ")
        || s.starts_with(": ")
        || s.chars().any(|c| "{}[],&*!|>'\"%@`#".contains(c) || c.is_control())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_shot() -> IndexShot {
        IndexShot {
            id: "shot:arkansas_hailstorm.1".to_string(),
            src: "media/arkansas_hailstorm.mp4".to_string(),
            start_s: 0.0,
            end_s: 20.0,
            desc: [
                ("景别".to_string(), "中".to_string()),
                ("主体".to_string(), "主持人".to_string()),
                ("动作".to_string(), "讲述".to_string()),
                ("环境".to_string(), "演播室".to_string()),
            ]
            .into_iter()
            .collect(),
            cut_points_s: vec![4.48],
            focus: None,
            authorized: None,
            quality: Some(Quality {
                blur: 120.5,
                shake: 0.3,
                luma: 110.0,
                clipped: 0.01,
            }),
            words: vec![IndexWord {
                at_s: 1.2,
                text: "你好".to_string(),
            }],
            events: vec![IndexEvent {
                id: "ev:arkansas_hailstorm.1.1".to_string(),
                shot: "shot:arkansas_hailstorm.1".to_string(),
                at_s: 4.48,
                kind: "pause".to_string(),
            }],
        }
    }

    fn write_sample(dir: &Path) {
        let mut shots = BTreeMap::new();
        shots.insert(sample_shot().id.clone(), sample_shot());
        let mut music = BTreeMap::new();
        music.insert(
            "M1".to_string(),
            IndexMusic {
                id: "M1".to_string(),
                src: "media/m1.wav".to_string(),
                bpm: 120,
                meter: 4,
                first_bar_s: 0.0,
                bars: 16,
                loudness_lufs: None,
                true_peak_db: None,
            },
        );
        let analysis: BTreeMap<String, String> = [
            ("tool".to_string(), "clip-ingest".to_string()),
            ("asr".to_string(), "faster-whisper small".to_string()),
        ]
        .into_iter()
        .collect();
        let sources: BTreeMap<String, String> = [(
            "media/arkansas_hailstorm.mp4".to_string(),
            "0123456789abcdef".to_string(),
        )]
        .into_iter()
        .collect();
        let mut provenance = BTreeMap::new();
        provenance.insert(
            "media/arkansas_hailstorm.mp4".to_string(),
            Provenance {
                source_url: "https://example.com/page".to_string(),
                source_platform: "pixabay".to_string(),
                author: "Someone".to_string(),
                license: "pixabay".to_string(),
                license_url: "https://pixabay.com/service/license/".to_string(),
                attribution: String::new(),
                risk: "clean".to_string(),
                fetched_at: "2026-12-02T08:00:00+08:00".to_string(),
                content_id: None,
                tags: vec![],
            },
        );
        write_index(
            dir,
            &shots,
            &music,
            &BTreeMap::new(),
            &analysis,
            &sources,
            &provenance,
        )
        .unwrap();
    }

    #[test]
    fn write_is_deterministic_and_matches_fixture_style() {
        let a = std::env::temp_dir().join(format!("clip-ingest-test-a-{}", std::process::id()));
        let b = std::env::temp_dir().join(format!("clip-ingest-test-b-{}", std::process::id()));
        write_sample(&a);
        write_sample(&b);
        let ta = std::fs::read_to_string(a.join("media/index.yaml")).unwrap();
        let tb = std::fs::read_to_string(b.join("media/index.yaml")).unwrap();
        assert_eq!(ta, tb, "同一输入必须逐字节相同");
        assert!(
            ta.ends_with('\n') && !ta.ends_with("\n\n"),
            "末尾恰好一个换行"
        );
        assert!(ta.contains(
            "\"shot:arkansas_hailstorm.1\": {src: media/arkansas_hailstorm.mp4, in: 0s, out: 20s, desc: {景别: 中, 主体: 主持人, 动作: 讲述, 环境: 演播室}, cut_points: [4.48s], quality: {blur: 120.5, shake: 0.3, luma: 110, clipped: 0.01}, words: [{at: 1.2s, text: 你好}]}"
        ), "{ta}");
        assert!(ta.contains(
            "\"ev:arkansas_hailstorm.1.1\": {shot: \"shot:arkansas_hailstorm.1\", at: 4.48s, kind: pause}"
        ), "{ta}");
        assert!(
            ta.contains("M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}"),
            "{ta}"
        );
        assert!(ta.contains("marks: {}"), "{ta}");
        assert!(
            ta.contains("analysis: {asr: faster-whisper small, tool: clip-ingest}"),
            "{ta}"
        );
        // provenance 表在 sources 之后、文件末尾（D43）；行内字段按 D39 顺序。
        assert!(
            ta.contains("provenance:\n  media/arkansas_hailstorm.mp4: {source_url: \"https://example.com/page\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T08:00:00+08:00\"}"),
            "{ta}"
        );
        assert!(
            ta.trim_end().ends_with('}'),
            "provenance 是最后一张表，文件末尾无多余空行：{ta:?}"
        );
        std::fs::remove_dir_all(&a).ok();
        std::fs::remove_dir_all(&b).ok();
    }

    #[test]
    fn write_then_read_round_trips() {
        let dir = std::env::temp_dir().join(format!("clip-ingest-test-c-{}", std::process::id()));
        write_sample(&dir);
        let back = read_existing(&dir).unwrap();
        let shot = &back.shots["shot:arkansas_hailstorm.1"];
        assert_eq!(shot.src, "media/arkansas_hailstorm.mp4");
        assert!((shot.start_s - 0.0).abs() < 1e-9 && (shot.end_s - 20.0).abs() < 1e-9);
        assert_eq!(shot.desc["景别"], "中");
        assert_eq!(shot.cut_points_s, vec![4.48]);
        assert!((shot.quality.as_ref().unwrap().blur - 120.5).abs() < 1e-9);
        assert_eq!(shot.words.len(), 1);
        assert_eq!(shot.words[0].text, "你好");
        assert_eq!(shot.events.len(), 1);
        assert_eq!(shot.events[0].kind, "pause");
        assert_eq!(back.music["M1"].bpm, 120);
        assert_eq!(back.analysis["tool"], "clip-ingest");
        assert_eq!(
            back.sources["media/arkansas_hailstorm.mp4"],
            "0123456789abcdef"
        );
        let prov = &back.provenance["media/arkansas_hailstorm.mp4"];
        assert_eq!(prov.source_platform, "pixabay");
        assert_eq!(prov.license, "pixabay");
        assert_eq!(prov.risk, "clean");
        assert_eq!(prov.author, "Someone");
        assert_eq!(prov.fetched_at, "2026-12-02T08:00:00+08:00");
        assert_eq!(prov.content_id, None);
        assert!(prov.tags.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn music_loudness_round_trips() {
        // U13：入库实测的响度字段随 music 行落盘、读回；旧库行无字段 → None。
        let dir =
            std::env::temp_dir().join(format!("clip-ingest-test-loud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("media")).unwrap();
        let mut music = BTreeMap::new();
        music.insert(
            "M1".to_string(),
            IndexMusic {
                id: "M1".to_string(),
                src: "media/m1.wav".to_string(),
                bpm: 120,
                meter: 4,
                first_bar_s: 0.0,
                bars: 16,
                loudness_lufs: Some(-13.08),
                true_peak_db: Some(-0.76),
            },
        );
        music.insert(
            "M2".to_string(),
            IndexMusic {
                id: "M2".to_string(),
                src: "media/m2.wav".to_string(),
                bpm: 100,
                meter: 4,
                first_bar_s: 0.0,
                bars: 8,
                loudness_lufs: None,
                true_peak_db: None,
            },
        );
        write_index(
            &dir,
            &BTreeMap::new(),
            &music,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        let text = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
        assert!(
            text.contains("loudness_lufs: -13.1, true_peak_db: -0.8"),
            "{text}"
        );
        // 无响度字段的旧库行不写字段，逐字节不变。
        assert!(
            text.contains("M2: {src: media/m2.wav, bpm: 100, meter: 4, first_bar: 0s, bars: 8}"),
            "{text}"
        );
        let back = read_existing(&dir).unwrap();
        let m1 = &back.music["M1"];
        assert!((m1.loudness_lufs.unwrap() - -13.1).abs() < 1e-9);
        assert!((m1.true_peak_db.unwrap() - -0.8).abs() < 1e-9);
        assert!(back.music["M2"].loudness_lufs.is_none());
        assert!(back.music["M2"].true_peak_db.is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn provenance_missing_table_is_empty_not_error() {
        // D46 前置：旧索引无 provenance 表，读盘不报错、表为空。
        let dir = std::env::temp_dir().join(format!("clip-ingest-test-g-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("media")).unwrap();
        std::fs::write(
            dir.join("media/index.yaml"),
            "shots: {}\nevents: {}\nmusic: {}\nmarks: {}\nanalysis: {}\nsources: {}\n",
        )
        .unwrap();
        let back = read_existing(&dir).unwrap();
        assert!(back.provenance.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn provenance_row_defaults_and_illegal_enum_errors() {
        // D45：单行缺字段按缺省补（license/risk 缺省 unknown，其余空串）；
        // 非法枚举值报 Err。
        let dir = std::env::temp_dir().join(format!("clip-ingest-test-h-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("media")).unwrap();
        std::fs::write(
            dir.join("media/index.yaml"),
            "shots: {}\nevents: {}\nmusic: {}\nmarks: {}\nanalysis: {}\nsources: {}\nprovenance:\n  media/a.mp4: {source_platform: pixabay}\n",
        )
        .unwrap();
        let back = read_existing(&dir).unwrap();
        let p = &back.provenance["media/a.mp4"];
        assert_eq!(p.license, "unknown");
        assert_eq!(p.risk, "unknown");
        assert_eq!(p.source_url, "");
        assert_eq!(p.source_platform, "pixabay");
        assert_eq!(p.content_id, None);
        std::fs::write(
            dir.join("media/index.yaml"),
            "shots: {}\nevents: {}\nmusic: {}\nmarks: {}\nanalysis: {}\nsources: {}\nprovenance:\n  media/a.mp4: {source_platform: pixabay, license: mit}\n",
        )
        .unwrap();
        assert!(read_existing(&dir).is_err(), "非法 license 须报 Err");
        std::fs::write(
            dir.join("media/index.yaml"),
            "shots: {}\nevents: {}\nmusic: {}\nmarks: {}\nanalysis: {}\nsources: {}\nprovenance:\n  media/a.mp4: {source_platform: nowhere, license: cc0}\n",
        )
        .unwrap();
        assert!(
            read_existing(&dir).is_err(),
            "非法 source_platform 须报 Err"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn provenance_round_trips_optional_fields() {
        // content_id 与 tags 是可选字段：有值时写盘、无值时省略，读回一致。
        let dir = std::env::temp_dir().join(format!("clip-ingest-test-i-{}", std::process::id()));
        let mut prov = BTreeMap::new();
        prov.insert(
            "media/song.mp3".to_string(),
            Provenance {
                source_platform: "pixabay".to_string(),
                license: "pixabay".to_string(),
                risk: "clean".to_string(),
                fetched_at: "2026-12-02T08:00:00+08:00".to_string(),
                content_id: Some(false),
                tags: vec!["calm".to_string(), "piano".to_string()],
                ..Default::default()
            },
        );
        write_index(
            &dir,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &prov,
        )
        .unwrap();
        let back = read_existing(&dir).unwrap();
        let p = &back.provenance["media/song.mp3"];
        assert_eq!(p.content_id, Some(false));
        assert_eq!(p.tags, vec!["calm".to_string(), "piano".to_string()]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn derive_risk_follows_mapping_and_cc_by_needs_attribution() {
        // D31 映射 + D37：CC BY 类缺 attribution 记 unknown 并 warning；
        // D106：`own` → clean，`user_upload` 例外已删（权利只由 license 定）。
        assert_eq!(derive_risk("cc0", "openverse", "").0, "clean");
        assert_eq!(derive_risk("pixabay", "pixabay", "").0, "clean");
        assert_eq!(derive_risk("own", "user_upload", "").0, "clean");
        assert_eq!(
            derive_risk("cc-by", "incompetech", "Kevin MacLeod").0,
            "attribution"
        );
        let (risk, warn) = derive_risk("cc-by-sa", "wikimedia", "");
        assert_eq!(risk, "unknown");
        assert!(warn.is_some(), "缺 attribution 须有 warning");
        assert_eq!(derive_risk("nasa", "nasa", "NASA").0, "attribution");
        assert_eq!(derive_risk("unknown", "x", "").0, "unknown");
        // 平台不再旁路映射：license 不明就是 unknown，哪怕是用户上传；
        // license 写明 cc-by 就是 attribution（缺署名时 unknown），不因上传变 clean。
        assert_eq!(derive_risk("unknown", "user_upload", "").0, "unknown");
        assert_eq!(
            derive_risk("cc-by", "user_upload", "Kevin MacLeod").0,
            "attribution"
        );
        assert_eq!(derive_risk("cc-by", "user_upload", "").0, "unknown");
    }

    #[test]
    fn provenance_risk_warnings_flags_mismatch_only() {
        // D109：一行不符 → 一条 warning，带 src 与两边的值；相符的行不报。
        let mut prov = BTreeMap::new();
        prov.insert(
            "media/a.mp4".to_string(),
            Provenance {
                license: "pixabay".to_string(),
                risk: "clean".to_string(),
                ..Default::default()
            },
        );
        prov.insert(
            "media/b.mp4".to_string(),
            Provenance {
                license: "pixabay".to_string(),
                risk: "unknown".to_string(),
                source_platform: "pixabay".to_string(),
                ..Default::default()
            },
        );
        prov.insert(
            "media/c.mp4".to_string(),
            Provenance {
                license: "cc-by".to_string(),
                risk: "attribution".to_string(),
                attribution: "Someone".to_string(),
                ..Default::default()
            },
        );
        let w = provenance_risk_warnings(&prov);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("media/b.mp4"), "{:?}", w);
        assert!(w[0].contains("`unknown`"), "{:?}", w);
        assert!(w[0].contains("`clean`"), "{:?}", w);
        assert!(w[0].contains("clip provenance set"), "{:?}", w);
        assert!(provenance_risk_warnings(&BTreeMap::new()).is_empty());
    }

    #[test]
    fn drop_src_removes_provenance_row() {
        // D43：drop_src 加 provenance.remove(src)，其他 src 的行不动。
        let dir = std::env::temp_dir().join(format!("clip-ingest-test-j-{}", std::process::id()));
        write_sample(&dir);
        let mut idx = read_existing(&dir).unwrap();
        idx.provenance.insert(
            "media/other.mp4".to_string(),
            Provenance {
                source_platform: "user_upload".to_string(),
                license: "unknown".to_string(),
                risk: "clean".to_string(),
                ..Default::default()
            },
        );
        drop_src(&mut idx, "media/arkansas_hailstorm.mp4");
        assert!(!idx.provenance.contains_key("media/arkansas_hailstorm.mp4"));
        assert!(idx.provenance.contains_key("media/other.mp4"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn read_missing_index_is_empty() {
        let dir = std::env::temp_dir().join(format!("clip-ingest-test-d-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let back = read_existing(&dir).unwrap();
        assert!(back.shots.is_empty() && back.music.is_empty() && back.sources.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn drop_src_keeps_other_sources() {
        let dir = std::env::temp_dir().join(format!("clip-ingest-test-e-{}", std::process::id()));
        write_sample(&dir);
        let mut idx = read_existing(&dir).unwrap();
        // 再挂一份别的 src 的条目，删第一份时它必须不动
        idx.shots.insert(
            "shot:other.1".to_string(),
            IndexShot {
                id: "shot:other.1".to_string(),
                src: "media/other.mp4".to_string(),
                start_s: 0.0,
                end_s: 5.0,
                ..Default::default()
            },
        );
        idx.marks.insert(
            "mk:other.1.goal".to_string(),
            IndexMark {
                id: "mk:other.1.goal".to_string(),
                shot: "shot:other.1".to_string(),
                at_s: 2.0,
                by: "human".to_string(),
            },
        );
        idx.sources
            .insert("media/other.mp4".to_string(), "ff".to_string());
        drop_src(&mut idx, "media/arkansas_hailstorm.mp4");
        assert!(!idx.shots.contains_key("shot:arkansas_hailstorm.1"));
        assert!(!idx.sources.contains_key("media/arkansas_hailstorm.mp4"));
        assert!(idx.shots.contains_key("shot:other.1"));
        assert!(idx.marks.contains_key("mk:other.1.goal"));
        assert!(idx.music.contains_key("M1"), "音乐属于别的 src，不动");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn yaml_scalar_quotes_only_when_needed() {
        assert_eq!(yaml_str("media/a.mp4"), "media/a.mp4");
        assert_eq!(yaml_str("中"), "中");
        assert_eq!(yaml_str("shot:A.1"), "\"shot:A.1\"");
        assert_eq!(yaml_str("120"), "\"120\"");
        assert_eq!(yaml_str("a: b"), "\"a: b\"");
        assert_eq!(yaml_str(""), "\"\"");
    }

    #[test]
    fn images_yaml_round_trips() {
        // D98：images.yaml 写盘 → 读盘往返；行按 id 排序、逐字节确定；
        // desc 空时写 `desc: {}`，w/h/authorized 只在 Some 时写。
        let dir = std::env::temp_dir().join(format!("clip-ingest-test-img-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("media")).unwrap();
        let mut images = BTreeMap::new();
        let mut desc = BTreeMap::new();
        desc.insert("景别".to_string(), "远".to_string());
        desc.insert("主体".to_string(), "工厂".to_string());
        desc.insert("动作".to_string(), "静止".to_string());
        desc.insert("环境".to_string(), "黄昏".to_string());
        images.insert(
            "img:factory".to_string(),
            IndexImage {
                src: "media/user_upload/factory.jpg".to_string(),
                desc,
                w: Some(1920),
                h: Some(1080),
                authorized: Some(true),
            },
        );
        images.insert(
            "img:sea".to_string(),
            IndexImage {
                src: "media/user_upload/sea.jpg".to_string(),
                desc: BTreeMap::new(),
                w: Some(1),
                h: Some(1),
                authorized: None,
            },
        );
        write_images(&dir, &images).unwrap();
        let text = std::fs::read_to_string(dir.join("media/images.yaml")).unwrap();
        assert!(text.contains("\"img:factory\":"), "{text}");
        assert!(
            text.contains("desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}"),
            "{text}"
        );
        assert!(text.contains("authorized: true"), "{text}");
        assert!(text.contains("desc: {}"), "{text}");
        assert!(!text.contains("authorized: false"), "{text}");
        let back = read_images(&dir).unwrap();
        assert_eq!(back, images);
        // 同一输入再写一次逐字节相同（原则⑦）。
        write_images(&dir, &images).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("media/images.yaml")).unwrap(),
            text
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn images_yaml_missing_file_is_empty_and_bad_row_errors() {
        let dir =
            std::env::temp_dir().join(format!("clip-ingest-test-img2-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("media")).unwrap();
        assert!(read_images(&dir).unwrap().is_empty());
        std::fs::write(
            dir.join("media/images.yaml"),
            "images:\n  \"img:x\":\n    desc: {}\n",
        )
        .unwrap();
        assert!(
            read_images(&dir).is_err(),
            "缺 src 的行须报 Err，不静默丢行"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

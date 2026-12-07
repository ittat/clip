//! `clip merge-shots`（D125，U25）：人工合并相邻同源镜头段。
//!
//! 背景（D122）：13.15s 是真切点，ingest 阈值 0.4 不动；“同一门廊出现两次”是
//! solver 选用了真切点两侧的段。solver 不自动合并同源相邻段（合不合是剪辑意图，
//! 决定权留给人，原则①⑦），本命令是唯一的人工入口：
//!
//! - 只合相邻、同源（同一 src 文件）的两段；不相邻（中间有空缺）、重叠、
//!   不同源、自己合自己，一律拒绝（退出 1），文案一次说清哪一条不满足；
//! - 参数顺序无关：时间在前的那段存活（id 不变），时间在后的那段被吸掉（id 消失）；
//! - 合并只改库：`media/index.yaml` 的 shots 表（起止合并、desc/focus 等按
//!   D125 口径）+ 被吸掉段名下的事件/标记改指到存活段；
//! - `media/vectors.bin` 同步清理：被吸掉段的条目删掉；存活段的描述变了，
//!   它的向量也删掉（描述哈希已对不上，留着是 stale 向量），跑 `clip embed`
//!   重算；描述没变则向量保留（哈希仍对得上）；
//! - provenance / sources 表按 src 键，两段同源所以一行不动；
//! - 引用守门（别悄悄改已冻结/已锁定的东西，原则⑤⑧）：任一段被以下任一引用
//!   指着就拒绝合并——content.yaml 里 visual 槽位的直接 `shot:` 引用
//!   （冻结段里的槽位另给“先解冻”的指引；普通槽位也拒绝，合并会删掉 id，
//!   留着引用会让工程读不进去）、`locks/generate.lock.json` 里
//!   `entry_ref` 指向它的 generate 锁。未锁定 gen 条目的 `candidate` 仍指
//!   向被吸掉段时只警告（执行它会报 stale，重新 Generate 即可），不拒绝；
//! - 合并不提供 undo（删除的 id 与旧描述无法从合并结果还原）；工程若在 git
//!   里，`git diff media/index.yaml` 可审、可用 git 恢复；
//! - 写盘顺序：先写 vectors.bin、再写 index.yaml。vectors 写失败时 index
//!   还没动；index 写失败时重跑一次本命令可重试（vectors 清理是幂等的）。
//!
//! 确定性（原则⑦）：纯函数部分只算不碰盘；落盘走既有 `write_index` /
//! `write_store` 手写发射器，同一输入逐字节相同。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use serde_json::json;

use super::{EXIT_CONFLICT, EXIT_FORMAT, EXIT_INTERNAL};
use crate::ingest::fmt_dur;
use crate::ingest::index::{read_existing, write_index, ExistingIndex, IndexShot};
use crate::ingest::vectors::{read_store, write_store, VectorStore};

type YamlValue = serde_yaml_ng::Value;

fn yaml_key(k: &str) -> YamlValue {
    YamlValue::String(k.to_string())
}

fn get_str<'a>(m: &'a serde_yaml_ng::Mapping, key: &str) -> Option<&'a str> {
    m.get(yaml_key(key)).and_then(|v| v.as_str())
}

/// 合并失败的原因（纯函数部分）。
#[derive(Debug, PartialEq, Eq)]
pub enum MergeError {
    /// 镜头不存在（退出 2）。
    NotFound(String),
    /// 合并前提不满足：不同源 / 不相邻 / 重叠 / 自己合自己（退出 1）。
    Refused(String),
}

impl MergeError {
    pub fn message(&self) -> &str {
        match self {
            MergeError::NotFound(m) | MergeError::Refused(m) => m,
        }
    }
}

/// 一次合并的结果（纯函数部分，供单测与命令层共用）。
#[derive(Debug, PartialEq)]
pub struct MergeReport {
    /// 存活段 id（时间在前的那段）。
    pub kept: String,
    /// 被吸掉的段 id（已从 shots 表删除）。
    pub absorbed: String,
    pub start_s: f64,
    pub end_s: f64,
    /// 被吸掉段名下改指到存活段的事件数。
    pub events_moved: usize,
    /// 改指到存活段的标记数。
    pub marks_moved: usize,
    /// 合并后描述与存活段原描述是否不同（不同 → 存活段向量 stale，须删）。
    pub desc_changed: bool,
}

/// 对读盘后的索引执行一次合并（纯函数，不碰磁盘）。
/// 规则（D125）：同源 + 相邻才合；时间在前的存活；desc 逐键合并（相同留、不同
/// 拼成“前值→后值”）；cut_points 拼接（共享边界本身不再是切点，丢掉）；
/// words 按素材坐标拼接、不改写；被吸掉段的事件/标记改指到存活段；
/// focus/quality 取首段的、无则取后段的；authorized 按 false 赢、其次 true。
// 秒是入库边界值，不是求解器状态：相邻判定只比较解析自同一写法
// （"13.15s"）的两个 f64 是否逐位相等，与 ingest 的模块级 allow 同一口径。
#[allow(clippy::float_arithmetic, clippy::float_cmp)]
pub fn merge_shots_index(
    idx: &mut ExistingIndex,
    a: &str,
    b: &str,
) -> Result<MergeReport, MergeError> {
    if a == b {
        return Err(MergeError::Refused(format!(
            "两个镜头 id 相同：{a}，不能和自己合并"
        )));
    }
    let Some(shot_a) = idx.shots.get(a) else {
        return Err(MergeError::NotFound(format!(
            "没有 id 为 {a} 的镜头（检查 media/index.yaml 的 shots 表）"
        )));
    };
    let Some(shot_b) = idx.shots.get(b) else {
        return Err(MergeError::NotFound(format!(
            "没有 id 为 {b} 的镜头（检查 media/index.yaml 的 shots 表）"
        )));
    };
    if shot_a.src != shot_b.src {
        return Err(MergeError::Refused(format!(
            "镜头 {a} 与 {b} 不是同一来源（src 分别是 {} 与 {}），只合并同一文件的相邻段",
            shot_a.src, shot_b.src
        )));
    }
    // 参数顺序无关：时间在前的存活。
    let (first, second) = if shot_a.start_s <= shot_b.start_s {
        (shot_a.clone(), shot_b.clone())
    } else {
        (shot_b.clone(), shot_a.clone())
    };
    if first.end_s > second.start_s {
        return Err(MergeError::Refused(format!(
            "镜头 {}（{}–{}）与 {}（{}–{}）重叠，不是相邻段",
            first.id,
            fmt_dur(first.start_s),
            fmt_dur(first.end_s),
            second.id,
            fmt_dur(second.start_s),
            fmt_dur(second.end_s),
        )));
    }
    if first.end_s < second.start_s {
        return Err(MergeError::Refused(format!(
            "镜头 {} 与 {} 不相邻：中间隔了 {}（{} 的 out 是 {}，{} 的 in 是 {}）",
            first.id,
            second.id,
            fmt_dur(second.start_s - first.end_s),
            first.id,
            fmt_dur(first.end_s),
            second.id,
            fmt_dur(second.start_s),
        )));
    }
    let kept = first.id.clone();
    let absorbed = second.id.clone();
    // desc：逐键合并，相同留、不同拼成“前值→后值”（时间顺序），信息不丢；
    // 合并后的描述是合成串，召回语义见 D125。
    let mut desc = first.desc.clone();
    for (k, v2) in &second.desc {
        match desc.get(k) {
            None => {
                desc.insert(k.clone(), v2.clone());
            }
            Some(v1) if v1 == v2 => {}
            Some(v1) => {
                let joined = format!("{v1}→{v2}");
                desc.insert(k.clone(), joined);
            }
        }
    }
    let desc_changed = desc != first.desc;
    // cut_points：两段各自的可剪点都在段内（ASR 停顿中点），直接拼接仍升序；
    // 万一某点正好落在共享边界上（手写索引），它不再是切点，丢掉。
    let boundary = first.end_s;
    let mut cut_points_s: Vec<f64> = first.cut_points_s.clone();
    cut_points_s.extend(second.cut_points_s.iter().copied());
    cut_points_s.retain(|c| *c != boundary);
    // focus/quality：取首段的，无则取后段的（原始实测值，不平均——
    // 两段的实测值拼不出一段的实测值，平均是编数字，原则④）。
    // authorized：false 赢（任一半授权失效，合并段就不视为已授权）。
    let mut words = first.words.clone();
    words.extend(second.words.iter().cloned());
    let mut events = first.events.clone();
    for mut e in second.events.clone() {
        // 被吸掉段的事件改指到存活段（事件 id 保留旧编号，只改 shot 字段；
        // 事件时间是素材坐标，不用改）。
        e.shot = kept.clone();
        events.push(e);
    }
    let events_moved = second.events.len();
    let merged = IndexShot {
        id: kept.clone(),
        src: first.src.clone(),
        start_s: first.start_s,
        end_s: second.end_s,
        desc,
        cut_points_s,
        focus: first.focus.or(second.focus),
        authorized: match (first.authorized, second.authorized) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), _) | (_, Some(true)) => Some(true),
            _ => None,
        },
        quality: first.quality.clone().or(second.quality.clone()),
        words,
        events,
    };
    let mut marks_moved = 0;
    for m in idx.marks.values_mut() {
        if m.shot == absorbed {
            m.shot = kept.clone();
            marks_moved += 1;
        }
    }
    let start_s = first.start_s;
    let end_s = second.end_s;
    idx.shots.insert(kept.clone(), merged);
    idx.shots.remove(&absorbed);
    Ok(MergeReport {
        kept,
        absorbed,
        start_s,
        end_s,
        events_moved,
        marks_moved,
        desc_changed,
    })
}

/// content.yaml 里 visual 槽位对一个镜头的直接引用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotRef {
    pub shot: String,
    pub beat: String,
    pub slot: usize,
    /// 所属段落（structure.yaml 里查不到时为 None）。
    pub section: Option<String>,
    /// 所属段落已有 frozen/<段落>.json。
    pub frozen: bool,
}

/// generate 锁 / 未锁定候选对一个镜头的引用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenRef {
    pub shot: String,
    pub gen: String,
}

/// 引用扫描结果：直接槽位引用、generate 锁引用、未锁定候选引用。
#[derive(Debug, Default)]
pub struct RefScan {
    pub slots: Vec<SlotRef>,
    pub locks: Vec<GenRef>,
    pub candidates: Vec<GenRef>,
}

fn read_yaml(dir: &Path, name: &str) -> Result<YamlValue, String> {
    let path = dir.join(name);
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("读 {} 失败：{e}，合并前须先修好工程文件", path.display()))?;
    serde_yaml_ng::from_str(&text)
        .map_err(|e| format!("解析 {} 失败：{e}，先修好它再合并", path.display()))
}

/// 扫描两段镜头被谁引用（只读，不碰磁盘写）：
/// content.yaml 里 visual 槽位的直接 `shot:` 引用（带所属段落与是否冻结）、
/// `locks/generate.lock.json` 里 `entry_ref` 指向的 generate 锁、
/// generators.yaml 里未锁定条目的 `candidate`（只警告用）。
/// 锁文件 / generators.yaml 缺失 = 没有相关引用，不报错（旧工程可能没有）；
/// content.yaml / structure.yaml 缺失或损坏则报 Err（没有它们无法确认安全）。
pub fn scan_refs(dir: &Path) -> Result<RefScan, String> {
    let mut out = RefScan::default();
    let content = read_yaml(dir, "content.yaml")?;
    if let Some(beats) = content.get("beats").and_then(|v| v.as_mapping()) {
        for (beat_id, beat) in beats {
            let Some(beat_id) = beat_id.as_str() else {
                continue;
            };
            let Some(visuals) = beat.get("visual").and_then(|v| v.as_sequence()) else {
                continue;
            };
            for (i, v) in visuals.iter().enumerate() {
                if let Some(shot) = v.get("shot").and_then(|s| s.as_str()) {
                    out.slots.push(SlotRef {
                        shot: shot.to_string(),
                        beat: beat_id.to_string(),
                        slot: i,
                        section: None,
                        frozen: false,
                    });
                }
            }
        }
    }
    // structure.yaml：节拍 → 段落；frozen/<段落>.json 存在 = 该段落已冻结。
    let structure = read_yaml(dir, "structure.yaml")?;
    let mut beat_section: BTreeMap<String, String> = BTreeMap::new();
    if let Some(sections) = structure.get("sections").and_then(|v| v.as_mapping()) {
        for (section_id, section) in sections {
            let Some(section_id) = section_id.as_str() else {
                continue;
            };
            if let Some(beats) = section.get("beats").and_then(|v| v.as_sequence()) {
                for b in beats {
                    if let Some(b) = b.as_str() {
                        beat_section.insert(b.to_string(), section_id.to_string());
                    }
                }
            }
        }
    }
    for r in &mut out.slots {
        if let Some(section) = beat_section.get(&r.beat) {
            r.section = Some(section.clone());
            r.frozen = dir.join("frozen").join(format!("{section}.json")).exists();
        }
    }
    // locks/generate.lock.json：entry_ref 指向镜头的已锁定条目。
    let lock_path = dir.join("locks/generate.lock.json");
    if lock_path.exists() {
        let text = fs::read_to_string(&lock_path)
            .map_err(|e| format!("读 {} 失败：{e}", lock_path.display()))?;
        let v: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| format!("解析 {} 失败：{e}，先修好它再合并", lock_path.display()))?;
        if let Some(entries) = v.get("entries").and_then(|e| e.as_object()) {
            for (gen, rec) in entries {
                if let Some(entry_ref) = rec.get("entry_ref").and_then(|s| s.as_str()) {
                    out.locks.push(GenRef {
                        shot: entry_ref.to_string(),
                        gen: gen.clone(),
                    });
                }
            }
        }
    }
    // generators.yaml：未锁定条目的 candidate（只警告，不拒绝）。
    let gen_path = dir.join("generators.yaml");
    if gen_path.exists() {
        let text = fs::read_to_string(&gen_path)
            .map_err(|e| format!("读 {} 失败：{e}", gen_path.display()))?;
        let v: YamlValue = serde_yaml_ng::from_str(&text)
            .map_err(|e| format!("解析 {} 失败：{e}，先修好它再合并", gen_path.display()))?;
        if let Some(gens) = v.get("generators").and_then(|x| x.as_sequence()) {
            for g in gens {
                let Some(m) = g.as_mapping() else {
                    continue;
                };
                let id = get_str(m, "id");
                let candidate = get_str(m, "candidate");
                let locked = get_str(m, "lock_ref").is_some_and(|s| !s.is_empty());
                if let (Some(id), Some(candidate)) = (id, candidate) {
                    if !locked {
                        out.candidates.push(GenRef {
                            shot: candidate.to_string(),
                            gen: id.to_string(),
                        });
                    }
                }
            }
        }
    }
    Ok(out)
}

/// 引用守门：任一段被槽位引用或 generate 锁引用就拒绝，返回给人的原因
/// （多条时一行一条）；冻结段里的槽位另给“先解冻”的指引。
pub fn blocking_reasons(scan: &RefScan, dir: &Path, ids: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for r in &scan.slots {
        if ids.contains(&r.shot.as_str()) {
            if r.frozen {
                let section = r.section.clone().unwrap_or_default();
                out.push(format!(
                    "镜头 {} 已被冻结段落 {} 的槽位 {}.visual[{}] 引用：冻结段的画面以快照为准、不能动；先跑 `clip unfreeze {} {}` 解冻，再合并",
                    r.shot,
                    section,
                    r.beat,
                    r.slot,
                    dir.display(),
                    section
                ));
            } else {
                out.push(format!(
                    "镜头 {} 仍被 content.yaml 的槽位 {}.visual[{}] 引用：合并会删掉 {}，留着引用会让工程读不进去（镜头不在素材索引中）；请先把该槽位的 shot 改掉或删槽位，再合并",
                    r.shot, r.beat, r.slot, r.shot
                ));
            }
        }
    }
    for r in &scan.locks {
        if ids.contains(&r.shot.as_str()) {
            out.push(format!(
                "镜头 {} 已被 generate 锁引用（locks/generate.lock.json 里 {} 的 entry_ref）：锁已落地，合并会删掉 {}；请先处理该锁（给对应槽位重新 Generate 并执行新命中、或人工编辑锁文件），再合并",
                r.shot, r.gen, r.shot
            ));
        }
    }
    out
}

/// 未锁定候选警告：只针对被吸掉的那段（存活段的候选不受影响）。
/// 执行它会报 stale，重新 Generate 即可，不拒绝合并。
pub fn candidate_warnings(scan: &RefScan, absorbed: &str) -> Vec<String> {
    scan.candidates
        .iter()
        .filter(|r| r.shot == absorbed)
        .map(|r| {
            format!(
                "提醒：{} 的候选仍指向已合并掉的 {}（未锁定条目），执行它会报 stale；请重新 Generate 该槽位",
                r.gen, absorbed
            )
        })
        .collect()
}

/// 清理 vectors.bin（纯函数，不碰磁盘）：被吸掉段的条目删掉；存活段的描述
/// 变了，它的向量也删掉（desc_hash 对不上，留着是 stale 向量）；描述没变
/// 则保留。返回（删掉的条目数，存活段向量是否被删）。
/// `clip embed` 会把缺的向量重算回来；下次 embed 本来也会清掉悬空条目（D102），
/// 这里是让 sidecar 当下就一致。
pub fn prune_vectors(
    store: &mut VectorStore,
    kept: &str,
    absorbed: &str,
    desc_changed: bool,
) -> (usize, bool) {
    let mut removed = 0;
    if store.entries.remove(absorbed).is_some() {
        removed += 1;
    }
    let kept_dropped = desc_changed && store.entries.remove(kept).is_some();
    if kept_dropped {
        removed += 1;
    }
    (removed, kept_dropped)
}

/// 执行命令：`clip merge-shots <dir> <shot-a> <shot-b> [--json]`。
///
/// - 退出 0：已合并；
/// - 退出 1：合并前提不满足（不同源 / 不相邻 / 重叠 / 被引用 / 已冻结 / 已锁定）；
/// - 退出 2：镜头不存在、工程文件损坏；
/// - 退出 3：读/写失败。
pub fn merge_shots_cmd(dir: &Path, a: &str, b: &str, json_out: bool) -> ExitCode {
    let scan = match scan_refs(dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(EXIT_FORMAT);
        }
    };
    let reasons = blocking_reasons(&scan, dir, &[a, b]);
    if !reasons.is_empty() {
        let reason = reasons.join("\n");
        if json_out {
            println!("{}", json!({ "status": "refused", "reason": reason }));
        } else {
            eprintln!("{reason}");
        }
        return ExitCode::from(EXIT_CONFLICT);
    }
    let mut idx = match read_existing(dir) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("{e}");
            // 解析失败是工程格式问题（2），读盘失败是内部错误（3）。
            return if e.contains("解析") {
                ExitCode::from(EXIT_FORMAT)
            } else {
                ExitCode::from(EXIT_INTERNAL)
            };
        }
    };
    let report = match merge_shots_index(&mut idx, a, b) {
        Ok(r) => r,
        Err(e) => {
            if json_out {
                println!("{}", json!({ "status": "refused", "reason": e.message() }));
            } else {
                eprintln!("{}", e.message());
            }
            return match e {
                MergeError::NotFound(_) => ExitCode::from(EXIT_FORMAT),
                MergeError::Refused(_) => ExitCode::from(EXIT_CONFLICT),
            };
        }
    };
    // 写盘顺序：先 vectors.bin、再 index.yaml（见模块头注释）。
    let mut kept_dropped = false;
    let vectors_path = dir.join("media/vectors.bin");
    if vectors_path.exists() {
        let mut store = match read_store(dir) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::from(EXIT_INTERNAL);
            }
        };
        let (removed, dropped) = prune_vectors(
            &mut store,
            &report.kept,
            &report.absorbed,
            report.desc_changed,
        );
        if removed > 0 {
            if let Err(e) = write_store(dir, &store) {
                eprintln!("{e}");
                return ExitCode::from(EXIT_INTERNAL);
            }
            kept_dropped = dropped;
        }
    }
    if let Err(e) = write_index(
        dir,
        &idx.shots,
        &idx.music,
        &idx.marks,
        &idx.analysis,
        &idx.sources,
        &idx.provenance,
    ) {
        eprintln!("{e}");
        eprintln!("提示：vectors.bin 已先更新，修好问题后重跑一次本命令可重试");
        return ExitCode::from(EXIT_INTERNAL);
    }
    let warnings = candidate_warnings(&scan, &report.absorbed);
    if json_out {
        println!(
            "{}",
            json!({
                "status": "merged",
                "kept": report.kept,
                "absorbed": report.absorbed,
                "range": format!("{}–{}", fmt_dur(report.start_s), fmt_dur(report.end_s)),
                "events_moved": report.events_moved,
                "marks_moved": report.marks_moved,
                "vector_dropped": kept_dropped,
                "warnings": warnings,
            })
        );
    } else {
        println!(
            "已合并 {a} + {b} → {}（{}–{}）",
            report.kept,
            fmt_dur(report.start_s),
            fmt_dur(report.end_s)
        );
        if report.events_moved > 0 || report.marks_moved > 0 {
            println!(
                "事件 {} 个、标记 {} 个已改指到 {}",
                report.events_moved, report.marks_moved, report.kept
            );
        }
        if kept_dropped {
            println!(
                "向量：{} 的描述变了，旧向量已删；跑 `clip embed {}` 重算",
                report.kept,
                dir.display()
            );
        }
        for w in &warnings {
            eprintln!("{w}");
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::index::{IndexEvent, IndexMark, IndexWord};
    use crate::ingest::vectors::{desc_hash, VectorEntry};
    use crate::ingest::Quality;
    use crate::ingest::{emb::EMB_DIM, emb::EMB_MODEL_ID};

    fn desc(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn sample_index() -> ExistingIndex {
        let mut idx = ExistingIndex::default();
        idx.shots.insert(
            "shot:demo.1".to_string(),
            IndexShot {
                id: "shot:demo.1".to_string(),
                src: "media/demo.mp4".to_string(),
                start_s: 0.0,
                end_s: 13.15,
                desc: desc(&[
                    ("景别", "远"),
                    ("主体", "门廊"),
                    ("动作", "静止"),
                    ("环境", "雨天"),
                ]),
                cut_points_s: vec![4.48],
                focus: Some(0.8),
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
                    id: "ev:demo.1.1".to_string(),
                    shot: "shot:demo.1".to_string(),
                    at_s: 4.48,
                    kind: "pause".to_string(),
                }],
            },
        );
        idx.shots.insert(
            "shot:demo.2".to_string(),
            IndexShot {
                id: "shot:demo.2".to_string(),
                src: "media/demo.mp4".to_string(),
                start_s: 13.15,
                end_s: 20.0,
                desc: desc(&[
                    ("景别", "特写"),
                    ("主体", "门廊"),
                    ("动作", "静止"),
                    ("环境", "雨天"),
                ]),
                cut_points_s: vec![16.0],
                focus: None,
                authorized: Some(true),
                quality: None,
                words: vec![IndexWord {
                    at_s: 14.0,
                    text: "冰雹".to_string(),
                }],
                events: vec![IndexEvent {
                    id: "ev:demo.2.1".to_string(),
                    shot: "shot:demo.2".to_string(),
                    at_s: 16.0,
                    kind: "pause".to_string(),
                }],
            },
        );
        idx.marks.insert(
            "mk:demo.2.hail".to_string(),
            IndexMark {
                id: "mk:demo.2.hail".to_string(),
                shot: "shot:demo.2".to_string(),
                at_s: 15.0,
                by: "human".to_string(),
            },
        );
        idx
    }

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("clip-merge-test-{tag}-{}", std::process::id()))
    }

    #[test]
    fn merges_adjacent_same_src_shots() {
        // 参数顺序无关：后一段写在前面，存活的仍是时间在前的那段。
        let mut idx = sample_index();
        let report = merge_shots_index(&mut idx, "shot:demo.2", "shot:demo.1").unwrap();
        assert_eq!(report.kept, "shot:demo.1");
        assert_eq!(report.absorbed, "shot:demo.2");
        assert!((report.start_s - 0.0).abs() < 1e-9);
        assert!((report.end_s - 20.0).abs() < 1e-9);
        assert_eq!(report.events_moved, 1);
        assert_eq!(report.marks_moved, 1);
        assert!(report.desc_changed);
        assert!(!idx.shots.contains_key("shot:demo.2"));
        let kept = &idx.shots["shot:demo.1"];
        assert!((kept.start_s - 0.0).abs() < 1e-9);
        assert!((kept.end_s - 20.0).abs() < 1e-9);
        // desc：相同留、不同拼成“前值→后值”。
        assert_eq!(kept.desc["景别"], "远→特写");
        assert_eq!(kept.desc["主体"], "门廊");
        assert_eq!(kept.desc["动作"], "静止");
        assert_eq!(kept.desc["环境"], "雨天");
        // cut_points 拼接仍升序；words 按素材坐标拼接；事件改指到存活段。
        assert_eq!(kept.cut_points_s, vec![4.48, 16.0]);
        assert_eq!(kept.words.len(), 2);
        assert!((kept.words[1].at_s - 14.0).abs() < 1e-9);
        assert_eq!(kept.words[1].text, "冰雹");
        assert_eq!(kept.events.len(), 2);
        assert_eq!(kept.events[1].shot, "shot:demo.1");
        assert_eq!(kept.events[1].id, "ev:demo.2.1");
        // focus/quality 取首段的；authorized：首段未标、后段 true → true。
        assert_eq!(kept.focus, Some(0.8));
        assert!(kept.quality.is_some());
        assert_eq!(kept.authorized, Some(true));
        // 标记改指到存活段。
        assert_eq!(idx.marks["mk:demo.2.hail"].shot, "shot:demo.1");
    }

    #[test]
    fn refuses_non_adjacent() {
        let mut idx = sample_index();
        idx.shots.get_mut("shot:demo.2").unwrap().start_s = 14.0;
        let err = merge_shots_index(&mut idx, "shot:demo.1", "shot:demo.2").unwrap_err();
        assert!(matches!(err, MergeError::Refused(_)), "{err:?}");
        assert!(err.message().contains("不相邻"), "{}", err.message());
        assert!(err.message().contains("0.85s"), "{}", err.message());
    }

    #[test]
    fn refuses_different_src() {
        let mut idx = sample_index();
        idx.shots.get_mut("shot:demo.2").unwrap().src = "media/other.mp4".to_string();
        let err = merge_shots_index(&mut idx, "shot:demo.1", "shot:demo.2").unwrap_err();
        assert!(matches!(err, MergeError::Refused(_)), "{err:?}");
        assert!(err.message().contains("不是同一来源"), "{}", err.message());
    }

    #[test]
    fn refuses_overlapping() {
        let mut idx = sample_index();
        idx.shots.get_mut("shot:demo.2").unwrap().start_s = 10.0;
        let err = merge_shots_index(&mut idx, "shot:demo.1", "shot:demo.2").unwrap_err();
        assert!(matches!(err, MergeError::Refused(_)), "{err:?}");
        assert!(err.message().contains("重叠"), "{}", err.message());
    }

    #[test]
    fn refuses_missing_shot() {
        let mut idx = sample_index();
        let err = merge_shots_index(&mut idx, "shot:demo.1", "shot:demo.9").unwrap_err();
        assert!(matches!(err, MergeError::NotFound(_)), "{err:?}");
        assert!(
            err.message().contains("没有 id 为 shot:demo.9"),
            "{}",
            err.message()
        );
    }

    #[test]
    fn refuses_same_shot_twice() {
        let mut idx = sample_index();
        let err = merge_shots_index(&mut idx, "shot:demo.1", "shot:demo.1").unwrap_err();
        assert!(matches!(err, MergeError::Refused(_)), "{err:?}");
        assert!(
            err.message().contains("不能和自己合并"),
            "{}",
            err.message()
        );
    }

    #[test]
    fn refuses_frozen_and_live_slot_refs() {
        let dir = tmp_dir("frozen");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("frozen")).unwrap();
        std::fs::write(
            dir.join("content.yaml"),
            "beats:\n  S1.b1:\n    pause: {after: 1s, flex: 0.5s..2s}\n    visual:\n      - {shot: \"shot:demo.1\", role: a-roll}\n  S2.b1:\n    pause: {after: 1s, flex: 0.5s..2s}\n    visual:\n      - {shot: \"shot:demo.2\", role: b-roll}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("structure.yaml"),
            "sequence: [S1, S2]\nsections:\n  S1:\n    role: opening\n    beats: [S1.b1]\n  S2:\n    role: body\n    beats: [S2.b1]\n",
        )
        .unwrap();
        // 只有 S1 有冻结文件：S1.b1 的槽位是冻结引用，S2.b1 的是普通引用。
        std::fs::write(dir.join("frozen/S1.json"), "{}").unwrap();
        let scan = scan_refs(&dir).unwrap();
        assert_eq!(scan.slots.len(), 2);
        assert!(scan.slots[0].frozen, "{:?}", scan.slots);
        assert_eq!(scan.slots[0].section.as_deref(), Some("S1"));
        assert!(!scan.slots[1].frozen, "{:?}", scan.slots);
        let reasons = blocking_reasons(&scan, &dir, &["shot:demo.1", "shot:demo.2"]);
        assert_eq!(reasons.len(), 2, "{reasons:?}");
        assert!(reasons[0].contains("已被冻结段落 S1"), "{}", reasons[0]);
        assert!(reasons[0].contains("clip unfreeze"), "{}", reasons[0]);
        assert!(reasons[1].contains("仍被 content.yaml"), "{}", reasons[1]);
        assert!(!reasons[1].contains("冻结"), "{}", reasons[1]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn refuses_locked_gen_ref_and_warns_unlocked_candidate() {
        let dir = tmp_dir("locks");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("locks")).unwrap();
        std::fs::write(dir.join("content.yaml"), "beats: {}\n").unwrap();
        std::fs::write(dir.join("structure.yaml"), "sequence: []\nsections: {}\n").unwrap();
        std::fs::write(
            dir.join("locks/generate.lock.json"),
            "{\"entries\": {\"gen:vid.S1.1\": {\"entry_ref\": \"shot:demo.2\"}}, \"format\": 1}",
        )
        .unwrap();
        std::fs::write(
            dir.join("generators.yaml"),
            "format: 1\ngenerators:\n  - id: gen:vid.S2.1\n    kind: video\n    status: library_hit\n    candidate: shot:demo.2\n    lock_ref: null\n  - id: gen:vid.S2.2\n    kind: video\n    status: library_hit\n    candidate: shot:demo.2\n    lock_ref: locks/generate.lock.json#gen:vid.S2.2\nplaceholders: []\n",
        )
        .unwrap();
        let scan = scan_refs(&dir).unwrap();
        assert_eq!(scan.locks.len(), 1);
        assert_eq!(scan.locks[0].gen, "gen:vid.S1.1");
        // 已锁定条目的 candidate 不重复报（锁才是主人）。
        assert_eq!(scan.candidates.len(), 1);
        assert_eq!(scan.candidates[0].gen, "gen:vid.S2.1");
        let reasons = blocking_reasons(&scan, &dir, &["shot:demo.1", "shot:demo.2"]);
        assert_eq!(reasons.len(), 1, "{reasons:?}");
        assert!(reasons[0].contains("generate 锁"), "{}", reasons[0]);
        assert!(reasons[0].contains("gen:vid.S1.1"), "{}", reasons[0]);
        let warnings = candidate_warnings(&scan, "shot:demo.2");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("gen:vid.S2.1"), "{}", warnings[0]);
        // 存活段的候选不受影响。
        assert!(candidate_warnings(&scan, "shot:demo.1").is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prune_vectors_drops_stale_kept_vector_only_when_desc_changed() {
        let mut entries = BTreeMap::new();
        for (id, text) in [
            ("shot:demo.1", "远，门廊，静止，雨天"),
            ("shot:demo.2", "特写，门廊，静止，雨天"),
        ] {
            entries.insert(
                id.to_string(),
                VectorEntry {
                    shot: id.to_string(),
                    desc_hash: desc_hash(text),
                    vec: vec![0.5; EMB_DIM],
                },
            );
        }
        let mut store = VectorStore {
            model: EMB_MODEL_ID.to_string(),
            dim: EMB_DIM,
            entries,
        };
        // 描述变了：两条都删（存活段的旧向量已 stale）。
        let (removed, kept_dropped) = prune_vectors(&mut store, "shot:demo.1", "shot:demo.2", true);
        assert_eq!((removed, kept_dropped), (2, true));
        assert!(store.entries.is_empty());
        // 描述没变：只删被吸掉段的，存活段向量保留（哈希仍对得上）。
        let mut entries = BTreeMap::new();
        entries.insert(
            "shot:demo.1".to_string(),
            VectorEntry {
                shot: "shot:demo.1".to_string(),
                desc_hash: desc_hash("远，门廊，静止，雨天"),
                vec: vec![0.5; EMB_DIM],
            },
        );
        entries.insert(
            "shot:demo.2".to_string(),
            VectorEntry {
                shot: "shot:demo.2".to_string(),
                desc_hash: desc_hash("远，门廊，静止，雨天"),
                vec: vec![0.25; EMB_DIM],
            },
        );
        let mut store = VectorStore {
            model: EMB_MODEL_ID.to_string(),
            dim: EMB_DIM,
            entries,
        };
        let (removed, kept_dropped) =
            prune_vectors(&mut store, "shot:demo.1", "shot:demo.2", false);
        assert_eq!((removed, kept_dropped), (1, false));
        assert_eq!(store.entries.len(), 1);
        assert!(store.entries.contains_key("shot:demo.1"));
    }
}

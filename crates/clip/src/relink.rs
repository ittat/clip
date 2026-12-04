//! 跨工程重找锁引用（D115，U6）：`clip relink <DIR> [--json]`。
//!
//! 口径 (a) 按内容重找：锁记录里附 `src_hash`（+ 视频的 src_in/src_out），
//! 库缺失时按内容重找；唯一命中才重绑（重算 entry_hash、同步改
//! generators.yaml 的 candidate），零命中/多命中/旧锁无 src_hash 都干净
//! 报错、不静默错锁。显式命令，不在 load 时自动改（原则⑦可预测）。
//! 漂移条目（id 还在、哈希变了）不归 relink 管：只报数、不动。
//! `library_version` 保留锁定时的值（审计用：锁是何时对哪个库版本建的）；
//! `src_hash` 重绑前后值相同（它就是匹配键），不改。
//! 幂等：已绑好的条目不动；二次运行无变化时不写任何文件。

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::process::ExitCode;

use core_collab::generate::LockRecord;
use core_model::{ImageId, Media, MusicId, ShotId};
use core_store::{
    entry_hash, load_for_execute, write_edited, write_generate_lock, LibraryEntry, SourceSet,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{EXIT_FORMAT, EXIT_INTERNAL};

/// `locks/generate.lock.json` 的形状：与 execute 侧 `GenerateLockFile` 同款
/// （`{entries, format}` + pretty JSON + 末尾换行；未动条目重写后逐字节不变）。
#[derive(Serialize, Deserialize, Default)]
struct RelinkLockFile {
    #[serde(default)]
    entries: BTreeMap<String, LockRecord>,
    #[serde(default)]
    format: u32,
}

/// 一条锁记录的重找结果（输出用）。
struct RelinkResult {
    id: String,
    kind: String,
    outcome: &'static str,
    reason: String,
}

/// 在当前库里按 id 解析一条锁引用（kind 决定查哪张表）。
fn resolve_current<'a>(media: &'a Media, kind: &str, id: &str) -> Option<LibraryEntry<'a>> {
    match kind {
        "image" => ImageId::parse(id)
            .ok()
            .and_then(|i| media.images.get(&i))
            .map(LibraryEntry::Image),
        "video" => ShotId::parse(id)
            .ok()
            .and_then(|i| media.shots.get(&i))
            .map(LibraryEntry::Video),
        "music" => MusicId::parse(id)
            .ok()
            .and_then(|i| media.music.get(&i))
            .map(LibraryEntry::Music),
        _ => None,
    }
}

/// 按内容重找候选（D115）：同 kind、src 内容哈希相同；视频再用窗口消歧
/// （同一文件多镜头时 src_hash alone 有歧义；窗口未记时只按 src_hash 匹配，
/// 仍由唯一性门把关）。返回全部命中（调用方按 0/1/多处理，不静默挑一个）。
fn find_relink_candidates<'a>(
    media: &'a Media,
    kind: &str,
    src_hash: &str,
    src_in: Option<i64>,
    src_out: Option<i64>,
) -> Vec<(String, LibraryEntry<'a>)> {
    let same_window = |shot: &core_model::Shot| {
        (src_in.is_none_or(|v| v == shot.src_in.0)) && (src_out.is_none_or(|v| v == shot.src_out.0))
    };
    let same_src_hash = |src: &str| media.sources.get(src).is_some_and(|h| h == src_hash);
    match kind {
        "image" => media
            .images
            .iter()
            .filter(|(_, img)| same_src_hash(&img.src))
            .map(|(id, img)| (id.to_string(), LibraryEntry::Image(img)))
            .collect(),
        "video" => media
            .shots
            .iter()
            .filter(|(_, shot)| same_src_hash(&shot.src) && same_window(shot))
            .map(|(id, shot)| (id.to_string(), LibraryEntry::Video(shot)))
            .collect(),
        "music" => media
            .music
            .iter()
            .filter(|(_, m)| same_src_hash(&m.src))
            .map(|(id, m)| (id.to_string(), LibraryEntry::Music(m)))
            .collect(),
        _ => Vec::new(),
    }
}

fn read_lock(dir: &Path) -> Result<RelinkLockFile, String> {
    match fs::read_to_string(dir.join("locks/generate.lock.json")) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("锁文件解析失败：{e}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(RelinkLockFile::default()),
        Err(e) => Err(format!("读锁文件失败：{e}")),
    }
}

fn write_lock_if_changed(dir: &Path, lock: &RelinkLockFile) -> Result<bool, String> {
    let mut text =
        serde_json::to_string_pretty(lock).map_err(|e| format!("锁文件序列化失败：{e}"))?;
    text.push('\n');
    let path = dir.join("locks/generate.lock.json");
    if fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    write_generate_lock(dir, text.as_bytes()).map_err(|e| format!("写锁文件失败：{e}"))?;
    Ok(true)
}

type YamlValue = serde_yaml_ng::Value;
type YamlMapping = serde_yaml_ng::Mapping;

fn yaml_key(key: &str) -> YamlValue {
    YamlValue::String(key.to_string())
}

fn get_str<'a>(m: &'a YamlMapping, key: &str) -> Option<&'a str> {
    m.get(yaml_key(key)).and_then(|v| v.as_str())
}

pub fn relink_cmd(dir: &Path, json_out: bool) -> ExitCode {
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
    let mut lock = match read_lock(dir) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    };
    if lock.entries.is_empty() {
        if json_out {
            println!(
                "{}",
                json!({"status": "ok", "results": [], "note": "没有锁记录"})
            );
        } else {
            println!("没有锁记录");
        }
        return ExitCode::SUCCESS;
    }

    // generators.yaml 只在重绑时才改 candidate（execute 同款写回口径）。
    // 文件存在但解析失败时直接报错：不让锁与 generators 改成两副样子。
    let gen_path = dir.join("generators.yaml");
    let mut gen_original = String::new();
    let mut gen_root: Option<YamlValue> = None;
    if gen_path.exists() {
        gen_original = fs::read_to_string(&gen_path).unwrap_or_default();
        match serde_yaml_ng::from_str(&gen_original) {
            Ok(v) => gen_root = Some(v),
            Err(e) => {
                eprintln!("generators.yaml 解析失败：{e}");
                return ExitCode::from(EXIT_FORMAT);
            }
        }
    }
    let mut gen_changed = false;
    let mut lock_changed = false;
    let mut results: Vec<RelinkResult> = Vec::new();

    for (gen_id, rec) in lock.entries.iter_mut() {
        let kind = rec.kind.clone();
        let Some(entry_ref) = rec.entry_ref.clone() else {
            results.push(RelinkResult {
                id: gen_id.clone(),
                kind,
                outcome: "skipped",
                reason: "output 模式无库引用，不处理".to_string(),
            });
            continue;
        };
        // 引用还在：哈希一致即已绑好；哈希变了是漂移，不归 relink 管。
        if let Some(current) = resolve_current(&p.media, &kind, &entry_ref) {
            if entry_hash(&current, &entry_ref, &p.media) == rec.entry_hash {
                results.push(RelinkResult {
                    id: gen_id.clone(),
                    kind,
                    outcome: "unchanged",
                    reason: format!("引用 {entry_ref} 仍在库里，哈希一致"),
                });
            } else {
                results.push(RelinkResult {
                    id: gen_id.clone(),
                    kind,
                    outcome: "drifted",
                    reason: format!("引用 {entry_ref} 仍在库里但内容变了（漂移），不处理"),
                });
            }
            continue;
        }
        // 引用不在了：按内容重找。
        let Some(src_hash) = rec.src_hash.clone() else {
            results.push(RelinkResult {
                id: gen_id.clone(),
                kind,
                outcome: "no_src_hash",
                reason: "旧锁无 src_hash，无法按内容重找（须人工处理）".to_string(),
            });
            continue;
        };
        let hits = find_relink_candidates(&p.media, &kind, &src_hash, rec.src_in, rec.src_out);
        match hits.len() {
            0 => results.push(RelinkResult {
                id: gen_id.clone(),
                kind,
                outcome: "not_found",
                reason: format!("引用 {entry_ref} 不在库里，按内容也找不到（须人工处理）"),
            }),
            1 => {
                let (new_id, entry) = hits.into_iter().next().unwrap();
                let new_hash = entry_hash(&entry, &new_id, &p.media);
                rec.entry_ref = Some(new_id.clone());
                rec.entry_hash = new_hash;
                lock_changed = true;
                // generators.yaml 的 candidate 同步改新 id（execute 读它解析，
                // 不改则下次 execute 仍按旧 id 找、仍断链）。
                if let Some(root) = gen_root.as_mut() {
                    if let Some(root_map) = root.as_mapping_mut() {
                        if let Some(gens) = root_map
                            .get_mut(yaml_key("generators"))
                            .and_then(|v| v.as_sequence_mut())
                        {
                            for g in gens.iter_mut() {
                                let is_target = g
                                    .as_mapping()
                                    .and_then(|m| get_str(m, "id"))
                                    .is_some_and(|id| id == gen_id);
                                if is_target {
                                    if let Some(m) = g.as_mapping_mut() {
                                        m.insert(
                                            yaml_key("candidate"),
                                            YamlValue::String(new_id.clone()),
                                        );
                                        gen_changed = true;
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
                results.push(RelinkResult {
                    id: gen_id.clone(),
                    kind,
                    outcome: "relinked",
                    reason: format!("{entry_ref} → {new_id}（内容相同，已重绑）"),
                });
            }
            n => results.push(RelinkResult {
                id: gen_id.clone(),
                kind,
                outcome: "ambiguous",
                reason: format!(
                    "引用 {entry_ref} 不在库里，按内容找到 {n} 条（须人工定，不静默错锁）"
                ),
            }),
        }
    }

    if lock_changed {
        if let Err(e) = write_lock_if_changed(dir, &lock) {
            eprintln!("{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    }
    if gen_changed {
        if let Some(root) = gen_root {
            let text = serde_yaml_ng::to_string(&root).unwrap_or_default();
            if text != gen_original {
                if let Err(e) = write_edited(dir, "generators.yaml", &text) {
                    eprintln!("写 generators.yaml 失败：{e}");
                    return ExitCode::from(EXIT_INTERNAL);
                }
            }
        }
    }

    let count = |o: &str| results.iter().filter(|r| r.outcome == o).count();
    let relinked = count("relinked");
    let unchanged = count("unchanged");
    let drifted = count("drifted");
    let not_found = count("not_found");
    let ambiguous = count("ambiguous");
    let no_src_hash = count("no_src_hash");
    let skipped = count("skipped");
    let broken = not_found + ambiguous + no_src_hash;
    if json_out {
        println!(
            "{}",
            json!({
                "status": if broken == 0 { "ok" } else { "partial" },
                "results": results.iter().map(|r| json!({
                    "id": r.id,
                    "kind": r.kind,
                    "result": r.outcome,
                    "reason": r.reason,
                })).collect::<Vec<_>>(),
                "relinked": relinked,
                "unchanged": unchanged,
                "drifted": drifted,
                "not_found": not_found,
                "ambiguous": ambiguous,
                "no_src_hash": no_src_hash,
                "skipped": skipped,
            })
        );
    } else {
        for r in &results {
            println!("{} {}：{}", r.id, r.outcome, r.reason);
        }
        println!(
            "重绑 {relinked} 条，未变 {unchanged} 条，漂移 {drifted} 条，找不到 {not_found} 条，多命中 {ambiguous} 条，无 src_hash {no_src_hash} 条，跳过 {skipped} 条"
        );
    }
    if broken > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_model::tick::Tick;
    use core_model::{Image, Music, Shot};
    use std::collections::BTreeMap;

    /// 造一个最小 Media：两张同内容哈希的图片 + 同文件双镜头 + 一首配乐。
    /// src_hash 全部走 media.sources 表（与真实入库同一口径）。
    fn media_fixture() -> Media {
        let mut m = Media::default();
        m.sources.insert(
            "media/pixabay/factory.jpg".to_string(),
            "hash-factory".to_string(),
        );
        m.sources.insert(
            "media/pixabay/factory2.jpg".to_string(),
            "hash-factory".to_string(),
        );
        m.sources
            .insert("media/pixabay/sea.jpg".to_string(), "hash-sea".to_string());
        m.sources
            .insert("media/b.mp4".to_string(), "hash-b".to_string());
        m.sources
            .insert("media/m1.wav".to_string(), "hash-m1".to_string());
        let img = |src: &str| Image {
            src: src.to_string(),
            desc: BTreeMap::new(),
            w: Some(1920),
            h: Some(1080),
            authorized: Some(true),
        };
        m.images.insert(
            ImageId::parse("img:factory").unwrap(),
            img("media/pixabay/factory.jpg"),
        );
        m.images.insert(
            ImageId::parse("img:factory2").unwrap(),
            img("media/pixabay/factory2.jpg"),
        );
        m.images.insert(
            ImageId::parse("img:sea").unwrap(),
            img("media/pixabay/sea.jpg"),
        );
        let shot = |in_s: i64, out_s: i64| Shot {
            src: "media/b.mp4".to_string(),
            src_in: Tick(in_s * 705_600_000),
            src_out: Tick(out_s * 705_600_000),
            cut_points: vec![],
            focus: None,
            authorized: Some(true),
            desc: BTreeMap::new(),
            quality: None,
            words: vec![],
        };
        m.shots
            .insert(ShotId::parse("shot:B.2").unwrap(), shot(3, 5));
        m.shots
            .insert(ShotId::parse("shot:B.3").unwrap(), shot(12, 18));
        m.music.insert(
            MusicId::parse("M1").unwrap(),
            Music {
                src: "media/m1.wav".to_string(),
                bpm: 120,
                meter: 4,
                first_bar: Tick::ZERO,
                bars: 30,
                beat: Tick::ZERO,
                loudness_lufs: None,
                true_peak_db: None,
            },
        );
        m
    }

    #[test]
    fn relink_candidates_image_unique_hit() {
        // D115：图片按 src_hash 重找；同哈希的两张图都命中（调用方判多命中）。
        let m = media_fixture();
        let hits = find_relink_candidates(&m, "image", "hash-factory", None, None);
        let ids: Vec<String> = hits.iter().map(|(id, _)| id.clone()).collect();
        assert_eq!(ids, vec!["img:factory", "img:factory2"]);
        let hits = find_relink_candidates(&m, "image", "hash-sea", None, None);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, "img:sea");
        assert!(find_relink_candidates(&m, "image", "hash-none", None, None).is_empty());
    }

    #[test]
    fn relink_candidates_video_window_disambiguates() {
        // D115：同文件双镜头时 src_hash alone 有歧义，窗口消歧。
        let m = media_fixture();
        let hits = find_relink_candidates(&m, "video", "hash-b", None, None);
        assert_eq!(hits.len(), 2, "窗口未记时两镜头都命中（多命中门把关）");
        let hits = find_relink_candidates(
            &m,
            "video",
            "hash-b",
            Some(3 * 705_600_000),
            Some(5 * 705_600_000),
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, "shot:B.2");
        let hits = find_relink_candidates(
            &m,
            "video",
            "hash-b",
            Some(12 * 705_600_000),
            Some(18 * 705_600_000),
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, "shot:B.3");
    }

    #[test]
    fn relink_candidates_music_unique_hit() {
        let m = media_fixture();
        let hits = find_relink_candidates(&m, "music", "hash-m1", None, None);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, "M1");
    }

    #[test]
    fn resolve_current_returns_none_for_missing_or_bad_id() {
        let m = media_fixture();
        assert!(resolve_current(&m, "image", "img:gone").is_none());
        assert!(resolve_current(&m, "video", "not-an-id").is_none());
        assert!(resolve_current(&m, "unknown-kind", "img:sea").is_none());
        assert!(resolve_current(&m, "image", "img:sea").is_some());
    }
}

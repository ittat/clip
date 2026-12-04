//! `clip provenance`（D106–D109）：来源元数据的收口命令。
//!
//! - `set`（D107）：轻量修补一行 `provenance`，只改元数据、不重算分析。
//!   实现复用 `merge_provenance`：只重写 `index.yaml` 的 `provenance` 表，
//!   `shots` / `music` / `marks` / `analysis` / `sources` 一字不动。
//!   无 `--risk` flag（D41：`risk` 只由映射推导，禁止手写）；改 `license` /
//!   `source_platform` / `attribution` 后用 `derive_risk` 重算 `risk` 存盘。
//!   `entry_hash` 不变（`provenance` 不参与 `entry_hash` 的输入，见
//!   `core-store/src/entry_hash.rs`），所以 `set` 不触发漂移判定、不动锁。
//! - `backfill`（D108）：回填旧库缺失的 `provenance` 行（与 `clip embed`
//!   同款回填口径）。只补能确定的事实，定不了的留缺行、不编造。
//!
//! 确定性（原则⑦）：写盘走 `merge_provenance` / `write_index`，同一输入
//! 逐字节相同；回填的判定集按 `src` 排序，输出计数与跳过列表顺序确定。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::ExitCode;

use serde_json::json;

use crate::ingest::index::{
    check_license, check_source_platform, derive_risk, merge_provenance, read_existing,
    read_images, write_index, ExistingIndex, IndexImage, Provenance,
};
use crate::ingest::now_iso8601;
use crate::{EXIT_FORMAT, EXIT_INTERNAL};

/// `provenance set` 的改字段集合（全是 `Option`：`None` = 不改该字段）。
#[derive(Clone, Debug, Default)]
pub struct ProvenanceChanges {
    pub license: Option<String>,
    pub source_platform: Option<String>,
    pub author: Option<String>,
    pub source_url: Option<String>,
    pub license_url: Option<String>,
    pub attribution: Option<String>,
}

impl ProvenanceChanges {
    /// 至少改一个字段，否则是空操作。
    pub fn is_empty(&self) -> bool {
        self.license.is_none()
            && self.source_platform.is_none()
            && self.author.is_none()
            && self.source_url.is_none()
            && self.license_url.is_none()
            && self.attribution.is_none()
    }

    /// 本次改的字段名（按 D39 字段顺序，`risk` 不在内：它是推导值）。
    pub fn changed_fields(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.source_url.is_some() {
            out.push("source_url");
        }
        if self.source_platform.is_some() {
            out.push("source_platform");
        }
        if self.author.is_some() {
            out.push("author");
        }
        if self.license.is_some() {
            out.push("license");
        }
        if self.license_url.is_some() {
            out.push("license_url");
        }
        if self.attribution.is_some() {
            out.push("attribution");
        }
        out
    }
}

/// 对一行 `provenance` 应用一次修补（纯函数，不碰磁盘）。
/// - 旧行存在：只改给出的字段，`fetched_at` 保留（D44 首次抓取时间不动）；
/// - 旧行不存在：从空行起步，`fetched_at` 填 `now`；
/// - 改完用 `derive_risk` 重算 `risk` 存盘（D41），`derive_risk` 的 warning
///   （D37：CC BY 缺署名）原样返回。
///
/// 返回 `(新行, 改的字段名, warnings)`。
pub fn apply_provenance_set(
    existing: Option<&Provenance>,
    changes: &ProvenanceChanges,
    now: &str,
) -> Result<(Provenance, Vec<&'static str>, Vec<String>), String> {
    if changes.is_empty() {
        return Err("输入错误：至少指定一个要改的字段（--license / --source-platform / --author / --source-url / --license-url / --attribution）".to_string());
    }
    if let Some(l) = &changes.license {
        check_license(l).map_err(|e| format!("输入错误：{e}"))?;
    }
    if let Some(p) = &changes.source_platform {
        check_source_platform(p).map_err(|e| format!("输入错误：{e}"))?;
    }
    let mut row = existing.cloned().unwrap_or_else(|| Provenance {
        // 新行缺省 license 为 unknown（D45 同款：缺失 = 未记录，按最保守的值补）。
        license: "unknown".to_string(),
        ..Default::default()
    });
    if let Some(v) = &changes.source_url {
        row.source_url = v.clone();
    }
    if let Some(v) = &changes.source_platform {
        row.source_platform = v.clone();
    }
    if let Some(v) = &changes.author {
        row.author = v.clone();
    }
    if let Some(v) = &changes.license {
        row.license = v.clone();
    }
    if let Some(v) = &changes.license_url {
        row.license_url = v.clone();
    }
    if let Some(v) = &changes.attribution {
        row.attribution = v.clone();
    }
    if existing.is_none() {
        row.fetched_at = now.to_string();
    }
    let (risk, warning) = derive_risk(&row.license, &row.source_platform, &row.attribution);
    row.risk = risk;
    let warnings = warning.into_iter().collect();
    Ok((row, changes.changed_fields(), warnings))
}

/// `provenance backfill` 的判定结果（纯函数部分，供单测）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackfillPlan {
    /// 缺行且可判定（在 `media/user_upload/` 下）：补写 `own` / `clean` 行。
    pub backfilled: Vec<String>,
    /// 已有行 `license=unknown` ∧ `source_platform=user_upload`：迁为 `own`。
    pub migrated: Vec<String>,
    /// 已有行且不在迁移集。
    pub reused: usize,
    /// 缺行且判定不了：留缺行，不编造。
    pub skipped: Vec<String>,
}

/// 回填判定（纯函数，不碰磁盘）：判定集由调用方算好（`sources` 的键 ∪
/// `shots` / `music` 的 `src` ∪ `images.yaml` 的 `src`，见 D108）。
pub fn plan_backfill(
    srcs: &BTreeSet<String>,
    provenance: &BTreeMap<String, Provenance>,
) -> BackfillPlan {
    let mut plan = BackfillPlan::default();
    for src in srcs {
        match provenance.get(src) {
            Some(row) => {
                if row.license == "unknown" && row.source_platform == "user_upload" {
                    plan.migrated.push(src.clone());
                } else {
                    plan.reused += 1;
                }
            }
            None => {
                if src.starts_with("media/user_upload/") {
                    plan.backfilled.push(src.clone());
                } else {
                    plan.skipped.push(src.clone());
                }
            }
        }
    }
    plan
}

/// 回填的判定集：索引知道的全部 `src`（D108）。
fn backfill_srcs(idx: &ExistingIndex, images: &BTreeMap<String, IndexImage>) -> BTreeSet<String> {
    let mut srcs: BTreeSet<String> = idx.sources.keys().cloned().collect();
    for shot in idx.shots.values() {
        srcs.insert(shot.src.clone());
    }
    for m in idx.music.values() {
        srcs.insert(m.src.clone());
    }
    for img in images.values() {
        srcs.insert(img.src.clone());
    }
    srcs
}

/// `clip provenance set <DIR> <SRC> [--license …] … [--json]`。
pub fn provenance_set_cmd(
    dir: &Path,
    src: &str,
    changes: &ProvenanceChanges,
    json_out: bool,
) -> ExitCode {
    match provenance_set(dir, src, changes) {
        Ok((row, changed, warnings)) => {
            if json_out {
                println!(
                    "{}",
                    json!({
                        "src": src,
                        "changed": changed,
                        "risk": row.risk,
                        "warnings": warnings,
                    })
                );
            } else {
                println!(
                    "provenance 已更新：{src}（改了 {}；risk={}）",
                    changed.join("、"),
                    row.risk
                );
                for w in &warnings {
                    println!("{w}");
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            if e.starts_with("输入错误：") {
                ExitCode::from(EXIT_FORMAT)
            } else {
                ExitCode::from(EXIT_INTERNAL)
            }
        }
    }
}

fn provenance_set(
    dir: &Path,
    src: &str,
    changes: &ProvenanceChanges,
) -> Result<(Provenance, Vec<&'static str>, Vec<String>), String> {
    let idx = read_existing(dir)?;
    let images = read_images(dir)?;
    let src_known = idx.sources.contains_key(src) || images.values().any(|i| i.src == src);
    if !src_known {
        return Err(format!(
            "输入错误：{src} 不在索引里（sources 表与 images.yaml 均无此 src）"
        ));
    }
    let (row, changed, warnings) =
        apply_provenance_set(idx.provenance.get(src), changes, &now_iso8601())?;
    merge_provenance(dir, src, row.clone())?;
    Ok((row, changed, warnings))
}

/// `clip provenance backfill <DIR> [--json]`。
pub fn provenance_backfill_cmd(dir: &Path, json_out: bool) -> ExitCode {
    match provenance_backfill(dir) {
        Ok((plan, warnings)) => {
            if json_out {
                println!(
                    "{}",
                    json!({
                        "backfilled": plan.backfilled.len(),
                        "migrated": plan.migrated.len(),
                        "reused": plan.reused,
                        "skipped": plan.skipped.len(),
                        "skipped_srcs": plan.skipped,
                        "warnings": warnings,
                    })
                );
            } else {
                println!(
                    "provenance 回填完成：新增 {} 条、迁移 {} 条、复用 {} 条、跳过 {} 条（定不了来源，不编造）",
                    plan.backfilled.len(),
                    plan.migrated.len(),
                    plan.reused,
                    plan.skipped.len()
                );
                for s in &plan.skipped {
                    println!("跳过（缺来源记录，无法判定）：{s}");
                }
                for w in &warnings {
                    println!("{w}");
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            if e.starts_with("输入错误：") {
                ExitCode::from(EXIT_FORMAT)
            } else {
                ExitCode::from(EXIT_INTERNAL)
            }
        }
    }
}

fn provenance_backfill(dir: &Path) -> Result<(BackfillPlan, Vec<String>), String> {
    let mut idx = read_existing(dir)?;
    let images = read_images(dir)?;
    let srcs = backfill_srcs(&idx, &images);
    let plan = plan_backfill(&srcs, &idx.provenance);
    if plan.backfilled.is_empty() && plan.migrated.is_empty() {
        return Ok((plan, Vec::new()));
    }
    for src in &plan.backfilled {
        idx.provenance.insert(
            src.clone(),
            Provenance {
                source_url: String::new(),
                source_platform: "user_upload".to_string(),
                author: String::new(),
                license: "own".to_string(),
                license_url: String::new(),
                attribution: String::new(),
                risk: "clean".to_string(),
                // 抓取时间未知，不伪造（D108：补不上的字段留空）。
                fetched_at: String::new(),
                content_id: None,
                tags: Vec::new(),
            },
        );
    }
    for src in &plan.migrated {
        if let Some(row) = idx.provenance.get_mut(src) {
            row.license = "own".to_string();
            let (risk, _) = derive_risk(&row.license, &row.source_platform, &row.attribution);
            row.risk = risk;
        }
    }
    write_index(
        dir,
        &idx.shots,
        &idx.music,
        &idx.marks,
        &idx.analysis,
        &idx.sources,
        &idx.provenance,
    )?;
    Ok((plan, Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(license: &str, platform: &str, risk: &str) -> Provenance {
        Provenance {
            source_platform: platform.to_string(),
            license: license.to_string(),
            risk: risk.to_string(),
            fetched_at: "2026-12-01T00:00:00+08:00".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn apply_set_rewrites_risk_and_keeps_fetched_at() {
        // D107：改 license 后 risk 重算（cc-by + 署名 → attribution）；
        // 旧行的 fetched_at 保留；只改给出的字段。
        let old = row("unknown", "user_upload", "clean");
        let changes = ProvenanceChanges {
            license: Some("cc-by".to_string()),
            attribution: Some("Someone".to_string()),
            ..Default::default()
        };
        let (new, changed, warnings) =
            apply_provenance_set(Some(&old), &changes, "2026-12-04T00:00:00+08:00").unwrap();
        assert_eq!(new.license, "cc-by");
        assert_eq!(new.attribution, "Someone");
        assert_eq!(new.risk, "attribution");
        assert_eq!(new.fetched_at, "2026-12-01T00:00:00+08:00");
        assert_eq!(new.source_platform, "user_upload");
        assert_eq!(changed, vec!["license", "attribution"]);
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn apply_set_cc_by_without_attribution_demotes_risk_with_warning() {
        // D37：CC BY 缺署名 → risk=unknown + warning，仍写入。
        let old = row("own", "user_upload", "clean");
        let changes = ProvenanceChanges {
            license: Some("cc-by".to_string()),
            ..Default::default()
        };
        let (new, _, warnings) =
            apply_provenance_set(Some(&old), &changes, "2026-12-04T00:00:00+08:00").unwrap();
        assert_eq!(new.risk, "unknown");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("缺 attribution"), "{:?}", warnings);
    }

    #[test]
    fn apply_set_new_row_stamps_fetched_at_and_rejects_empty() {
        // 新行填 now；一个字段都不给 → 输入错误；非法 license → 输入错误。
        let changes = ProvenanceChanges {
            license: Some("pixabay".to_string()),
            ..Default::default()
        };
        let (new, _, _) =
            apply_provenance_set(None, &changes, "2026-12-04T00:00:00+08:00").unwrap();
        assert_eq!(new.license, "pixabay");
        assert_eq!(new.risk, "clean");
        assert_eq!(new.fetched_at, "2026-12-04T00:00:00+08:00");
        assert!(apply_provenance_set(None, &ProvenanceChanges::default(), "x").is_err());
        let bad = ProvenanceChanges {
            license: Some("mit".to_string()),
            ..Default::default()
        };
        assert!(apply_provenance_set(None, &bad, "x").is_err());
    }

    #[test]
    fn plan_backfill_splits_four_buckets() {
        // D108：user_upload 下缺行 → backfilled；其他缺行 → skipped；
        // unknown+user_upload 旧行 → migrated；其余已有行 → reused。
        let srcs: BTreeSet<String> = [
            "media/user_upload/a.mp4",
            "media/pixabay/b.mp4",
            "media/user_upload/c.mp4",
            "media/x/d.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let mut prov = BTreeMap::new();
        prov.insert(
            "media/user_upload/c.mp4".to_string(),
            row("unknown", "user_upload", "clean"),
        );
        prov.insert(
            "media/x/d.mp4".to_string(),
            row("pixabay", "pixabay", "clean"),
        );
        let plan = plan_backfill(&srcs, &prov);
        assert_eq!(plan.backfilled, vec!["media/user_upload/a.mp4"]);
        assert_eq!(plan.migrated, vec!["media/user_upload/c.mp4"]);
        assert_eq!(plan.reused, 1);
        assert_eq!(plan.skipped, vec!["media/pixabay/b.mp4"]);
    }

    #[test]
    fn plan_backfill_covers_image_srcs() {
        // D108：images.yaml 的 src 同样纳入判定集（图片的 provenance 也在 index.yaml）。
        let srcs: BTreeSet<String> = ["media/user_upload/sea.jpg"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let plan = plan_backfill(&srcs, &BTreeMap::new());
        assert_eq!(plan.backfilled, vec!["media/user_upload/sea.jpg"]);
        assert!(plan.skipped.is_empty());
    }
}

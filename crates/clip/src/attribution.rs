//! 导出署名清单（D116，U16）：`clip export` / `clip export --mp4` 在写产物
//! 的同时，在同目录写 `build/attribution.txt`（`--out` 改路径时跟产物走）。
//!
//! 口径：按编译出的时间线里**实际用到**的 src（片段的 `src` 字段去重排序）
//! 对 provenance 表拼清单；clean 素材不列、attribution 素材必列、unknown
//! 素材（缺行也算 unknown，D31）标“来源不明，需人工复核”。`gen/` 下的
//! 合成产物（TTS 音频等）是本工程自己产的、没有外部来源，不进清单。
//! 清单与本次导出是同一次编译结果（D123：OTIO 与 --mp4 共用同一份清单，
//! 内容不变时不重写），Web 经 `GET /api/export/attribution.txt` 发同一份
//! 清单（D128：复用本模块的 `build_attribution`，与 `/api/export` 各归其主）。

use std::collections::{BTreeMap, BTreeSet};

use core_model::Provenance;
use serde_json::Value;

/// 从编译出的时间线里提实际用到的 src（各 track 片段的 `src` 字段，去重）。
pub fn used_srcs(timeline: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Some(tracks) = timeline.get("tracks").and_then(|t| t.as_object()) {
        for clips in tracks.values() {
            if let Some(clips) = clips.as_array() {
                for clip in clips {
                    if let Some(src) = clip.get("src").and_then(|s| s.as_str()) {
                        if !src.is_empty() {
                            out.insert(src.to_string());
                        }
                    }
                }
            }
        }
    }
    out
}

/// 按实际用到的 src 与 provenance 表拼署名清单文本（确定性：按 src 排序）。
/// 返回（清单文本，attribution 条数，来源不明条数）。
pub fn build_attribution(
    srcs: &BTreeSet<String>,
    provenance: &BTreeMap<String, Provenance>,
) -> (String, usize, usize) {
    let mut lines: Vec<String> = Vec::new();
    let mut attribution_count = 0;
    let mut unknown_count = 0;
    for src in srcs {
        // gen/ 是本工程合成产物（TTS 音频等），没有外部来源，不进清单。
        if src.starts_with("gen/") {
            continue;
        }
        match provenance.get(src) {
            Some(prov) if prov.risk == "clean" => {}
            Some(prov) if prov.risk == "attribution" => {
                attribution_count += 1;
                lines.push(format!(
                    "{src} | {} | {} | {}",
                    prov.attribution, prov.license, prov.source_url
                ));
            }
            Some(prov) => {
                unknown_count += 1;
                lines.push(format!(
                    "{src} | 来源不明，需人工复核 | {} | {}",
                    if prov.license.is_empty() {
                        "未知"
                    } else {
                        &prov.license
                    },
                    if prov.source_url.is_empty() {
                        "未登记"
                    } else {
                        &prov.source_url
                    }
                ));
            }
            None => {
                // 缺行 = unknown（D31）：不编造来源，如实标来源不明。
                unknown_count += 1;
                lines.push(format!("{src} | 来源不明，需人工复核 | 未知 | 未登记"));
            }
        }
    }
    let mut text = String::from(
        "# 署名清单：与本次导出同一次编译结果对应（clip export / export --mp4 自动生成，勿手改）\n# clean 素材不列；attribution 素材必列；unknown 素材标“来源不明，需人工复核”\n",
    );
    text.push_str(&format!(
        "# 共 {} 条（attribution {attribution_count} 条，来源不明 {unknown_count} 条）\n",
        lines.len()
    ));
    for line in lines {
        text.push_str(&line);
        text.push('\n');
    }
    (text, attribution_count, unknown_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prov(risk: &str, attribution: &str, license: &str, url: &str) -> Provenance {
        Provenance {
            source_url: url.to_string(),
            source_platform: "pixabay".to_string(),
            author: "Someone".to_string(),
            license: license.to_string(),
            license_url: String::new(),
            attribution: attribution.to_string(),
            risk: risk.to_string(),
            fetched_at: String::new(),
            content_id: None,
            tags: vec![],
        }
    }

    #[test]
    fn used_srcs_collects_clip_srcs_deduped() {
        let timeline = serde_json::json!({
            "tracks": {
                "V1": [{"src": "media/a.mp4"}, {"src": "media/b.mp4"}, {"src": "media/a.mp4"}],
                "A1": [{"src": "media/m1.wav"}],
                "V2": [{"id": "x"}]
            }
        });
        let srcs = used_srcs(&timeline);
        assert_eq!(
            srcs.into_iter().collect::<Vec<_>>(),
            vec!["media/a.mp4", "media/b.mp4", "media/m1.wav"]
        );
    }

    #[test]
    fn build_attribution_lists_attribution_and_unknown_not_clean() {
        // D116：clean 不列、attribution 必列、unknown 标来源不明、缺行按 unknown、
        // gen/ 合成产物不进清单。
        let srcs: BTreeSet<String> = [
            "media/a.mp4",
            "media/m1.wav",
            "media/b.mp4",
            "media/c.mp4",
            "gen/n_S1.1.wav",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let mut provenance = BTreeMap::new();
        provenance.insert(
            "media/a.mp4".to_string(),
            prov("clean", "", "pixabay", "https://pixabay.com/videos/a"),
        );
        provenance.insert(
            "media/m1.wav".to_string(),
            prov(
                "attribution",
                "Kevin MacLeod (incompetech.com)",
                "CC-BY 4.0",
                "https://incompetech.com/music/m1",
            ),
        );
        provenance.insert(
            "media/b.mp4".to_string(),
            prov("unknown", "", "pixabay", "https://pixabay.com/videos/b"),
        );
        let (text, attribution_count, unknown_count) = build_attribution(&srcs, &provenance);
        assert_eq!(attribution_count, 1);
        assert_eq!(unknown_count, 2, "unknown 行 + 缺行（c.mp4）");
        assert!(!text.contains("media/a.mp4"), "clean 不列：{text}");
        assert!(!text.contains("gen/n_S1.1.wav"), "合成产物不进清单：{text}");
        assert!(
            text.contains(
                "media/m1.wav | Kevin MacLeod (incompetech.com) | CC-BY 4.0 | https://incompetech.com/music/m1"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "media/b.mp4 | 来源不明，需人工复核 | pixabay | https://pixabay.com/videos/b"
            ),
            "{text}"
        );
        assert!(
            text.contains("media/c.mp4 | 来源不明，需人工复核 | 未知 | 未登记"),
            "{text}"
        );
        assert!(
            text.contains("# 共 3 条（attribution 1 条，来源不明 2 条）"),
            "{text}"
        );
    }
}

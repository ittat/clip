//! `timeline.json` → OpenTimelineIO（`.otio`）导出。
//!
//! 编码约定（按 OTIO 官方文档、CMX3600 适配器的做法，以及 otio 0.18.1
//! 自身写出的 JSON 形状逐项核对过）：
//! - 轨道顺序 V1、V2、A1、A2（Stack 里从下到上）；轨道上的空段用 `Gap` 补齐，
//!   每条轨道总长 = 全片时长。
//! - 片段的 `source_range.start` = `src_in`（媒体入点），`duration` =
//!   `rec_out - rec_in`（时间线时长）；变速用 `LinearTimeWarp`，
//!   `time_scalar = speed_ppm / 1_000_000`（2.0 = 两倍速、占一半时间，
//!   0.5 = 一半速、占两倍时间）。按 OTIO 文档原话：调 `time_scalar`
//!   不改片段的 duration，只改片段内媒体的播放速度——所以 duration
//!   本来就是时间线时长，不用再除一次。
//! - 媒体引用只写 `target_url`；`available_range` 不写（不知道整段媒体的
//!   全长，不编造），OTIO 允许为空，读端按整段媒体理解。
//! - `origin` 反向指针与补丁/属性进片段 `metadata`，round-trip 可核对。
//! - 时间用 25fps 的 `RationalTime`（value 允许小数，非整帧的入点不丢精度）。

// OTIO 的时间值本身就是浮点（RationalTime.value: f64），这里的浮点运算是格式所需。
#![allow(clippy::float_arithmetic)]

use core_model::FLICKS_PER_SECOND;
use core_solver::UNIT_SPEED;
use serde_json::{json, Value};

use crate::CompileError;

/// 默认导出路径：`build/export.otio`。
pub const EXPORT: &str = "build/export.otio";

/// 轨道顺序与类型：Stack 里从下到上，V1 在最下、V2 叠在它上面。
const TRACKS: [(&str, &str); 4] = [
    ("V1", "Video"),
    ("V2", "Video"),
    ("A1", "Audio"),
    ("A2", "Audio"),
];

/// 把 `timeline.json` 转成 OTIO 的 `Timeline` JSON。`name` 是时间线名（工程目录名）。
pub fn to_otio(timeline: &Value, name: &str) -> Result<Value, CompileError> {
    let fps = timeline
        .get("fps")
        .and_then(|f| {
            let num = f.get("num")?.as_i64()?;
            let den = f.get("den")?.as_i64()?;
            if den == 0 {
                None
            } else {
                Some(num as f64 / den as f64)
            }
        })
        .ok_or_else(|| CompileError::Internal("timeline.json 缺少 fps".to_string()))?;
    let duration = timeline
        .get("duration")
        .and_then(Value::as_i64)
        .ok_or_else(|| CompileError::Internal("timeline.json 缺少 duration".to_string()))?;
    let solver = timeline
        .get("solver")
        .and_then(Value::as_str)
        .unwrap_or("zone-6");
    let tracks = timeline.get("tracks").cloned().unwrap_or(Value::Null);

    let mut children = Vec::new();
    for (tname, kind) in TRACKS {
        children.push(track_json(&tracks, tname, kind, duration, fps));
    }
    Ok(json!({
        "OTIO_SCHEMA": "Timeline.1",
        "metadata": {"generator": "clip", "solver": solver},
        "name": name,
        "global_start_time": null,
        "tracks": {
            "OTIO_SCHEMA": "Stack.1",
            "metadata": {},
            "name": "tracks",
            "source_range": null,
            "effects": [],
            "markers": [],
            "enabled": true,
            "color": null,
            "children": children,
        },
    }))
}

/// 转成可直接落盘的 `.otio` 文件内容（pretty JSON，键按字母序，确定性输出）。
pub fn export_bytes(timeline: &Value, name: &str) -> Result<Vec<u8>, CompileError> {
    let v = to_otio(timeline, name)?;
    serde_json::to_string_pretty(&v)
        .map(|s| s.into_bytes())
        .map_err(|e| CompileError::Internal(e.to_string()))
}

/// 一条轨道：按 `rec_in` 排序，空段补 `Gap`，总长补齐到全片时长。
fn track_json(tracks: &Value, name: &str, kind: &str, duration: i64, fps: f64) -> Value {
    let mut clips: Vec<&Value> = tracks
        .get(name)
        .and_then(Value::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    // 拼装器本应按 rec_in 排好序；这里再排一次，导出不依赖上游顺序。
    clips.sort_by_key(|c| c.get("rec_in").and_then(Value::as_i64).unwrap_or(0));

    let mut children = Vec::new();
    let mut cursor = 0i64;
    for c in clips {
        let rec_in = c.get("rec_in").and_then(Value::as_i64).unwrap_or(0);
        let rec_out = c.get("rec_out").and_then(Value::as_i64).unwrap_or(0);
        if rec_out <= rec_in {
            continue; // 零时长片段不上时间线
        }
        if rec_in > cursor {
            children.push(gap_json(rec_in - cursor, fps));
        }
        children.push(clip_json(c, fps));
        cursor = cursor.max(rec_out);
    }
    if cursor < duration {
        children.push(gap_json(duration - cursor, fps));
    }
    json!({
        "OTIO_SCHEMA": "Track.1",
        "metadata": {},
        "name": name,
        "source_range": null,
        "effects": [],
        "markers": [],
        "enabled": true,
        "color": null,
        "children": children,
        "kind": kind,
    })
}

fn clip_json(c: &Value, fps: f64) -> Value {
    let rec_in = c.get("rec_in").and_then(Value::as_i64).unwrap_or(0);
    let rec_out = c.get("rec_out").and_then(Value::as_i64).unwrap_or(0);
    let src_in = c.get("src_in").and_then(Value::as_i64).unwrap_or(0);
    let speed_ppm = c
        .get("speed_ppm")
        .and_then(Value::as_i64)
        .unwrap_or(UNIT_SPEED);
    let id = c.get("id").and_then(Value::as_str).unwrap_or("");
    let src = c.get("src").and_then(Value::as_str).unwrap_or("");

    let mut meta = serde_json::Map::new();
    if let Some(origin) = c.get("origin") {
        meta.insert("origin".to_string(), origin.clone());
    }
    meta.insert("speed_ppm".to_string(), json!(speed_ppm));
    if let Some(patches) = c.get("patches") {
        meta.insert("patches".to_string(), patches.clone());
    }
    if let Some(attrs) = c.get("attrs") {
        meta.insert("attrs".to_string(), attrs.clone());
    }

    let mut effects = Vec::new();
    if speed_ppm != UNIT_SPEED {
        effects.push(json!({
            "OTIO_SCHEMA": "LinearTimeWarp.1",
            "metadata": {},
            "name": "Time Warp",
            "effect_name": "LinearTimeWarp",
            "enabled": true,
            "time_scalar": speed_ppm as f64 / UNIT_SPEED as f64,
        }));
    }
    json!({
        "OTIO_SCHEMA": "Clip.2",
        "metadata": meta,
        "name": id,
        "source_range": time_range_json(src_in, rec_out - rec_in, fps),
        "effects": effects,
        "markers": [],
        "enabled": true,
        "color": null,
        "media_references": {
            "DEFAULT_MEDIA": {
                "OTIO_SCHEMA": "ExternalReference.1",
                "metadata": {},
                "name": "",
                "available_range": null,
                "available_image_bounds": null,
                "target_url": src,
            },
        },
        "active_media_reference_key": "DEFAULT_MEDIA",
    })
}

fn gap_json(dur_flicks: i64, fps: f64) -> Value {
    json!({
        "OTIO_SCHEMA": "Gap.1",
        "metadata": {},
        "name": "",
        "source_range": time_range_json(0, dur_flicks, fps),
        "effects": [],
        "markers": [],
        "enabled": true,
        "color": null,
    })
}

fn time_range_json(start_flicks: i64, dur_flicks: i64, fps: f64) -> Value {
    json!({
        "OTIO_SCHEMA": "TimeRange.1",
        "duration": rational_json(dur_flicks, fps),
        "start_time": rational_json(start_flicks, fps),
    })
}

fn rational_json(flicks: i64, fps: f64) -> Value {
    json!({
        "OTIO_SCHEMA": "RationalTime.1",
        "rate": fps,
        "value": flicks as f64 * fps / FLICKS_PER_SECOND as f64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两轨三片段：V1 前后各一段、中间留空；V2 一段变速片段。
    fn sample_timeline() -> Value {
        json!({
            "duration": 7056000000i64,
            "fps": {"num": 25, "den": 1},
            "solver": "zone-6",
            "tracks": {
                "V1": [
                    {"id": "S1.b1/visual[0]", "origin": "S1.b1", "rec_in": 0,
                     "rec_out": 1975680000i64, "speed_ppm": 1000000,
                     "src": "media/a.mp4", "src_in": 0, "src_out": 1975680000i64},
                    {"id": "S2.b1/visual[0]", "origin": "S2.b1", "rec_in": 3528000000i64,
                     "rec_out": 7056000000i64, "speed_ppm": 1000000,
                     "src": "media/a.mp4", "src_in": 14112000000i64, "src_out": 17640000000i64},
                ],
                "V2": [
                    {"id": "S2.b1/visual[1]", "origin": "S2.b1", "rec_in": 4092480000i64,
                     "rec_out": 4798080000i64, "speed_ppm": 946970,
                     "src": "media/b.mp4", "src_in": 3212618181i64, "src_out": 3880800000i64,
                     "patches": ["ov1", "ov2"], "attrs": {"exposure": "+0.3"}},
                ],
            },
        })
    }

    fn track_of<'a>(v: &'a Value, name: &str) -> &'a Value {
        v["tracks"]["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap()
    }

    #[test]
    fn track_order_and_gaps() {
        let v = to_otio(&sample_timeline(), "demo").unwrap();
        assert_eq!(v["OTIO_SCHEMA"], "Timeline.1");
        let names: Vec<&str> = v["tracks"]["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["V1", "V2", "A1", "A2"]);
        // V1：片段 + 空隙（2.8s→5.0s）+ 片段，尾部正好到 10s，无尾空隙
        let v1 = track_of(&v, "V1");
        let kinds: Vec<&str> = v1["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["OTIO_SCHEMA"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["Clip.2", "Gap.1", "Clip.2"]);
        let gap = &v1["children"][1]["source_range"]["duration"];
        assert_eq!(gap["value"], 55.0); // 2.2s × 25fps
                                        // V2：前导空隙 5.8s + 变速片段 + 尾空隙 3.2s
        let v2 = track_of(&v, "V2");
        assert_eq!(v2["children"][0]["OTIO_SCHEMA"], "Gap.1");
        assert_eq!(
            v2["children"][0]["source_range"]["duration"]["value"],
            145.0
        );
        assert_eq!(v2["children"][2]["source_range"]["duration"]["value"], 80.0);
        // A1/A2 空轨：整段一个 Gap
        for t in ["A1", "A2"] {
            let tr = track_of(&v, t);
            assert_eq!(tr["children"].as_array().unwrap().len(), 1);
            assert_eq!(tr["children"][0]["OTIO_SCHEMA"], "Gap.1");
            assert_eq!(
                tr["children"][0]["source_range"]["duration"]["value"],
                250.0
            );
        }
    }

    #[test]
    fn warp_and_source_range() {
        let v = to_otio(&sample_timeline(), "demo").unwrap();
        let clip = &track_of(&v, "V2")["children"][1];
        assert_eq!(clip["name"], "S2.b1/visual[1]");
        // source_range：起点是媒体入点（非整帧，保留小数），时长是时间线时长 1.0s
        let sr = &clip["source_range"];
        let expect_start = 3_212_618_181f64 * 25.0 / 705_600_000.0;
        assert!((sr["start_time"]["value"].as_f64().unwrap() - expect_start).abs() < 1e-9);
        assert_eq!(sr["duration"]["value"], 25.0);
        // 变速：time_scalar = 946970 / 1e6
        let warp = &clip["effects"][0];
        assert_eq!(warp["OTIO_SCHEMA"], "LinearTimeWarp.1");
        assert!((warp["time_scalar"].as_f64().unwrap() - 0.94697).abs() < 1e-9);
        // origin 与补丁/属性进 metadata；媒体引用是 Clip.2 的 media_references
        assert_eq!(clip["metadata"]["origin"], "S2.b1");
        assert_eq!(clip["metadata"]["patches"], json!(["ov1", "ov2"]));
        assert_eq!(clip["metadata"]["attrs"], json!({"exposure": "+0.3"}));
        assert_eq!(
            clip["media_references"]["DEFAULT_MEDIA"]["target_url"],
            "media/b.mp4"
        );
        assert_eq!(clip["active_media_reference_key"], "DEFAULT_MEDIA");
        // 等速片段没有 effects
        let plain = &track_of(&v, "V1")["children"][0];
        assert_eq!(plain["effects"].as_array().unwrap().len(), 0);
        assert_eq!(plain["metadata"]["speed_ppm"], 1000000);
    }

    #[test]
    fn missing_fps_is_internal_error() {
        let bad = json!({"duration": 100});
        assert!(to_otio(&bad, "x").is_err());
    }
}

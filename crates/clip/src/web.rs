//! 脚本视图 + 简化时间线（阶段 2 M1/M2）+ 大纲视图（阶段 3 M1）：Web 服务，挂 localhost。
//!
//! 只有标准库：`TcpListener` + 每连接一个线程；请求用一把锁串行化，
//! 避免两个改动同时写工程。改动全部走变更集（`change::store_propose` /
//! `store_commit`，作者 `human`），和 CLI / MCP 同一套逻辑。
//!
//! 路由：
//! - `GET /`：大纲 + 脚本视图 + 时间线页面
//! - `GET /api/project`：段落、节拍、旁白、时长、状态、冲突、时间线轨道、补丁、
//!   占位卡（D117：placeholders 表 + 各条的 slot）
//!   （旁白带 `audio_url`：锁文件 hash 不是 stub 且 `gen/` 里真有文件时为
//!   `/gen/<文件>`，否则为 `null`，供 A1 音频预览判断“未合成”）
//! - `GET /gen/<文件>`：直出 `<工程>/gen/` 里的 wav（旁白重合成产物），
//!   供浏览器播 A1；只认纯文件名 + `.wav` 后缀，`..`、斜杠、不存在的文件一律 404
//! - `GET /media/<path>`：直出 `<工程>/media/` 或 `<工程>/gen/` 里的原文件
//!   （视频/图片/音频），供浏览器播档 A 视频预览（阶段 7 B-A1）；支持单段
//!   Range（206 + Content-Range），越界 416；`..`、其他顶层目录、未知扩展名、
//!   不存在的文件一律 404
//! - `POST /api/retext`：`{"id": "n:S2.2", "text": "新句子"}` 改旁白文本
//! - `POST /api/remove`：`{"id": "n:S2.2"}` 删句子（删掉用它的节拍；含 must 词的不能删）
//! - `POST /api/set-pause`：`{"beat": "S2.b1", "value_cs": 60}` 改节拍后的停顿
//!   （只能在该节拍的 flex 区间里，超出就拒绝；节拍时长由内容决定，不能拖）
//! - `POST /api/set-budget`：`{"section": "S2", "value_cs": 900}` 声明段落预算；
//!   `value_cs` 为 `null` 时清除声明、恢复推导值
//! - `POST /api/anchor`：`{"patch": "ov2", "at": "n:S2.1.w5", "offset": "+2f"}` 改补丁主锚点
//! - `POST /api/trim`：`{"clip": "S2.b1/visual[1]", "edge": "in", "rec_cs": 600}` 修整画面片段的入点/出点
//!   （阶段 4 M2：新边在时间线上的位置 → 素材内偏移 → `{cut: in}` / `{cut: out}` 补丁进 overrides.yaml；
//!   同槽位同边已有修整补丁时改它的锚点，不新建；冻结段会被拒；修整点必须在片段内部）
//! - `GET /api/project` 另给时间线：片段带 `src_in_cs` / `src_len_cs`（修整与吸附的素材窗口），
//!   顶层带 `bars`（小节线：`{cue, start_cs, bar_cs, count}`，供拖停顿吸附）
//! - `POST /api/move`：`{"section": "S2", "after": "S1"}` 把段落移到 S1 后面；
//!   `after` 为 `null` 或缺失时移到最前（改 `structure.yaml` 的 `sequence`）
//! - `POST /api/media`：`{"q": "主持人"}` 按镜头 ID 与 desc 字段子串检索镜头
//!   （`q` 为空或缺失时列出全部；没有语义向量，不做语义匹配）
//! - `POST /api/candidates`：`{"slot": "S2.b1.visual[1]"}` 列可替换候选（top 5，
//!   复用 core-collab 的 `query`：长度 → 角色 → 重复 → 描述相同项数 → ID）
//! - `POST /api/swap`：`{"target": "S2.b2.visual[0]", "shot": "shot:B.2"}` 换镜头
//!   （走 `Op::Swap` 变更集；冻结段、不存在的镜头都会被拒）
//! - `POST /api/freeze` / `POST /api/unfreeze`：`{"section": "S2"}` 冻结 / 解冻段落
//! - `POST /api/resynth`：`{"id": "n:S2.2"}` 只重合成这句，`id` 缺失时全部重合成
//!   （调 MiMo 真合成、写锁文件、去“估算”标签；走变更集，作者是人，和 CLI `clip resynth` 一样）
//! - `GET /api/inbox`：人的待办——待决队列（选项已试算）、等人审阅的 AI 变更集、AI 的提问
//! - `POST /api/answer`：`{"item": "q:intent_over", "option": "A"}` 以人的身份试改（只建提案，
//!   返回影响摘要，不生效）；`POST /api/commit`：`{"id": "cs:…"}` 确认后提交
//! - `POST /api/review`：`{"id": "cs:…", "action": "accept" | "reject"}` 审阅 AI 的变更集
//! - `POST /api/question/close`：`{"id": "q:ask:…"}` 关掉一个已处理的 AI 提问
//! - `GET /api/export`：下载通用 OTIO（`.otio`，附件 `export.otio`）
//! - `GET /api/export/attribution.txt`：下载署名清单（附件 `attribution.txt`，
//!   D128：与 CLI `clip export` 同一份清单，复用 `attribution::build_attribution`；
//!   与 `/api/export` 各归其主，OTIO 端点保持原样）
//!   （直接写 `frozen/<段落>.json`，和 CLI `clip freeze` 一样，记一条直接变更集）
//! - `POST /api/render`：渲染成片 mp4（阶段 7 档 B，异步：202 + job id；同一工程
//!   同时只跑一个，第二个 409 busy；D27 gate 阻塞 409）
//! - `GET /api/render`：最新渲染任务；`GET /api/render/<id>`：查任务状态
//!   （queued/running/done/failed + 进度 % + 错误信息）；`POST /api/render/<id>/cancel`：
//!   取消渲染；`GET /api/render/<id>/file`：下载 `build/export.mp4`
//!   （只认这一个固定文件）
//!
//! 时长一律用整数厘秒（`cs`），不出现浮点数。旁白时长取自 TTS 锁文件，
//! 是估算值（未重合成），界面上标出来；`words_estimated` 表示词时间是估算
//! （总长是真实合成的，只有词边界是按字数等比估算）。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use core_collab::read::{media_list, query};
use core_collab::Reject;
use core_compile::{compile, freeze, REPORT, TIMELINE};
use core_model::{format_duration, Anchor, Fit, MusicId, Role, Tick, FLICKS_PER_SECOND};
use core_store::{load, remove_source, write_source, SourceSet};
use serde_json::{json, Value};

use crate::change::{
    impact_text, io_err, pending_list, read_src_r, record_direct, resynth_as_human, rj,
    store_commit, store_propose, store_review,
};
use crate::EXIT_INTERNAL;

const PAGE: &str = include_str!("web_ui.html");
const MAX_BODY: usize = 1_048_576;

/// flicks → 厘秒，四舍五入到 0.01s。
fn cs(flicks: i64) -> i64 {
    (flicks * 100 + FLICKS_PER_SECOND / 2) / FLICKS_PER_SECOND
}

/// 锚点的标准写法（和 `Anchor::parse` 接受的输入一致）。
fn anchor_str(a: &Anchor) -> String {
    match a {
        Anchor::Word(w) => w.to_string(),
        Anchor::Event(e) => e.to_string(),
        Anchor::Bar(b) => format!("bar:{}.{}.b{}", b.music.as_str(), b.bar, b.beat),
        Anchor::Mark(m) => m.to_string(),
        Anchor::Offset(s, off) => {
            let d = format_duration(*off);
            if off.0 >= 0 {
                format!("{s}@+{d}")
            } else {
                format!("{s}@{d}")
            }
        }
    }
}

fn patch_str(p: &core_model::Patch) -> String {
    match p {
        core_model::Patch::CutIn => "裁头".to_string(),
        core_model::Patch::CutOut => "裁尾".to_string(),
        core_model::Patch::Attrs(m) => m
            .iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join("、"),
    }
}

fn err_json(r: &Reject) -> Value {
    r.to_json()
}

/// 工程当前状态：段落、节拍、旁白、时长、状态、冲突。
/// 旁白 → 可播音频的 URL（阶段 4 M3）。读锁文件原文的 hash 与 audio 字段：
/// hash 为 `stub-unverified`（占位）或 `gen/` 里没这个文件时都不算有音频。
/// 锁文件缺失、解析失败时返回空表（当作全部未合成，不让整个 project 失败）。
fn tts_audio_urls(dir: &Path, src: &SourceSet) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let Some(lock) = src.get("locks/tts.lock.json") else {
        return out;
    };
    let Ok(v) = serde_json::from_str::<Value>(lock) else {
        return out;
    };
    let Some(entries) = v["entries"].as_object() else {
        return out;
    };
    for (id, e) in entries {
        let audio = e["audio"].as_str().unwrap_or("");
        let hash = e["hash"].as_str().unwrap_or("");
        if audio.is_empty() || hash == "stub-unverified" {
            continue;
        }
        if !dir.join(audio).is_file() {
            continue;
        }
        out.insert(id.clone(), format!("/{audio}"));
    }
    out
}

fn project_json(dir: &Path) -> Result<Value, Reject> {
    let src = read_src_r(dir)?;
    let p = load(&src).map_err(|e| io_err(format!("工程无效：{e}")))?;
    // 旁白有没有可播的真音频（阶段 4 M3）：锁文件 hash 不是 stub 且 gen/ 里
    // 真有这个文件，两个条件缺一不可——hash 是真的但文件被删了，浏览器也播
    // 不出来；文件在但 hash 还是 stub，说明没经过重合成，播出来也是占位。
    let audio_urls = tts_audio_urls(dir, &src);
    let out = compile(&src).map_err(|e| io_err(format!("编译失败：{e}")))?;
    let report: Value = out
        .files
        .get(REPORT)
        .and_then(|b| serde_json::from_slice(b).ok())
        .ok_or_else(|| io_err("编译没有产出求解报告"))?;
    let must = |id: &str| p.intent.must.iter().any(|r| r.narration.as_str() == id);
    // 文本改过、时长为估算值的旁白（报告里标为待重合成）
    let estimated: std::collections::BTreeSet<&str> = report["tts_resynth_needed"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|x| x["estimated"].as_bool().unwrap_or(false))
        .filter_map(|x| x["narration"].as_str())
        .collect();
    // 只换了声音包、文本没动的旁白：报告标不出（编译层看不到声音包），
    // 用锁指纹与当前声音包比对（resynth 管指纹，见 voice_changed_narrations）。
    let voice_changed = crate::resynth::voice_changed_narrations(dir);
    let mut sections = Vec::new();
    for sid in &p.sequence {
        let sec = &p.sections[sid];
        let rs = &report["sections"][sid.as_str()];
        let mut beats = Vec::new();
        let mut start = rs["start"].as_i64().unwrap_or(0);
        for bid in &sec.beats {
            let beat = &p.beats[bid];
            let rb = &report["beats"][bid.as_str()];
            let narration = beat.voice.as_ref().map(|v| {
                let n = &p.narration[&v.narration];
                json!({
                    "id": v.narration.as_str(),
                    "text": n.text,
                    "voice": n.voice,
                    "must": must(v.narration.as_str()),
                    "dur_cs": cs(rb["voice"]["len"].as_i64().unwrap_or(0)),
                    "natural_cs": cs(rb["voice"]["natural"].as_i64().unwrap_or(0)),
                    "estimated": estimated.contains(v.narration.as_str()),
                    // 只换了声音包、文本没动：锁里的音频是旧声音录的，须重合成
                    "voice_changed": voice_changed.contains(v.narration.as_str()),
                    // 有没有可播的真音频：有则给 /gen/ 链接，无则 null（界面标“未合成”）
                    "audio_url": audio_urls.get(v.narration.as_str()),
                    // 词时间是否估算：直接读锁文件条目，不走报告
                    "words_estimated": p
                        .tts
                        .get(&v.narration)
                        .map(|t| t.words_estimated)
                        .unwrap_or(false),
                })
            });
            // 画面槽位：报告里的时长 + 模型里的当前镜头、角色、fit。
            let visuals: Vec<Value> = beat
                .visual
                .iter()
                .enumerate()
                .map(|(i, vis)| {
                    let rv = rb["visuals"].get(i);
                    let num = |k: &str| rv.and_then(|v| v[k].as_i64()).unwrap_or(0);
                    let txt = |k: &str| rv.and_then(|v| v[k].as_str()).unwrap_or("");
                    json!({
                        "index": i,
                        "shot": vis.shot.as_ref().map(|s| s.as_str()),
                        "image": vis.image.as_ref().map(|m| m.as_str()),
                        "role": match vis.role {
                            Role::ARoll => "a-roll",
                            Role::BRoll => "b-roll",
                        },
                        "fit": match vis.fit {
                            Fit::Rigid => "rigid",
                            Fit::Fill => "fill",
                            Fit::Bars => "bars",
                            Fit::Fixed => "fixed",
                        },
                        "fill": txt("fill"),
                        "rec_cs": cs(num("rec_len")),
                        "src_cs": cs(num("src_len")),
                        "offset_cs": cs(num("offset")),
                    })
                })
                .collect();
            let pause = beat.pause;
            beats.push(json!({
                "id": bid.as_str(),
                "start_cs": cs(start),
                "narration": narration,
                "body_cs": cs(rb["body"].as_i64().unwrap_or(0)),
                "pause_cs": cs(rb["pause"].as_i64().unwrap_or(0)),
                "pause_min_cs": cs(pause.min.0),
                "pause_max_cs": cs(pause.max.0),
                "pause_after_cs": cs(pause.after.0),
                "dur_cs": cs(rb["dur"].as_i64().unwrap_or(0)),
                "reasons": rb["reasons"],
                "visuals": visuals,
            }));
            start += rb["dur"].as_i64().unwrap_or(0);
        }
        sections.push(json!({
            "id": sid.as_str(),
            "role": sec.role,
            "mood": sec.mood,
            "dur_cs": cs(rs["dur"].as_i64().unwrap_or(0)),
            "natural_cs": cs(rs["natural"].as_i64().unwrap_or(0)),
            "min_cs": cs(rs["min"].as_i64().unwrap_or(0)),
            "budget_cs": rs["budget"].as_i64().map(cs),
            "budget_kind": rs["budget_kind"].as_str().unwrap_or(""),
            "frozen": rs["frozen"].as_bool().unwrap_or(false),
            "beats": beats,
        }));
    }
    // 补丁（overrides.yaml）：改主锚点的入口。节拍→段落，供界面判断冻结。
    let beat_section: std::collections::BTreeMap<&str, &str> = p
        .sections
        .iter()
        .flat_map(|(sid, sec)| sec.beats.iter().map(move |b| (b.as_str(), sid.as_str())))
        .collect();
    let patches: Vec<Value> = p
        .overrides
        .iter()
        .map(|(id, ov)| {
            json!({
                "id": id.as_str(),
                "target": ov.target,
                "beat": ov.beat.as_str(),
                "section": beat_section.get(ov.beat.as_str()).copied().unwrap_or(""),
                "anchor": anchor_str(&ov.anchor.at),
                "offset_cs": cs(ov.anchor.offset.0),
                "alt": ov.alt.iter().map(|a| anchor_str(&a.at)).collect::<Vec<_>>(),
                "patch": patch_str(&ov.patch),
                "by": ov.by,
            })
        })
        .collect();
    // 词锚点候选：每句旁白的每个词（n:S2.1.w1…），供补丁改锚点时选。
    let mut word_anchors = Vec::new();
    for (nid, lock) in &p.tts {
        for w in &lock.words {
            word_anchors.push(format!("{}.w{}", nid.as_str(), w.index));
        }
    }
    // 时间线轨道（编译产物 build/timeline.json）：A1 旁白、A2 音乐、V1/V2 画面。
    let mut tracks = serde_json::Map::new();
    if let Some(tl) = out
        .files
        .get(TIMELINE)
        .and_then(|b| serde_json::from_slice::<Value>(b).ok())
    {
        if let Some(obj) = tl["tracks"].as_object() {
            for (name, list) in obj {
                let clips: Vec<Value> = list
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| {
                        json!({
                            "id": c["id"].as_str().unwrap_or(""),
                            "origin": c["origin"].as_str().unwrap_or(""),
                            "rec_in_cs": cs(c["rec_in"].as_i64().unwrap_or(0)),
                            "rec_out_cs": cs(c["rec_out"].as_i64().unwrap_or(0)),
                            "src_in_cs": cs(c["src_in"].as_i64().unwrap_or(0)),
                            "src_len_cs": cs(c["src_out"].as_i64().unwrap_or(0)
                                - c["src_in"].as_i64().unwrap_or(0)),
                            "src": c["src"].as_str().unwrap_or(""),
                            "speed_ppm": c["speed_ppm"].as_i64().unwrap_or(1_000_000),
                            "patches": c["patches"],
                            "attrs": c["attrs"],
                        })
                    })
                    .collect();
                tracks.insert(name.clone(), Value::Array(clips));
            }
        }
    }
    // 小节线（阶段 4 M2 吸附目标）：报告里音乐排布的起点 + 媒体索引的拍长 × 拍号
    let mut bars = Vec::new();
    if let Some(obj) = report["music"].as_object() {
        for (cue, m) in obj {
            let Ok(mid) = MusicId::parse(cue) else {
                continue;
            };
            let Some(mu) = p.media.music.get(&mid) else {
                continue;
            };
            let bar_flicks = mu.beat.flicks() * i64::from(mu.meter);
            let count = m["bars_used"].as_i64().unwrap_or(0);
            if bar_flicks > 0 && count > 0 {
                bars.push(json!({
                    "cue": cue,
                    "start_cs": cs(m["start"].as_i64().unwrap_or(0)),
                    "bar_cs": cs(bar_flicks),
                    "count": count,
                }));
            }
        }
    }
    // 占位卡（D117，U8）：generators.yaml 的 placeholders 表 + 同 id 的
    // generator 条目的 slot（时间线/脚本视图定位用）；无表或读不到时为空数组，
    // 不让附加 UI 数据拖垮整个 /api/project。
    let placeholders = placeholders_json(dir);
    Ok(json!({
        "status": report["status"].as_str().unwrap_or("?"),
        "total_cs": cs(report["total"].as_i64().unwrap_or(0)),
        "target_cs": cs(report["intent"]["target"].as_i64().unwrap_or(0)),
        "min_cs": cs(report["intent"]["min"].as_i64().unwrap_or(0)),
        "max_cs": cs(report["intent"]["max"].as_i64().unwrap_or(0)),
        "within": report["intent"]["within"].as_bool().unwrap_or(false),
        "sections": sections,
        "timeline": {"tracks": tracks},
        "bars": bars,
        "patches": patches,
        "placeholders": placeholders,
        "word_anchors": word_anchors,
        "conflicts": report["conflicts"],
        "warnings": report["warnings"],
    }))
}

/// 占位卡（D117，U8）：读 generators.yaml 的 placeholders 表，每条带上同 id
/// 的 generator 条目的 slot（时间线按槽位画块、脚本视图按槽位挂卡用）。
/// 无 generators.yaml 或解析失败时返空数组（附加 UI 数据，不拖垮主接口）。
fn placeholders_json(dir: &Path) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(dir.join("generators.yaml")) else {
        return Vec::new();
    };
    let Ok(root) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&text) else {
        return Vec::new();
    };
    let Some(root) = root.as_mapping() else {
        return Vec::new();
    };
    let ykey = |k: &str| serde_yaml_ng::Value::String(k.to_string());
    let get_str = |m: &serde_yaml_ng::Mapping, k: &str| -> String {
        m.get(ykey(k))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let mut slot_of: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    if let Some(gens) = root.get(ykey("generators")).and_then(|v| v.as_sequence()) {
        for g in gens {
            if let Some(m) = g.as_mapping() {
                slot_of.insert(get_str(m, "id"), get_str(m, "slot"));
            }
        }
    }
    let Some(phs) = root.get(ykey("placeholders")).and_then(|v| v.as_sequence()) else {
        return Vec::new();
    };
    phs.iter()
        .filter_map(|ph| ph.as_mapping())
        .map(|m| {
            let id = get_str(m, "id");
            json!({
                "id": id,
                "kind": get_str(m, "kind"),
                "state": get_str(m, "state"),
                "spec_summary": get_str(m, "spec_summary"),
                "package": get_str(m, "package"),
                "reason": get_str(m, "reason"),
                "fallback": get_str(m, "fallback"),
                "slot": slot_of.get(&id).cloned().unwrap_or_default(),
            })
        })
        .collect()
}

fn body_int(body: &[u8], field: &str) -> Result<i64, Reject> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| rj("invalid", format!("请求不是 JSON：{e}"), None))?;
    v[field]
        .as_i64()
        .ok_or_else(|| rj("invalid", format!("缺少整数数值 `{field}`"), None))
}

/// 整数数值，`null` 或缺失时返回 `None`（用于清除声明预算）。
fn body_opt_int(body: &[u8], field: &str) -> Result<Option<i64>, Reject> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| rj("invalid", format!("请求不是 JSON：{e}"), None))?;
    match &v[field] {
        Value::Null => Ok(None),
        Value::Number(n) => n
            .as_i64()
            .ok_or_else(|| rj("invalid", format!("`{field}` 不是整数"), None))
            .map(Some),
        _ => Err(rj("invalid", format!("`{field}` 不是整数"), None)),
    }
}

fn body_opt_str(body: &[u8], field: &str) -> Result<Option<String>, Reject> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| rj("invalid", format!("请求不是 JSON：{e}"), None))?;
    match &v[field] {
        Value::Null => Ok(None),
        Value::String(s) if s.is_empty() => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(rj("invalid", format!("`{field}` 不是字符串"), None)),
    }
}

fn body_id(body: &[u8], field: &str) -> Result<String, Reject> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| rj("invalid", format!("请求不是 JSON：{e}"), None))?;
    v[field]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| rj("invalid", format!("缺少字段 `{field}`"), None))
}

/// 给候选/镜头列表里的每项补一个 `dur_cs`（厘秒）：前端只用 cs，不出现 flicks。
fn add_dur_cs(v: &mut Value, key: &str) {
    if let Some(items) = v.get_mut(key).and_then(|x| x.as_array_mut()) {
        for it in items {
            let dur = it["dur"].as_i64().unwrap_or(0);
            it["dur_cs"] = json!(cs(dur));
        }
    }
}

/// 改一句旁白或删一个句子：走变更集，作者是人，直接生效。返回新状态 + 影响摘要。
fn edit(dir: &Path, op: core_collab::Op, intent: &str) -> (u16, Value) {
    let run = || -> Result<Value, Reject> {
        let src = read_src_r(dir)?;
        let before = project_json(dir)?;
        let prop = store_propose(dir, &src, vec![op], "human", intent)?;
        store_commit(dir, &prop.id)?;
        let after = project_json(dir)?;
        Ok(json!({
            "status": "applied",
            "changeset": prop.id,
            "risk": prop.risk,
            "files": prop.files,
            "impact": prop.impact,
            "total_before_cs": before["total_cs"],
            "total_after_cs": after["total_cs"],
            "status_before": before["status"],
            "status_after": after["status"],
            "project": after,
        }))
    };
    match run() {
        Ok(v) => (200, v),
        Err(r) => (400, err_json(&r)),
    }
}

/// 修整画面片段的入点/出点（阶段 4 M2）：前端只报新边在时间线上的位置（cs），
/// 这里按当前编译几何算出素材内偏移，落成补丁（新建或改已有同边修整补丁的锚点）。
/// 只算几何、不写文件；写文件走 `edit`（变更集）。
fn build_trim_op(dir: &Path, body: &[u8]) -> Result<core_collab::Op, Reject> {
    let clip = body_id(body, "clip")?;
    let edge = body_id(body, "edge")?;
    let rec_cs = body_int(body, "rec_cs")?;
    if edge != "in" && edge != "out" {
        return Err(rj(
            "invalid",
            "边应写 in（入点）或 out（出点）".to_string(),
            None,
        ));
    }
    let src = read_src_r(dir)?;
    let p = load(&src).map_err(|e| io_err(format!("工程无效：{e}")))?;
    let out = compile(&src).map_err(|e| io_err(format!("编译失败：{e}")))?;
    let tl: Value = out
        .files
        .get(TIMELINE)
        .and_then(|b| serde_json::from_slice(b).ok())
        .ok_or_else(|| io_err("编译没有产出时间线".to_string()))?;
    // 找到画面片段（只要 V1/V2）：时间线位置与素材窗口都用 flicks 算，不经 cs 舍入
    let mut found: Option<(i64, i64, i64, i64)> = None;
    for track in ["V1", "V2"] {
        for c in tl["tracks"][track].as_array().into_iter().flatten() {
            if c["id"].as_str() == Some(clip.as_str()) {
                found = Some((
                    c["rec_in"].as_i64().unwrap_or(0),
                    c["rec_out"].as_i64().unwrap_or(0),
                    c["src_in"].as_i64().unwrap_or(0),
                    c["src_out"].as_i64().unwrap_or(0),
                ));
            }
        }
    }
    let (rec_in, rec_out, src_in, src_out) = found.ok_or_else(|| {
        rj(
            "invalid",
            format!("时间线上没有画面片段 {clip}"),
            Some("只能修整 V1/V2 上的画面片段"),
        )
    })?;
    let rec = Tick(rec_cs * FLICKS_PER_SECOND / 100);
    if rec.0 <= rec_in || rec.0 >= rec_out {
        return Err(rj(
            "invalid",
            "修整点要在片段内部（不能拖到边上或外面）".to_string(),
            None,
        ));
    }
    // 片段 ID 是 `{节拍}/visual[{i}]`，补丁目标写成 `S2.b1.visual[1]`；镜头取模型里的当前值
    let (beat_id, idx) = clip
        .split_once("/visual[")
        .and_then(|(b, rest)| {
            rest.strip_suffix(']')
                .and_then(|i| i.parse::<usize>().ok())
                .map(|i| (b, i))
        })
        .ok_or_else(|| rj("invalid", format!("片段 {clip} 不是画面槽位"), None))?;
    let bid = core_model::BeatId::parse(beat_id).map_err(|e| rj("invalid", e.to_string(), None))?;
    let vis = p
        .beats
        .get(&bid)
        .and_then(|b| b.visual.get(idx))
        .ok_or_else(|| rj("invalid", format!("节拍 {bid} 没有 visual[{idx}]"), None))?;
    // U24，D92：图片片段没有媒体窗口可修整（Trim 只针对镜头）。
    if vis.image.is_some() {
        return Err(rj(
            "invalid",
            "图片片段没有媒体窗口可修整：改时长用 fit: fixed + len".to_string(),
            None,
        ));
    }
    let shot = vis.shot.clone().ok_or_else(|| {
        rj(
            "internal",
            "visual 槽位既无 shot 也无 image（内部错误）".to_string(),
            None,
        )
    })?;
    let s = p
        .media
        .shots
        .get(&shot)
        .ok_or_else(|| rj("invalid", format!("镜头 {shot} 不在素材索引中"), None))?;
    // 素材位置按变速比换算（与 core-compile 的 apply_patch 同款公式，整数算）：
    // 画面帧在时间线上的位置不变，所以新边对应的素材位置就是锚点要指的位置
    let src_len = src_out - src_in;
    let media =
        src_in as i128 + (rec.0 - rec_in) as i128 * src_len as i128 / (rec_out - rec_in) as i128;
    let off = media - s.src_in.0 as i128;
    if off < 0 || off >= s.duration().0 as i128 {
        return Err(rj("invalid", "修整位置超出镜头长度".to_string(), None));
    }
    let anchor = format!("{}@+{}", shot.as_str(), format_duration(Tick(off as i64)));
    let slot = clip.replacen('/', ".", 1);
    Ok(core_collab::Op::Trim {
        target: slot,
        edge,
        at: anchor,
    })
}

fn trim_route(dir: &Path, body: &[u8]) -> (u16, Value) {
    match build_trim_op(dir, body) {
        Ok(op) => edit(dir, op, "网页时间线修整片段"),
        Err(r) => (400, err_json(&r)),
    }
}

/// 冻结 / 解冻段落：直接写 `frozen/<段落>.json`（和 CLI `clip freeze` 一样），
/// 记一条作者为人的直接变更集（决策 32），响应里带 `changeset`。
fn freeze_route(dir: &Path, body: &[u8], do_freeze: bool) -> (u16, String, &'static str) {
    let section = match body_id(body, "section") {
        Ok(s) => s,
        Err(r) => return (400, err_json(&r).to_string(), JSON),
    };
    if core_model::SectionId::parse(&section).is_err() {
        return (
            400,
            err_json(&rj("invalid", format!("段落 `{section}` 不存在"), None)).to_string(),
            JSON,
        );
    }
    let before = match read_src_r(dir) {
        Ok(s) => s,
        Err(r) => return (500, err_json(&r).to_string(), JSON),
    };
    let run = || -> Result<Value, Reject> {
        if do_freeze {
            let src = before.clone();
            let (name, bytes) =
                freeze(&src, &section).map_err(|e| rj("invalid", e.to_string(), None))?;
            write_source(dir, &name, &bytes)
                .map_err(|e| io_err(format!("写入 {name} 失败：{e}")))?;
            let project = project_json(dir)?;
            Ok(json!({"status": "frozen", "section": section, "file": name, "project": project}))
        } else {
            let name = format!("frozen/{section}.json");
            match remove_source(dir, &name) {
                Ok(()) => {
                    let project = project_json(dir)?;
                    Ok(json!({"status": "unfrozen", "section": section, "project": project}))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Err(rj("invalid", format!("{section} 没有冻结"), None))
                }
                Err(e) => Err(io_err(format!("删除 {name} 失败：{e}"))),
            }
        }
    };
    match run() {
        Ok(mut v) => {
            let (cmd, intent) = if do_freeze {
                ("freeze", format!("网页冻结 {section}"))
            } else {
                ("unfreeze", format!("网页解冻 {section}"))
            };
            match record_direct(dir, &before, cmd, &intent) {
                Ok(id) => v["changeset"] = json!(id),
                Err(r) => return (500, err_json(&r).to_string(), JSON),
            }
            (200, v.to_string(), JSON)
        }
        Err(r) => (400, err_json(&r).to_string(), JSON),
    }
}

/// 纯函数：方法 + 路径 + 请求体 →（状态码，响应体，Content-Type）。便于单元测试。
/// `POST /api/resynth`：`{"id": "n:S2.2"}` 只重合成这句，`id` 缺失或为空时全部重合成。
/// 走变更集（D-29，作者是人，直接生效），和 CLI `clip resynth` 同一条路径。
fn resynth_route(dir: &Path, body: &[u8]) -> (u16, String, &'static str) {
    let id = match body_opt_str(body, "id") {
        Ok(v) => v.filter(|s| !s.is_empty()),
        Err(r) => return (400, err_json(&r).to_string(), JSON),
    };
    let mut v = match resynth_as_human(dir, id.as_deref(), &crate::resynth::real_synth) {
        Ok(v) => v,
        Err(r) => {
            let code = if r.code == "invalid" || r.code == "failed" {
                400
            } else {
                500
            };
            return (code, err_json(&r).to_string(), JSON);
        }
    };
    // 重新编译回显总长与状态（project_json 重新读锁文件，估算标签已消）
    match project_json(dir) {
        Ok(project) => {
            v["total_cs"] = project["total_cs"].clone();
            v["solve_status"] = project["status"].clone();
            v["project"] = project;
            (200, v.to_string(), JSON)
        }
        Err(r) => (500, err_json(&r).to_string(), JSON),
    }
}

/// `GET /api/inbox`：人的待办。待决项带编号（`id`）和试算过的选项；待审阅的变更集带
/// 人读的影响摘要，`stale` 表示工程在提案之后变过（接受会被拒，只能拒绝或让 AI 重提）。
fn inbox_json(dir: &Path) -> Result<Value, Reject> {
    let src = read_src_r(dir)?;
    let cur = core_collab::version(&src);
    let items: Vec<Value> = core_collab::queue::build(&src)?
        .into_iter()
        .map(|(id, mut it)| {
            it["id"] = json!(id);
            it
        })
        .collect();
    let pending: Vec<Value> = pending_list(dir)?
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "by": p.by,
                "risk": p.risk,
                "risk_text": p.risk.text(),
                "intent": p.intent,
                "impact_text": impact_text(p),
                "ops": p.ops,
                "stale": p.base != cur,
            })
        })
        .collect();
    let questions = crate::ask::list_questions(dir)?;
    let count = items.len() + pending.len() + questions.len();
    Ok(json!({
        "items": items,
        "pending": pending,
        "questions": questions,
        "count": count,
    }))
}

/// 待办里的写操作：回答待决项（只试改）、提交、审阅、关提问。成功时附上新的工程状态。
fn inbox_route(dir: &Path, path: &str, body: &[u8]) -> (u16, String, &'static str) {
    let run = || -> Result<Value, Reject> {
        let mut v = match path {
            "/api/answer" => {
                let item = body_id(body, "item")?;
                let option = body_id(body, "option")?;
                let src = read_src_r(dir)?;
                let op = core_collab::Op::Answer {
                    target: item.clone(),
                    option: option.clone(),
                };
                let intent = format!("网页回答 {item}：选 {option}");
                let prop = store_propose(dir, &src, vec![op], "human", &intent)?;
                // 只是试改：不附工程状态，等人确认后再 /api/commit
                return Ok(json!({
                    "status": "proposed",
                    "id": prop.id,
                    "risk": prop.risk,
                    "risk_text": prop.risk.text(),
                    "impact_text": impact_text(&prop),
                    "ops": prop.ops,
                    "files": prop.files,
                }));
            }
            "/api/commit" => store_commit(dir, &body_id(body, "id")?)?,
            "/api/review" => {
                let id = body_id(body, "id")?;
                let accept = match body_id(body, "action")?.as_str() {
                    "accept" => true,
                    "reject" => false,
                    other => {
                        return Err(rj(
                            "invalid",
                            format!("未知动作 `{other}`"),
                            Some("可选 accept / reject"),
                        ))
                    }
                };
                store_review(dir, &id, accept, &crate::resynth::real_synth)?
            }
            "/api/question/close" => {
                let id = body_id(body, "id")?;
                crate::ask::close_question(dir, &id)?;
                json!({"status": "closed", "id": id})
            }
            _ => return Err(rj("invalid", format!("没有 {path}"), None)),
        };
        v["project"] = project_json(dir)?;
        Ok(v)
    };
    match run() {
        Ok(v) => (200, v.to_string(), JSON),
        Err(r) => (400, err_json(&r).to_string(), JSON),
    }
}

/// `GET /gen/<文件>`：直出 `<工程>/gen/` 里的 wav（旁白重合成产物），供浏览器
/// 播 A1（阶段 4 M3）。只认纯文件名 + `.wav` 后缀；`..`、斜杠、反斜杠、
/// 非 wav、不存在的文件一律 404。文件是整包返回，不支持 Range——文件小
/// （单句约 170KB）、又在本地，浏览器下完全部再 seek 即可。
fn gen_route(dir: &Path, path: &str) -> (u16, Vec<u8>, &'static str) {
    let not_found = || {
        (
            404,
            "{\"status\":\"not_found\",\"message\":\"没有这个音频\"}"
                .as_bytes()
                .to_vec(),
            JSON,
        )
    };
    let Some(name) = path.strip_prefix("/gen/") else {
        return not_found();
    };
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || !name.ends_with(".wav")
    {
        return not_found();
    }
    match std::fs::read(dir.join("gen").join(name)) {
        Ok(bytes) => (200, bytes, "audio/wav"),
        Err(_) => not_found(),
    }
}

/// 媒体扩展名 → Content-Type；不在表里的不播（404，不冒充类型）。
fn media_content_type(name: &str) -> Option<&'static str> {
    match name.rsplit('.').next()?.to_ascii_lowercase().as_str() {
        "mp4" => Some("video/mp4"),
        "mov" => Some("video/quicktime"),
        "webm" => Some("video/webm"),
        "mkv" => Some("video/x-matroska"),
        "wav" => Some("audio/wav"),
        "mp3" => Some("audio/mpeg"),
        "ogg" => Some("audio/ogg"),
        "m4a" => Some("audio/mp4"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

/// 解析单段 `Range: bytes=a-b`（RFC 7233）。
/// 返回 `Ok(None)` = 无 Range 或 Range 写坏了/多段 → 整包 200（写坏的头不杀播放，
/// 原则⑦：可预测——怪头只当没 Range）；`Ok(Some((首, 尾)))` = 闭区间；
/// `Err(())` = 区间确实越界（首 ≥ 总长、后缀 0）→ 416。
fn parse_range(header: Option<&str>, total: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(h) = header else {
        return Ok(None);
    };
    let Some(spec) = h.trim().strip_prefix("bytes=") else {
        return Ok(None);
    };
    if spec.contains(',') || spec.is_empty() {
        return Ok(None);
    }
    let (first, last) = match spec.split_once('-') {
        Some((f, l)) => (f.trim(), l.trim()),
        None => return Ok(None),
    };
    if first.is_empty() {
        // 后缀段：bytes=-N 取最后 N 字节；N=0 或写坏了 → 越界
        let n: u64 = last.parse().map_err(|_| ())?;
        if n == 0 || total == 0 {
            return Err(());
        }
        let start = total.saturating_sub(n);
        return Ok(Some((start, total - 1)));
    }
    let start: u64 = first.parse().map_err(|_| ())?;
    if start >= total {
        return Err(());
    }
    let end = if last.is_empty() {
        total - 1
    } else {
        let e: u64 = last.parse().map_err(|_| ())?;
        if e < start {
            return Err(());
        }
        e.min(total - 1)
    };
    Ok(Some((start, end)))
}

/// `GET /media/<path>`：直出 `<工程>/media/` 或 `<工程>/gen/` 里的原文件
/// （视频/图片/音频），供浏览器播档 A 视频预览（阶段 7 B-A1）。
/// 只认工程内这两个顶层目录；`..`、`.`、空段、反斜杠、其他顶层目录、
/// 未知扩展名、不存在的文件一律 404（不编造）。
/// 路径不做 URL 解码：`%2e%2e` 之类只当普通文件名字符，命中不了真实文件就 404，
/// 绕不过 `..` 检查。
/// 支持单段 Range：合法时 206 + `Content-Range`；无 Range 时 200 整包；
/// 区间越界时 416 + `Content-Range: bytes */<total>`。
/// 返回 `(状态码, 字节, Content-Type, Content-Range 头或 None)`。
fn media_route(
    dir: &Path,
    path: &str,
    range: Option<&str>,
) -> (u16, Vec<u8>, &'static str, Option<String>) {
    let not_found = || {
        (
            404,
            "{\"status\":\"not_found\",\"message\":\"没有这个媒体文件\"}"
                .as_bytes()
                .to_vec(),
            JSON,
            None,
        )
    };
    let Some(rel) = path.strip_prefix("/media/") else {
        return not_found();
    };
    if rel.is_empty() || rel.contains('\\') {
        return not_found();
    }
    let mut parts = rel.split('/');
    let first = parts.next().unwrap_or("");
    if first != "media" && first != "gen" {
        return not_found();
    }
    if rel
        .split('/')
        .any(|c| c.is_empty() || c == ".." || c == ".")
    {
        return not_found();
    }
    let Some(ctype) = media_content_type(rel) else {
        return not_found();
    };
    let bytes = match std::fs::read(dir.join(rel)) {
        Ok(b) => b,
        Err(_) => return not_found(),
    };
    let total = bytes.len() as u64;
    match parse_range(range, total) {
        Ok(None) => (200, bytes, ctype, None),
        Ok(Some((start, end))) => {
            let body = bytes[start as usize..=end as usize].to_vec();
            (
                206,
                body,
                ctype,
                Some(format!("bytes {start}-{end}/{total}")),
            )
        }
        Err(()) => (416, Vec::new(), ctype, Some(format!("bytes */{total}"))),
    }
}

/// 编译 + D27 出口检查，供两个导出端点共用（`GET /api/export` 与
/// `GET /api/export/attribution.txt` 是同一次编译口径的两个出口，各归其主）。
/// 成功返回（源文件集，时间线 JSON）；失败返回（状态码，错误 JSON 字节）。
fn compile_timeline_for_export(dir: &Path) -> Result<(SourceSet, Value), (u16, Vec<u8>)> {
    let src = match read_src_r(dir) {
        Ok(s) => s,
        Err(r) => return Err((500, err_json(&r).to_string().into_bytes())),
    };
    let out = match compile(&src) {
        Ok(o) => o,
        Err(e) => {
            return Err((
                500,
                format!("{{\"status\":\"internal\",\"message\":\"{e}\"}}").into_bytes(),
            ));
        }
    };
    // D27：出口检查（与 CLI 同一个 gate，原则⑦），编译成功后、生成产物前拦。
    // 阻塞时返回 409 + JSON，不返回产物字节流。
    let gate = crate::export_guard::gate(&src);
    if !matches!(gate, crate::export_guard::ExportGate::Open) {
        return Err((
            409,
            crate::export_guard::gate_json(&gate)
                .unwrap()
                .to_string()
                .into_bytes(),
        ));
    }
    let timeline: Value = match out
        .files
        .get(TIMELINE)
        .and_then(|b| serde_json::from_slice(b).ok())
    {
        Some(v) => v,
        None => {
            return Err((
                500,
                b"{\"status\":\"internal\",\"message\":\"no timeline\"}".to_vec(),
            ));
        }
    };
    Ok((src, timeline))
}

/// `GET /api/export`：按当前编译结果生成 `.otio` 字节流（附件下载用）。
fn export_route(dir: &Path) -> (u16, Vec<u8>) {
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("clip");
    let (_src, timeline) = match compile_timeline_for_export(dir) {
        Ok(v) => v,
        Err(e) => return e,
    };
    match core_compile::otio::export_bytes(&timeline, name) {
        Ok(bytes) => (200, bytes),
        Err(e) => (
            500,
            format!("{{\"status\":\"internal\",\"message\":\"{e}\"}}").into_bytes(),
        ),
    }
}

/// `GET /api/export/attribution.txt`：与 CLI `clip export` 同一份署名清单
/// （D116/D128：复用 `attribution::build_attribution`，不另起生成逻辑；
/// 口径：clean 不列、attribution 必列、unknown 标“来源不明，需人工复核”）。
/// 与 `/api/export` 同一次编译口径（同一 compile + 同一个 D27 gate），但各归其主：
/// OTIO 仍由 `/api/export` 发，清单由本接口发。两次下载是两次编译；工程未改时
/// 求解器确定、结果相同，改过之后各取当前编译结果——与 CLI 两次 export 一致。
fn export_attribution_route(dir: &Path) -> (u16, Vec<u8>) {
    let (src, timeline) = match compile_timeline_for_export(dir) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let p = match core_store::load_for_execute(&src) {
        Ok(p) => p,
        Err(e) => {
            return (
                500,
                format!("{{\"status\":\"internal\",\"message\":\"工程无效：{e}\"}}").into_bytes(),
            );
        }
    };
    let (text, _, _) = crate::attribution::build_attribution(
        &crate::attribution::used_srcs(&timeline),
        &p.media.provenance,
    );
    (200, text.into_bytes())
}

// ── 阶段 7 档 B：异步渲染任务（B-B3） ──
//
// 同一工程同时只跑一个渲染（第二个 POST 返 409 busy）。长活不在请求锁里跑：
// `serve_conn` 的全局锁只串行化短请求，ffmpeg 跑在后台线程里，状态轮询才能进来。
// 任务表只活在内存里；跨重启的交代见 `build/render-status.json`（只记最新一条）。

/// 渲染任务状态（任务书枚举：queued/running/done/failed；取消记 failed + 错误信息）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum RenderJobStatus {
    Queued,
    Running,
    Done,
    Failed,
}

impl RenderJobStatus {
    fn as_str(self) -> &'static str {
        match self {
            RenderJobStatus::Queued => "queued",
            RenderJobStatus::Running => "running",
            RenderJobStatus::Done => "done",
            RenderJobStatus::Failed => "failed",
        }
    }
}

struct RenderJob {
    id: String,
    status: RenderJobStatus,
    progress: u8,
    error: Option<String>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

struct RenderState {
    jobs: std::collections::BTreeMap<String, RenderJob>,
    latest: Option<String>,
    active: Option<String>,
    counter: u64,
}

impl RenderState {
    fn new() -> Self {
        RenderState {
            jobs: std::collections::BTreeMap::new(),
            latest: None,
            active: None,
            counter: 0,
        }
    }
}

fn render_job_json(job: &RenderJob) -> Value {
    json!({
        "job_id": job.id,
        "status": job.status.as_str(),
        "progress": job.progress,
        "error": job.error,
    })
}

/// 渲染状态文件（`build/render-status.json`）：只记最新一条任务，供服务重启后
/// 交代未完成任务的去向（任务书待定项已确认：重启后未完成的任务丢弃、不续跑，
/// 状态记 failed——内存里的任务表重启即失，文件是唯一的交代）。
fn render_status_path(dir: &Path) -> std::path::PathBuf {
    dir.join("build").join("render-status.json")
}

fn write_render_status_file(dir: &Path, job: &RenderJob) {
    if let Some(parent) = render_status_path(dir).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(
        render_status_path(dir),
        format!("{}\n", render_job_json(job)),
    );
}

fn read_render_status_file(dir: &Path) -> Option<Value> {
    std::fs::read_to_string(render_status_path(dir))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
}

/// 服务启动时：上次未完成的任务（queued/running）记 failed，不续跑。
fn mark_stale_render_failed(dir: &Path) {
    let Some(v) = read_render_status_file(dir) else {
        return;
    };
    let status = v["status"].as_str().unwrap_or("");
    if status == "queued" || status == "running" {
        let job = RenderJob {
            id: v["job_id"].as_str().unwrap_or("").to_string(),
            status: RenderJobStatus::Failed,
            progress: v["progress"].as_u64().unwrap_or(0) as u8,
            error: Some("服务重启，渲染未完成".to_string()),
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        write_render_status_file(dir, &job);
    }
}

/// done 的任务若成片文件已不在盘上，如实报 failed（文件是事实，任务记录不是）。
fn render_job_view(dir: &Path, job: &RenderJob) -> Value {
    if job.status == RenderJobStatus::Done && !crate::render::render_out_path(dir).is_file() {
        let mut v = render_job_json(job);
        v["status"] = json!("failed");
        v["error"] = json!("成片文件已被删除，请重新渲染");
        return v;
    }
    render_job_json(job)
}

/// `POST /api/render`：编译 + gate + 建 plan，起后台线程跑 ffmpeg，202 返回。
fn render_start_route(dir: &Path, state: &Arc<Mutex<RenderState>>) -> (u16, String) {
    let src = match read_src_r(dir) {
        Ok(s) => s,
        Err(r) => return (500, err_json(&r).to_string()),
    };
    let out = match compile(&src) {
        Ok(o) => o,
        Err(e) => {
            return (500, err_json(&io_err(format!("编译失败：{e}"))).to_string());
        }
    };
    // D27：出口检查与 /api/export 同口径（Web 侧无 --exclude-unresolved，阻塞即 409）。
    let gate = crate::export_guard::gate(&src);
    if !matches!(gate, crate::export_guard::ExportGate::Open) {
        return (
            409,
            crate::export_guard::gate_json(&gate).unwrap().to_string(),
        );
    }
    let timeline: Value = match out
        .files
        .get(TIMELINE)
        .and_then(|b| serde_json::from_slice(b).ok())
    {
        Some(v) => v,
        None => {
            return (
                500,
                err_json(&io_err("编译没有产出时间线".to_string())).to_string(),
            );
        }
    };
    if !crate::render::ffmpeg_available() {
        return (
            500,
            err_json(&io_err("本机找不到 ffmpeg，请先安装再试".to_string())).to_string(),
        );
    }
    let locks = crate::render::read_locks(dir);
    let plan = match crate::render::build_plan(dir, &timeline, &locks) {
        Ok(p) => p,
        Err(e) => {
            return (500, err_json(&io_err(format!("渲染失败：{e}"))).to_string());
        }
    };
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(active) = &st.active {
        if let Some(job) = st.jobs.get(active) {
            if job.status == RenderJobStatus::Queued || job.status == RenderJobStatus::Running {
                return (
                    409,
                    json!({"status": "busy", "message": "已有渲染在跑，稍后再试", "job_id": job.id})
                        .to_string(),
                );
            }
        }
    }
    st.counter += 1;
    let id = format!("r{}-{}", std::process::id(), st.counter);
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let job = RenderJob {
        id: id.clone(),
        status: RenderJobStatus::Queued,
        progress: 0,
        error: None,
        cancel: Arc::clone(&cancel),
    };
    write_render_status_file(dir, &job);
    st.jobs.insert(id.clone(), job);
    st.latest = Some(id.clone());
    st.active = Some(id.clone());
    drop(st);
    let dir_buf = dir.to_path_buf();
    let state_clone = Arc::clone(state);
    let id_resp = id.clone();
    std::thread::spawn(move || render_worker(dir_buf, id, state_clone, plan, cancel));
    (
        202,
        json!({"status": "accepted", "job_id": id_resp}).to_string(),
    )
}

/// 后台渲染线程：跑 ffmpeg → 成功 rename 成产物、任务记 done；失败/取消记 failed。
/// 状态文件只在状态变迁时写（开始/结束），进度只写内存（轮询读内存，不读文件）。
fn render_worker(
    dir: std::path::PathBuf,
    id: String,
    state: Arc<Mutex<RenderState>>,
    plan: crate::render::RenderPlan,
    cancel: Arc<std::sync::atomic::AtomicBool>,
) {
    {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = st.jobs.get_mut(&id) {
            job.status = RenderJobStatus::Running;
            write_render_status_file(&dir, job);
        }
    }
    let part = crate::render::render_part_path(&dir);
    let out = crate::render::render_out_path(&dir);
    let state_prog = Arc::clone(&state);
    let id_prog = id.clone();
    let mut last_pct: u8 = 0;
    let res = crate::render::run_ffmpeg(&plan, &part, &cancel, &mut |pct| {
        if pct != last_pct {
            last_pct = pct;
            let mut st = state_prog.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(job) = st.jobs.get_mut(&id_prog) {
                job.progress = pct;
            }
        }
    });
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(job) = st.jobs.get_mut(&id) {
        match &res {
            Ok(()) => match std::fs::rename(&part, &out) {
                Ok(()) => {
                    job.status = RenderJobStatus::Done;
                    job.progress = 100;
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&part);
                    job.status = RenderJobStatus::Failed;
                    job.error = Some(format!("重命名渲染产物失败：{e}"));
                }
            },
            Err(e) => {
                job.status = RenderJobStatus::Failed;
                job.error = Some(e.clone());
            }
        }
        write_render_status_file(&dir, job);
    }
    if st.active.as_deref() == Some(id.as_str()) {
        st.active = None;
    }
}

/// `GET /api/render/<id>`。
fn render_status_route(dir: &Path, state: &Arc<Mutex<RenderState>>, id: &str) -> (u16, String) {
    if id == "disk" {
        return render_disk_status(dir);
    }
    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    match st.jobs.get(id) {
        Some(job) => (200, render_job_view(dir, job).to_string()),
        None => (
            404,
            json!({"status": "not_found", "message": format!("没有渲染任务 {id}")}).to_string(),
        ),
    }
}

/// `GET /api/render`：最新任务；内存里没有时看状态文件；都没有、但盘上有成片时
/// 报一条合成的 done 任务（id "disk"，文件即事实——CLI 渲的片也能在网页上播）。
fn render_latest_route(dir: &Path, state: &Arc<Mutex<RenderState>>) -> (u16, String) {
    {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(latest) = &st.latest {
            if let Some(job) = st.jobs.get(latest) {
                return (200, render_job_view(dir, job).to_string());
            }
        }
    }
    if let Some(v) = read_render_status_file(dir) {
        if v["status"].as_str() == Some("done") && !crate::render::render_out_path(dir).is_file() {
            let mut v = v;
            v["status"] = json!("failed");
            v["error"] = json!("成片文件已被删除，请重新渲染");
            return (200, v.to_string());
        }
        return (200, v.to_string());
    }
    render_disk_status(dir)
}

fn render_disk_status(dir: &Path) -> (u16, String) {
    if crate::render::render_out_path(dir).is_file() {
        (
            200,
            json!({"job_id": "disk", "status": "done", "progress": 100, "error": null}).to_string(),
        )
    } else {
        (200, json!({"status": "none"}).to_string())
    }
}

/// `GET /api/render/<id>/file`：下载成片（只认这一个固定文件，不接受路径参数）。
fn render_file_route(dir: &Path, state: &Arc<Mutex<RenderState>>, id: &str) -> (u16, Vec<u8>) {
    let done = if id == "disk" {
        crate::render::render_out_path(dir).is_file()
    } else {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        match st.jobs.get(id) {
            Some(job) => job.status == RenderJobStatus::Done,
            None => {
                // 内存里没有：看状态文件（上次服务的 done 任务）。
                drop(st);
                read_render_status_file(dir)
                    .map(|v| {
                        v["job_id"].as_str() == Some(id) && v["status"].as_str() == Some("done")
                    })
                    .unwrap_or(false)
            }
        }
    };
    if !done {
        return (
            404,
            "{\"status\":\"not_found\",\"message\":\"成片尚未渲染完成\"}"
                .as_bytes()
                .to_vec(),
        );
    }
    match std::fs::read(crate::render::render_out_path(dir)) {
        Ok(bytes) => (200, bytes),
        Err(_) => (
            404,
            "{\"status\":\"not_found\",\"message\":\"成片文件不存在\"}"
                .as_bytes()
                .to_vec(),
        ),
    }
}

/// `POST /api/render/<id>/cancel`：置取消标志（后台线程 100ms 内看到，杀 ffmpeg、
/// 删暂存、任务记 failed + "已取消"）。已完成/已失败的任务不再取消，原样返回。
fn render_cancel_route(state: &Arc<Mutex<RenderState>>, id: &str) -> (u16, String) {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    match st.jobs.get_mut(id) {
        Some(job) => {
            if job.status == RenderJobStatus::Queued || job.status == RenderJobStatus::Running {
                job.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            (200, render_job_json(job).to_string())
        }
        None => (
            404,
            json!({"status": "not_found", "message": format!("没有渲染任务 {id}")}).to_string(),
        ),
    }
}

/// `/api/render*` 的分发（不走通用 JSON handle：下载要返回二进制，起任务要 202）。
fn serve_render(
    stream: &mut TcpStream,
    dir: &Path,
    state: &Arc<Mutex<RenderState>>,
    method: &str,
    path: &str,
) {
    if method == "POST" && path == "/api/render" {
        let (code, text) = render_start_route(dir, state);
        respond(stream, code, JSON, text.as_bytes());
        return;
    }
    if method == "GET" && path == "/api/render" {
        let (code, text) = render_latest_route(dir, state);
        respond(stream, code, JSON, text.as_bytes());
        return;
    }
    if let Some(rest) = path.strip_prefix("/api/render/") {
        if method == "GET" && rest.ends_with("/file") {
            let id = &rest[..rest.len() - "/file".len()];
            let (code, bytes) = render_file_route(dir, state, id);
            if code != 200 {
                respond(stream, code, JSON, &bytes);
                return;
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Disposition: attachment; filename=\"export.mp4\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                bytes.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&bytes);
            return;
        }
        if method == "POST" && rest.ends_with("/cancel") {
            let id = &rest[..rest.len() - "/cancel".len()];
            let (code, text) = render_cancel_route(state, id);
            respond(stream, code, JSON, text.as_bytes());
            return;
        }
        if method == "GET" {
            let (code, text) = render_status_route(dir, state, rest);
            respond(stream, code, JSON, text.as_bytes());
            return;
        }
    }
    respond(
        stream,
        404,
        JSON,
        json!({"status": "not_found", "message": format!("没有 {method} {path}")})
            .to_string()
            .as_bytes(),
    );
}

fn handle(dir: &Path, method: &str, path: &str, body: &[u8]) -> (u16, String, &'static str) {
    match (method, path) {
        ("GET", "/") => (200, PAGE.to_string(), "text/html; charset=utf-8"),
        ("GET", "/api/project") => match project_json(dir) {
            Ok(v) => (200, v.to_string(), "application/json; charset=utf-8"),
            Err(r) => (
                500,
                err_json(&r).to_string(),
                "application/json; charset=utf-8",
            ),
        },
        ("POST", "/api/retext") => {
            let op = match (body_id(body, "id"), body_id(body, "text")) {
                (Ok(id), Ok(text)) => core_collab::Op::Retext { target: id, text },
                (Err(r), _) | (_, Err(r)) => return (400, err_json(&r).to_string(), JSON),
            };
            let (code, v) = edit(dir, op, "网页脚本视图改句子");
            (code, v.to_string(), JSON)
        }
        ("POST", "/api/remove") => {
            let op = match body_id(body, "id") {
                Ok(id) => core_collab::Op::Remove { target: id },
                Err(r) => return (400, err_json(&r).to_string(), JSON),
            };
            let (code, v) = edit(dir, op, "网页脚本视图删句子");
            (code, v.to_string(), JSON)
        }
        ("POST", "/api/set-pause") => {
            let op = match (body_id(body, "beat"), body_int(body, "value_cs")) {
                (Ok(beat), Ok(v)) if v >= 0 => core_collab::Op::Set {
                    target: format!("{beat}.pause"),
                    value: Some(format_duration(Tick(v * FLICKS_PER_SECOND / 100))),
                },
                (Ok(_), Ok(_)) => {
                    return (
                        400,
                        err_json(&rj("invalid", "停顿时长不能是负数".to_string(), None))
                            .to_string(),
                        JSON,
                    );
                }
                (Err(r), _) | (_, Err(r)) => return (400, err_json(&r).to_string(), JSON),
            };
            let (code, v) = edit(dir, op, "网页时间线拖停顿");
            (code, v.to_string(), JSON)
        }
        ("POST", "/api/set-budget") => {
            let op = match (body_id(body, "section"), body_opt_int(body, "value_cs")) {
                (Ok(sec), Ok(Some(v))) if v >= 0 => core_collab::Op::Set {
                    target: format!("{sec}.budget"),
                    value: Some(format_duration(Tick(v * FLICKS_PER_SECOND / 100))),
                },
                (Ok(sec), Ok(None)) => core_collab::Op::Set {
                    target: format!("{sec}.budget"),
                    value: None,
                },
                (Ok(_), Ok(_)) => {
                    return (
                        400,
                        err_json(&rj("invalid", "预算不能是负数".to_string(), None)).to_string(),
                        JSON,
                    );
                }
                (Err(r), _) | (_, Err(r)) => return (400, err_json(&r).to_string(), JSON),
            };
            let (code, v) = edit(dir, op, "网页拖段落预算");
            (code, v.to_string(), JSON)
        }
        ("POST", "/api/anchor") => {
            let op = match (body_id(body, "patch"), body_id(body, "at")) {
                (Ok(patch), Ok(at)) => match body_opt_str(body, "offset") {
                    Ok(offset) => core_collab::Op::Anchor {
                        target: patch,
                        at,
                        offset,
                    },
                    Err(r) => return (400, err_json(&r).to_string(), JSON),
                },
                (Err(r), _) | (_, Err(r)) => return (400, err_json(&r).to_string(), JSON),
            };
            let (code, v) = edit(dir, op, "网页改补丁锚点");
            (code, v.to_string(), JSON)
        }
        ("POST", "/api/trim") => {
            let (code, v) = trim_route(dir, body);
            (code, v.to_string(), JSON)
        }
        ("POST", "/api/freeze") => freeze_route(dir, body, true),
        ("POST", "/api/unfreeze") => freeze_route(dir, body, false),
        ("POST", "/api/move") => {
            let op = match (body_id(body, "section"), body_opt_str(body, "after")) {
                (Ok(sec), Ok(after)) => core_collab::Op::Move { target: sec, after },
                (Err(r), _) | (_, Err(r)) => return (400, err_json(&r).to_string(), JSON),
            };
            let (code, v) = edit(dir, op, "网页大纲拖段落");
            (code, v.to_string(), JSON)
        }
        ("POST", "/api/media") => {
            let q = match body_opt_str(body, "q") {
                Ok(q) => q.unwrap_or_default(),
                Err(r) => return (400, err_json(&r).to_string(), JSON),
            };
            let src = match read_src_r(dir) {
                Ok(s) => s,
                Err(r) => return (500, err_json(&r).to_string(), JSON),
            };
            match media_list(&src, &q) {
                Ok(mut v) => {
                    add_dur_cs(&mut v, "shots");
                    (200, v.to_string(), JSON)
                }
                Err(r) => (500, err_json(&r).to_string(), JSON),
            }
        }
        ("POST", "/api/candidates") => {
            let slot = match body_id(body, "slot") {
                Ok(s) => s,
                Err(r) => return (400, err_json(&r).to_string(), JSON),
            };
            let src = match read_src_r(dir) {
                Ok(s) => s,
                Err(r) => return (500, err_json(&r).to_string(), JSON),
            };
            match query(&src, &slot, 5) {
                Ok(mut v) => {
                    add_dur_cs(&mut v, "candidates");
                    (200, v.to_string(), JSON)
                }
                Err(r) => (400, err_json(&r).to_string(), JSON),
            }
        }
        ("POST", "/api/swap") => {
            let op = match (body_id(body, "target"), body_id(body, "shot")) {
                (Ok(target), Ok(shot)) => core_collab::Op::Swap { target, shot },
                (Err(r), _) | (_, Err(r)) => return (400, err_json(&r).to_string(), JSON),
            };
            let (code, v) = edit(dir, op, "网页素材库换镜头");
            (code, v.to_string(), JSON)
        }
        ("POST", "/api/resynth") => resynth_route(dir, body),
        ("GET", "/api/inbox") => match inbox_json(dir) {
            Ok(v) => (200, v.to_string(), JSON),
            Err(r) => (500, err_json(&r).to_string(), JSON),
        },
        ("POST", "/api/answer" | "/api/commit" | "/api/review" | "/api/question/close") => {
            inbox_route(dir, path, body)
        }
        _ => (
            404,
            json!({"status": "not_found", "message": format!("没有 {method} {path}")}).to_string(),
            JSON,
        ),
    }
}

const JSON: &str = "application/json; charset=utf-8";

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        206 => "Partial Content",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Content Too Large",
        416 => "Range Not Satisfiable",
        _ => "Internal Server Error",
    }
}

fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) {
    respond_extra(stream, status, content_type, body, None);
}

/// 带可选 `Content-Range` 的响应（`GET /media/` 的 206/416 用；其余路由走 `respond`）。
/// 固定发 `Accept-Ranges: bytes`，告诉浏览器这个出口能 seek。
fn respond_extra(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    content_range: Option<&str>,
) {
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n",
        reason(status),
        body.len()
    );
    if let Some(cr) = content_range {
        head.push_str(&format!("Content-Range: {cr}\r\n"));
    }
    head.push_str("Connection: close\r\n\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

fn serve_conn(
    mut stream: TcpStream,
    dir: &Path,
    lock: &Mutex<()>,
    render_state: &Arc<Mutex<RenderState>>,
) {
    let mut reader = match stream.try_clone() {
        Ok(s) => BufReader::new(s),
        Err(_) => return,
    };
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let (Some(method), Some(raw_path)) = (parts.next(), parts.next()) else {
        return;
    };
    let method = method.to_string();
    let path = raw_path.split('?').next().unwrap_or("/").to_string();
    let mut len = 0usize;
    let mut range: Option<String> = None;
    let mut lines = 0;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).is_err() {
            return;
        }
        lines += 1;
        if lines > 100 {
            return;
        }
        let t = h.trim();
        if t.is_empty() {
            break;
        }
        if let Some(v) = t.to_ascii_lowercase().strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
        if let Some(v) = t.to_ascii_lowercase().strip_prefix("range:") {
            range = Some(v.trim().to_string());
        }
    }
    if len > MAX_BODY {
        respond(&mut stream, 413, JSON, b"{\"status\":\"too_large\"}");
        return;
    }
    let mut body = vec![0u8; len];
    if len > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    // /gen/<文件> 是音频直出（wav 二进制），不走通用的 JSON handle（同 /api/export）。
    if method == "GET" && path.starts_with("/gen/") {
        let (code, bytes, ctype) = gen_route(dir, &path);
        respond(&mut stream, code, ctype, &bytes);
        return;
    }
    // /media/<path> 是媒体原文件直出（视频/图片/音频，带 Range），不走 JSON handle。
    if method == "GET" && path.starts_with("/media/") {
        let (code, bytes, ctype, content_range) = media_route(dir, &path, range.as_deref());
        respond_extra(&mut stream, code, ctype, &bytes, content_range.as_deref());
        return;
    }
    // /api/export 是文件下载（带 Content-Disposition），不走通用的 JSON handle。
    // 但错误响应是 JSON：不带下载头、不冒充 octet-stream 附件。
    if method == "GET" && path == "/api/export" {
        let (code, bytes) = export_route(dir);
        if code != 200 {
            respond(&mut stream, code, JSON, &bytes);
            return;
        }
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Disposition: attachment; filename=\"export.otio\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&bytes);
        return;
    }
    // /api/export/attribution.txt 是署名清单下载（D128，text/plain 附件），
    // 与 /api/export 各归其主；错误响应是 JSON，不带下载头、不冒充附件。
    if method == "GET" && path == "/api/export/attribution.txt" {
        let (code, bytes) = export_attribution_route(dir);
        if code != 200 {
            respond(&mut stream, code, JSON, &bytes);
            return;
        }
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Disposition: attachment; filename=\"attribution.txt\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&bytes);
        return;
    }
    // /api/render* 是渲染任务接口（B-B3）：POST 起任务、GET 查状态/下载成片、
    // POST /cancel 取消；不走通用的 JSON handle（下载要返回二进制，起任务要 202）。
    if path == "/api/render" || path.starts_with("/api/render/") {
        serve_render(&mut stream, dir, render_state, &method, &path);
        return;
    }
    let (code, text, ctype) = handle(dir, &method, &path, &body);
    respond(&mut stream, code, ctype, text.as_bytes());
}

pub fn run(dir: &Path, port: u16) -> ExitCode {
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("启动失败：{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    println!(
        "脚本视图：http://127.0.0.1:{port}/  （工程：{}，按 Ctrl+C 停止）",
        dir.display()
    );
    // 上次服务没跑完的渲染记 failed，不续跑（B-B3，状态记 build/render-status.json）。
    mark_stale_render_failed(dir);
    let lock = Arc::new(Mutex::new(()));
    let render_state = Arc::new(Mutex::new(RenderState::new()));
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                let d = dir.to_path_buf();
                let l = Arc::clone(&lock);
                let r = Arc::clone(&render_state);
                std::thread::spawn(move || serve_conn(s, &d, &l, &r));
            }
            Err(e) => eprintln!("连接失败：{e}"),
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// 复制一份 min_explainer 夹具到临时目录（可写、可改）。tag 让并行跑的测试各用各的目录。
    fn copy_fixture(tag: &str) -> std::path::PathBuf {
        let from =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../golden/fixtures/min_explainer");
        let to = std::env::temp_dir().join(format!("clip-web-test-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&to);
        copy_dir(&from, &to);
        to
    }

    fn copy_dir(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for e in fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            // 样例工程上跑过网页 / 命令行会留下 history/：测试从干净工程开始
            if e.file_name() == "history" {
                continue;
            }
            let t = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_dir(&e.path(), &t);
            } else {
                fs::copy(e.path(), t).unwrap();
            }
        }
    }

    #[test]
    fn project_lists_script() {
        let dir = copy_fixture("project");
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "ok");
        assert_eq!(v["total_cs"], 1080);
        assert_eq!(v["sections"][0]["id"], "S1");
        assert_eq!(v["sections"][1]["beats"][0]["narration"]["id"], "n:S2.1");
        assert_eq!(v["sections"][1]["beats"][0]["narration"]["must"], true);
        assert_eq!(v["sections"][1]["beats"][1]["narration"]["must"], false);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn retext_via_api_updates_total() {
        let dir = copy_fixture("retext");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/retext",
            "{\"id\":\"n:S2.2\",\"text\":\"数据出来了，没有一项指标达标。\"}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "applied");
        assert_eq!(v["total_before_cs"], 1080);
        assert!(v["total_after_cs"].as_i64().unwrap() < 1080);
        assert_eq!(
            v["project"]["sections"][1]["beats"][1]["narration"]["text"],
            "数据出来了，没有一项指标达标。"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_includes_timeline() {
        let dir = copy_fixture("timeline");
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200);
        let v: Value = serde_json::from_str(&body).unwrap();
        // 节拍带起点与停顿 flex 区间（拖动的夹取范围）
        let b1 = &v["sections"][1]["beats"][0];
        assert_eq!(b1["id"], "S2.b1");
        assert_eq!(b1["start_cs"], 280);
        assert_eq!(b1["pause_cs"], 40);
        assert_eq!(b1["pause_min_cs"], 20);
        assert_eq!(b1["pause_max_cs"], 80);
        assert_eq!(b1["pause_after_cs"], 40);
        // 轨道：A1 旁白 3 段、A2 音乐 1 段、V1/V2 画面
        let tracks = &v["timeline"]["tracks"];
        assert_eq!(tracks["A1"].as_array().unwrap().len(), 3);
        assert_eq!(tracks["A2"].as_array().unwrap().len(), 1);
        assert_eq!(tracks["A2"][0]["src"], "media/m1.wav");
        assert_eq!(tracks["V1"].as_array().unwrap().len(), 2);
        assert_eq!(tracks["V2"][0]["patches"], json!(["ov1", "ov2"]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_pause_via_api_updates_total() {
        let dir = copy_fixture("setpause");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/set-pause",
            "{\"beat\":\"S2.b1\",\"value_cs\":60}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "applied");
        // 停顿 0.4s → 0.6s：求解后节拍停顿就是 0.6s（总长由求解器重算，吸附可能跟着变）
        assert_eq!(v["total_before_cs"], 1080);
        assert_eq!(v["total_after_cs"], v["project"]["total_cs"]);
        assert_eq!(v["project"]["sections"][1]["beats"][0]["pause_cs"], 60);
        assert_eq!(v["project"]["status"], "ok");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_pause_outside_flex_rejected() {
        let dir = copy_fixture("setpause2");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/set-pause",
            "{\"beat\":\"S2.b1\",\"value_cs\":150}".as_bytes(),
        );
        assert_eq!(code, 400);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "invalid");
        assert!(v["message"].as_str().unwrap().contains("超出 flex 区间"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_includes_bars_and_clip_src_window() {
        let dir = copy_fixture("bars");
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200);
        let v: Value = serde_json::from_str(&body).unwrap();
        // 小节线：M1 从 2.8s 起、每小节 2s（120bpm × 4/4）、用了 4 小节
        assert_eq!(
            v["bars"],
            json!([{"cue": "M1", "start_cs": 280, "bar_cs": 200, "count": 4}])
        );
        // 片段的素材窗口（S2.b1.visual[1]：ov2 裁头后 rec 5.8–6.8s、src 约 4.55–5.5s）
        let c = &v["timeline"]["tracks"]["V2"][0];
        assert_eq!(c["id"], "S2.b1/visual[1]");
        assert_eq!(c["rec_in_cs"], 580);
        assert_eq!(c["rec_out_cs"], 680);
        assert_eq!(c["src_in_cs"], 455);
        assert_eq!(c["src_len_cs"], 95);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn trim_in_via_api_moves_window() {
        let dir = copy_fixture("trimin");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/trim",
            "{\"clip\":\"S2.b1/visual[1]\",\"edge\":\"in\",\"rec_cs\":600}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "applied");
        // 修整只动媒体窗口，不动节拍跨度：总长不变
        assert_eq!(v["total_before_cs"], 1080);
        assert_eq!(v["total_after_cs"], 1080);
        let c = &v["project"]["timeline"]["tracks"]["V2"][0];
        assert_eq!(c["rec_in_cs"], 600);
        assert_eq!(c["src_in_cs"], 474);
        assert_eq!(c["rec_out_cs"], 680);
        let patches = v["project"]["patches"].as_array().unwrap();
        let ov4 = patches.iter().find(|p| p["id"] == "ov4").unwrap();
        assert_eq!(ov4["patch"], "裁头");
        assert_eq!(ov4["target"], "S2.b1.visual[1]");
        assert!(ov4["anchor"].as_str().unwrap().starts_with("shot:B.2@+"));
        let ov = fs::read_to_string(dir.join("overrides.yaml")).unwrap();
        assert!(ov.contains("ov4:"), "{ov}");
        assert!(ov.contains("patch: {cut: in}"), "{ov}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn trim_out_via_api() {
        let dir = copy_fixture("trimout");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/trim",
            "{\"clip\":\"S2.b2/visual[0]\",\"edge\":\"out\",\"rec_cs\":1000}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "applied");
        assert_eq!(v["total_before_cs"], 1080);
        assert_eq!(v["total_after_cs"], 1080);
        // S2.b2.visual[0] 是 b-roll，按角色分在 V2 轨（仓库 build/ 里的时间线是旧产物，别信它）
        let clips = v["project"]["timeline"]["tracks"]["V2"].as_array().unwrap();
        let c = clips.iter().find(|c| c["id"] == "S2.b2/visual[0]").unwrap();
        assert_eq!(c["rec_out_cs"], 1000);
        assert_eq!(c["src_len_cs"], 320);
        let patches = v["project"]["patches"].as_array().unwrap();
        let ov4 = patches.iter().find(|p| p["id"] == "ov4").unwrap();
        assert_eq!(ov4["patch"], "裁尾");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn trim_second_time_updates_same_patch() {
        let dir = copy_fixture("trimtwice");
        let trim = |rec_cs: i64| {
            handle(
                &dir,
                "POST",
                "/api/trim",
                format!("{{\"clip\":\"S2.b1/visual[1]\",\"edge\":\"in\",\"rec_cs\":{rec_cs}}}")
                    .as_bytes(),
            )
        };
        let (code, body, _) = trim(600);
        assert_eq!(code, 200, "{body}");
        let (code, body, _) = trim(620);
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            v["project"]["timeline"]["tracks"]["V2"][0]["rec_in_cs"],
            620
        );
        // 同槽位同边再修：改 ov4 的锚点，不新建 ov5
        let ov = fs::read_to_string(dir.join("overrides.yaml")).unwrap();
        assert!(ov.contains("ov4:"), "{ov}");
        assert!(!ov.contains("ov5:"), "{ov}");
        let _ = fs::remove_dir_all(&dir);
    }

    // 阶段 4 M3：旁白音频可用性（audio_url）与 /gen/ 直出
    fn set_lock_hash(dir: &Path, id: &str, hash: &str) {
        let path = dir.join("locks/tts.lock.json");
        let mut v: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        v["entries"][id]["hash"] = json!(hash);
        fs::write(&path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
    }

    fn narration_audio_url(v: &Value, id: &str) -> Option<String> {
        for s in v["sections"].as_array().unwrap() {
            for b in s["beats"].as_array().unwrap() {
                if b["narration"]["id"] == id {
                    return b["narration"]["audio_url"].as_str().map(str::to_string);
                }
            }
        }
        panic!("旁白 {id} 不在 project 里");
    }

    #[test]
    fn project_marks_narration_without_audio() {
        // 夹具：三句全是 stub 锁、无 gen/ 文件 → audio_url 全是 null
        let dir = copy_fixture("m3-noaudio");
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(narration_audio_url(&v, "n:S1.1"), None);
        assert_eq!(narration_audio_url(&v, "n:S2.1"), None);
        assert_eq!(narration_audio_url(&v, "n:S2.2"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_marks_narration_with_real_audio() {
        // 只有 hash 是真的且 gen/ 里真有文件那句才有 audio_url
        let dir = copy_fixture("m3-audio");
        fs::create_dir_all(dir.join("gen")).unwrap();
        fs::write(dir.join("gen/n_S2.2.wav"), b"RIFF....WAVE").unwrap();
        set_lock_hash(&dir, "n:S2.2", "mimo-v2.5-tts:deadbeef");
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            narration_audio_url(&v, "n:S2.2"),
            Some("/gen/n_S2.2.wav".to_string())
        );
        assert_eq!(narration_audio_url(&v, "n:S1.1"), None);
        assert_eq!(narration_audio_url(&v, "n:S2.1"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_real_hash_without_file_is_not_audio() {
        // hash 是真的、文件被删了 → 播不出来，audio_url 仍是 null
        let dir = copy_fixture("m3-nofile");
        set_lock_hash(&dir, "n:S2.2", "mimo-v2.5-tts:deadbeef");
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(narration_audio_url(&v, "n:S2.2"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gen_route_serves_wav() {
        let dir = copy_fixture("m3-gen");
        fs::create_dir_all(dir.join("gen")).unwrap();
        fs::write(dir.join("gen/n_S2.2.wav"), b"RIFF....WAVE").unwrap();
        let (code, bytes, ctype) = gen_route(&dir, "/gen/n_S2.2.wav");
        assert_eq!(code, 200);
        assert_eq!(ctype, "audio/wav");
        assert_eq!(bytes, b"RIFF....WAVE");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gen_route_rejects_traversal_non_wav_and_missing() {
        let dir = copy_fixture("m3-gen2");
        fs::create_dir_all(dir.join("gen")).unwrap();
        fs::write(dir.join("gen/n_S2.2.wav"), b"RIFF").unwrap();
        for bad in [
            "/gen/../locks/tts.lock.json",
            "/gen/sub/n_S2.2.wav",
            "/gen/n_S2.2.mp3",
            "/gen/..\\locks\\tts.lock.json",
            "/gen/",
            "/gen",
        ] {
            let (code, _, _) = gen_route(&dir, bad);
            assert_eq!(code, 404, "{bad}");
        }
        let (code, _, _) = gen_route(&dir, "/gen/n_S9.9.wav");
        assert_eq!(code, 404);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_route_serves_full_file_and_range() {
        // B-A1：整包 200 + 单段 Range 206（闭区间/开区间/后缀段）
        let dir = copy_fixture("media-full");
        fs::create_dir_all(dir.join("media/user_upload")).unwrap();
        let data: Vec<u8> = (0..100u8).collect();
        fs::write(dir.join("media/user_upload/t.mp4"), &data).unwrap();
        let (code, bytes, ctype, cr) = media_route(&dir, "/media/media/user_upload/t.mp4", None);
        assert_eq!(code, 200);
        assert_eq!(ctype, "video/mp4");
        assert_eq!(cr, None);
        assert_eq!(bytes, data);
        let (code, bytes, _, cr) =
            media_route(&dir, "/media/media/user_upload/t.mp4", Some("bytes=10-19"));
        assert_eq!(code, 206);
        assert_eq!(bytes, data[10..20]);
        assert_eq!(cr.as_deref(), Some("bytes 10-19/100"));
        let (code, bytes, _, cr) =
            media_route(&dir, "/media/media/user_upload/t.mp4", Some("bytes=90-"));
        assert_eq!(code, 206);
        assert_eq!(bytes, data[90..100]);
        assert_eq!(cr.as_deref(), Some("bytes 90-99/100"));
        let (code, bytes, _, cr) =
            media_route(&dir, "/media/media/user_upload/t.mp4", Some("bytes=-10"));
        assert_eq!(code, 206);
        assert_eq!(bytes, data[90..100]);
        assert_eq!(cr.as_deref(), Some("bytes 90-99/100"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_route_range_unsatisfiable_is_416() {
        // B-A1：首 ≥ 总长、后缀 0 → 416 + bytes */total
        let dir = copy_fixture("media-416");
        fs::create_dir_all(dir.join("media/user_upload")).unwrap();
        fs::write(dir.join("media/user_upload/t.mp4"), vec![0u8; 100]).unwrap();
        for bad in ["bytes=100-200", "bytes=150-", "bytes=-0"] {
            let (code, bytes, _, cr) =
                media_route(&dir, "/media/media/user_upload/t.mp4", Some(bad));
            assert_eq!(code, 416, "{bad}");
            assert!(bytes.is_empty());
            assert_eq!(cr.as_deref(), Some("bytes */100"), "{bad}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_route_malformed_range_is_ignored() {
        // B-A1：写坏的 Range（非数字、多段、未知单位）只当没 Range，不杀播放
        let dir = copy_fixture("media-badrange");
        fs::create_dir_all(dir.join("media/user_upload")).unwrap();
        let data: Vec<u8> = (0..100u8).collect();
        fs::write(dir.join("media/user_upload/t.mp4"), &data).unwrap();
        for bad in [
            "bytes=abc",
            "bytes=0-9,20-29",
            "items=0-9",
            "bytes=",
            "bytes=10",
        ] {
            let (code, bytes, _, cr) =
                media_route(&dir, "/media/media/user_upload/t.mp4", Some(bad));
            assert_eq!(code, 200, "{bad}");
            assert_eq!(bytes, data, "{bad}");
            assert_eq!(cr, None, "{bad}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_route_rejects_traversal_other_dirs_unknown_ext_missing() {
        // B-A1：`..`、其他顶层目录、未知扩展名、不存在的文件、空路径一律 404
        let dir = copy_fixture("media-404");
        fs::create_dir_all(dir.join("media/user_upload")).unwrap();
        fs::write(dir.join("media/user_upload/t.mp4"), b"DATA").unwrap();
        fs::write(dir.join("media/user_upload/t.xyz"), b"DATA").unwrap();
        for bad in [
            "/media/../intent.yaml",
            "/media/media/../../intent.yaml",
            "/media/media/user_upload/../../intent.yaml",
            "/media/intent.yaml",
            "/media/gen/../intent.yaml",
            "/media/media/user_upload/t.xyz",
            "/media/media/user_upload/missing.mp4",
            "/media/",
            "/media",
            "/media/media/user_upload/t.mp4/",
        ] {
            let (code, _, _, _) = media_route(&dir, bad, None);
            assert_eq!(code, 404, "{bad}");
        }
        // gen/ 目录同样可读（任务书口径），扩展名表里有 wav
        fs::create_dir_all(dir.join("gen")).unwrap();
        fs::write(dir.join("gen/n_S1.1.wav"), b"RIFF").unwrap();
        let (code, bytes, ctype, _) = media_route(&dir, "/media/gen/n_S1.1.wav", None);
        assert_eq!(code, 200);
        assert_eq!(ctype, "audio/wav");
        assert_eq!(bytes, b"RIFF");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn trim_outside_clip_is_rejected() {
        let dir = copy_fixture("trimbad");
        // 修整点在片段外（V2 片段是 580–680cs）
        for rec_cs in [500, 680, 700] {
            let (code, body, _) = handle(
                &dir,
                "POST",
                "/api/trim",
                format!("{{\"clip\":\"S2.b1/visual[1]\",\"edge\":\"in\",\"rec_cs\":{rec_cs}}}")
                    .as_bytes(),
            );
            assert_eq!(code, 400, "rec_cs={rec_cs}: {body}");
        }
        // 边写错、不是画面片段，都被拒
        let (code, _, _) = handle(
            &dir,
            "POST",
            "/api/trim",
            "{\"clip\":\"S2.b1/visual[1]\",\"edge\":\"middle\",\"rec_cs\":600}".as_bytes(),
        );
        assert_eq!(code, 400);
        let (code, _, _) = handle(
            &dir,
            "POST",
            "/api/trim",
            "{\"clip\":\"S2.b1/voice\",\"edge\":\"in\",\"rec_cs\":300}".as_bytes(),
        );
        assert_eq!(code, 400);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn trim_frozen_section_is_rejected() {
        let dir = copy_fixture("trimfrozen");
        let (code, _, _) = handle(
            &dir,
            "POST",
            "/api/freeze",
            "{\"section\":\"S2\"}".as_bytes(),
        );
        assert_eq!(code, 200);
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/trim",
            "{\"clip\":\"S2.b1/visual[1]\",\"edge\":\"in\",\"rec_cs\":600}".as_bytes(),
        );
        assert_eq!(code, 400, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "forbidden");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_beat_via_api_ripples_total() {
        let dir = copy_fixture("removebeat");
        // 删 S1.b1（S1 唯一的节拍）= 删整个 S1 段，下游 S2 前移到 0；
        // 总长 1080 → 856cs：剩下的 800cs 被求解器按最多 8% 慢放拉伸（800×1.07），
        // 去够 11s 目标的下限窗口，不是精确减掉 S1 的 280cs
        let (code, body, _) = handle(&dir, "POST", "/api/remove", "{\"id\":\"S1.b1\"}".as_bytes());
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "applied");
        assert_eq!(v["total_before_cs"], 1080);
        assert_eq!(v["total_after_cs"], 856);
        assert_eq!(v["project"]["sections"][0]["id"], "S2");
        assert_eq!(v["project"]["sections"][0]["beats"][0]["start_cs"], 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_includes_min_and_patches() {
        let dir = copy_fixture("minpatch");
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200);
        let v: Value = serde_json::from_str(&body).unwrap();
        // 段落最短时长（预算条的下限）：S1 2.42s、S2 6.70s
        assert_eq!(v["sections"][0]["min_cs"], 242);
        assert_eq!(v["sections"][1]["min_cs"], 670);
        // 补丁：3 条，锚点与种类如 overrides.yaml
        let patches = v["patches"].as_array().unwrap();
        assert_eq!(patches.len(), 3);
        assert_eq!(patches[0]["id"], "ov1");
        assert_eq!(patches[0]["anchor"], "n:S2.1.w2");
        assert_eq!(patches[0]["patch"], "exposure +0.3");
        assert_eq!(patches[1]["id"], "ov2");
        assert_eq!(patches[1]["patch"], "裁头");
        assert_eq!(patches[2]["anchor"], "shot:B.3@+1s");
        // 词锚点候选（锁文件里的 TTS 分词）：三句共 6+9+8 = 23 个
        let words = v["word_anchors"].as_array().unwrap();
        assert_eq!(words.len(), 23);
        assert!(words.iter().any(|w| w == "n:S2.1.w5"));
        assert!(words.iter().any(|w| w == "n:S2.2.w8"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_budget_declared_and_cleared() {
        let dir = copy_fixture("budget");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/set-budget",
            "{\"section\":\"S2\",\"value_cs\":900}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "applied");
        assert_eq!(v["project"]["sections"][1]["budget_cs"], 900);
        assert_eq!(v["project"]["sections"][1]["budget_kind"], "declared");
        assert_eq!(v["total_after_cs"], v["project"]["total_cs"]);
        // 清除声明，回到推导值
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/set-budget",
            "{\"section\":\"S2\",\"value_cs\":null}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["project"]["sections"][1]["budget_kind"], "derived");
        assert!(v["project"]["sections"][1]["budget_cs"].is_null());
        assert_eq!(v["project"]["total_cs"], 1080);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_budget_negative_rejected() {
        let dir = copy_fixture("budgetneg");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/set-budget",
            "{\"section\":\"S2\",\"value_cs\":-10}".as_bytes(),
        );
        assert_eq!(code, 400);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "invalid");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn anchor_moves_patch() {
        let dir = copy_fixture("anchor");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/anchor",
            "{\"patch\":\"ov1\",\"at\":\"n:S2.1.w5\"}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "applied");
        assert_eq!(v["project"]["patches"][0]["anchor"], "n:S2.1.w5");
        let ov = fs::read_to_string(dir.join("overrides.yaml")).unwrap();
        assert!(ov.contains("n:S2.1.w5"));
        // 不认识的锚点被拒
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/anchor",
            "{\"patch\":\"ov1\",\"at\":\"bogus\"}".as_bytes(),
        );
        assert_eq!(code, 400);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "invalid");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_section_via_api_to_front() {
        let dir = copy_fixture("movefront");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/move",
            "{\"section\":\"S2\",\"after\":null}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "applied");
        // 重排不改总长，只改顺序
        assert_eq!(v["total_before_cs"], 1080);
        assert_eq!(v["total_after_cs"], 1080);
        assert_eq!(v["project"]["sections"][0]["id"], "S2");
        assert_eq!(v["project"]["sections"][1]["id"], "S1");
        let structure = fs::read_to_string(dir.join("structure.yaml")).unwrap();
        assert!(structure.contains("sequence: [S2, S1]"), "{structure}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_section_via_api_after() {
        let dir = copy_fixture("moveafter");
        // 先把 S2 移到最前，再把它移回 S1 后面：两步都走 after 的语义
        let (code, _, _) = handle(
            &dir,
            "POST",
            "/api/move",
            "{\"section\":\"S2\",\"after\":null}".as_bytes(),
        );
        assert_eq!(code, 200);
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/move",
            "{\"section\":\"S2\",\"after\":\"S1\"}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "applied");
        assert_eq!(v["project"]["sections"][0]["id"], "S1");
        assert_eq!(v["project"]["sections"][1]["id"], "S2");
        let structure = fs::read_to_string(dir.join("structure.yaml")).unwrap();
        assert!(structure.contains("sequence: [S1, S2]"), "{structure}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_unknown_section_rejected() {
        let dir = copy_fixture("movebad");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/move",
            "{\"section\":\"S9\",\"after\":null}".as_bytes(),
        );
        assert_eq!(code, 400);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "invalid");
        assert!(v["message"].as_str().unwrap().contains("不存在"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_self_after_rejected() {
        let dir = copy_fixture("moveself");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/move",
            "{\"section\":\"S2\",\"after\":\"S2\"}".as_bytes(),
        );
        assert_eq!(code, 400);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "invalid");
        assert!(v["message"].as_str().unwrap().contains("不能移到自己后面"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_frozen_section_rejected() {
        let dir = copy_fixture("movefrozen");
        let (code, _, _) = handle(
            &dir,
            "POST",
            "/api/freeze",
            "{\"section\":\"S2\"}".as_bytes(),
        );
        assert_eq!(code, 200);
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/move",
            "{\"section\":\"S2\",\"after\":null}".as_bytes(),
        );
        assert_eq!(code, 400);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "forbidden");
        assert!(v["message"].as_str().unwrap().contains("已冻结"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_search_via_api() {
        let dir = copy_fixture("media");
        // 空查询列出全部 4 个镜头
        let (code, body, _) = handle(&dir, "POST", "/api/media", b"{}");
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["shots"].as_array().unwrap().len(), 4);
        assert_eq!(v["shots"][0]["shot"], "shot:A.1");
        assert_eq!(v["shots"][0]["dur_cs"], 2000);
        // 按 desc 值搜：主持人只在 A.1、A.2
        let (code, body, _) = handle(&dir, "POST", "/api/media", "{\"q\":\"主持人\"}".as_bytes());
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        let ids: Vec<&str> = v["shots"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|x| x["shot"].as_str())
            .collect();
        assert_eq!(ids, ["shot:A.1", "shot:A.2"]);
        // 按镜头 ID 搜
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/media",
            "{\"q\":\"shot:B.3\"}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["shots"].as_array().unwrap().len(), 1);
        assert_eq!(v["shots"][0]["used_by"], json!(["S2.b2.visual[0]"]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn candidates_via_api() {
        let dir = copy_fixture("cands");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/candidates",
            "{\"slot\":\"S2.b1.visual[1]\"}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["current"], "shot:B.2");
        let c = v["candidates"].as_array().unwrap();
        assert_eq!(c.len(), 3);
        let order: Vec<&str> = c.iter().filter_map(|x| x["shot"].as_str()).collect();
        assert_eq!(order, ["shot:B.3", "shot:A.1", "shot:A.2"]);
        assert_eq!(c[0]["fit"], "够长");
        assert_eq!(c[0]["dur_cs"], 600);
        assert_eq!(c[0]["op"]["target"], "S2.b1.visual[1]");
        // 不存在的槽位被拒
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/candidates",
            "{\"slot\":\"S2.b1.visual[9]\"}".as_bytes(),
        );
        assert_eq!(code, 400);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "invalid");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_visuals_include_shot() {
        let dir = copy_fixture("visShot");
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200);
        let v: Value = serde_json::from_str(&body).unwrap();
        let vis = &v["sections"][1]["beats"][1]["visuals"][0];
        assert_eq!(vis["shot"], "shot:B.3");
        assert_eq!(vis["role"], "b-roll");
        assert_eq!(vis["fit"], "fill");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_via_api_updates_content() {
        let dir = copy_fixture("swap");
        // S2.b1.visual[1] 从 B.2 换成 B.3（B.3 够长，状态保持 ok）
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/swap",
            "{\"target\":\"S2.b1.visual[1]\",\"shot\":\"shot:B.3\"}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "applied");
        assert!(!v["changeset"].as_str().unwrap().is_empty());
        assert_eq!(
            v["project"]["sections"][1]["beats"][0]["visuals"][1]["shot"],
            "shot:B.3"
        );
        let content = fs::read_to_string(dir.join("content.yaml")).unwrap();
        assert!(
            content.contains("shot:B.3"),
            "content.yaml 应写进新镜头：{content}"
        );
        // 再换回来，恢复原状
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/swap",
            "{\"target\":\"S2.b1.visual[1]\",\"shot\":\"shot:B.2\"}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            v["project"]["sections"][1]["beats"][0]["visuals"][1]["shot"],
            "shot:B.2"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_unknown_shot_rejected() {
        let dir = copy_fixture("swapbad");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/swap",
            "{\"target\":\"S2.b2.visual[0]\",\"shot\":\"shot:Z.9\"}".as_bytes(),
        );
        assert_eq!(code, 400);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "invalid");
        assert!(v["message"].as_str().unwrap().contains("不在素材索引中"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_frozen_beat_rejected() {
        let dir = copy_fixture("swapfrozen");
        let (code, _, _) = handle(
            &dir,
            "POST",
            "/api/freeze",
            "{\"section\":\"S2\"}".as_bytes(),
        );
        assert_eq!(code, 200);
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/swap",
            "{\"target\":\"S2.b2.visual[0]\",\"shot\":\"shot:B.2\"}".as_bytes(),
        );
        assert_eq!(code, 400);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "forbidden");
        assert!(v["message"].as_str().unwrap().contains("已冻结"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_returns_otio_timeline() {
        let dir = copy_fixture("export");
        let (code, bytes) = export_route(&dir);
        assert_eq!(code, 200, "{}", String::from_utf8_lossy(&bytes));
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["OTIO_SCHEMA"], "Timeline.1");
        assert_eq!(v["name"], dir.file_name().unwrap().to_str().unwrap());
        let tracks = v["tracks"]["children"].as_array().unwrap();
        assert_eq!(tracks.len(), 4);
        // V1 两段 + 中间一个 Gap；V2 前导 Gap + 变速片段
        let v1 = &tracks[0];
        assert_eq!(v1["name"], "V1");
        assert_eq!(v1["children"].as_array().unwrap().len(), 3);
        let v2 = &tracks[1];
        assert_eq!(v2["children"][0]["OTIO_SCHEMA"], "Gap.1");
        assert_eq!(v2["children"][1]["name"], "S2.b1/visual[1]");
        assert_eq!(
            v2["children"][1]["effects"][0]["OTIO_SCHEMA"],
            "LinearTimeWarp.1"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_blocked_by_unresolved_placeholders() {
        let dir = copy_fixture("export-blocked");
        std::fs::write(
            dir.join("generators.yaml"),
            "format: 1\ngenerators: []\nplaceholders:\n  - id: gen:img.S2.1\n    kind: image\n    state: library_miss\n    spec_summary: 火星表面行走\n    package: lib-image\n    progress: [0, 1]\n    est_cost: {amount: 0, currency: USD, formula: 库内命中零 token、零费用, confidence: exact}\n    reason: ''\n    created_by: human\n    fallback: 继续剪辑其他部分\n",
        )
        .unwrap();
        let (code, bytes) = export_route(&dir);
        assert_eq!(code, 409, "{}", String::from_utf8_lossy(&bytes));
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["status"], "export_blocked");
        assert_eq!(v["code"], "unresolved_placeholders");
        assert_eq!(v["unresolved"][0]["id"], "gen:img.S2.1");
        assert_eq!(v["unresolved"][0]["state"], "library_miss");
        assert_eq!(v["options"].as_array().unwrap().len(), 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_waiting_while_generating() {
        let dir = copy_fixture("export-waiting");
        std::fs::write(
            dir.join("generators.yaml"),
            "format: 1\ngenerators: []\nplaceholders:\n  - id: gen:vid.S2.2\n    kind: video\n    state: generating\n    spec_summary: 海浪\n    package: lib-video\n    progress: [0, 1]\n    est_cost: {amount: 0, currency: USD, formula: 库内命中零 token、零费用, confidence: exact}\n    reason: ''\n    created_by: human\n    fallback: 继续剪辑其他部分\n",
        )
        .unwrap();
        let (code, bytes) = export_route(&dir);
        assert_eq!(code, 409, "{}", String::from_utf8_lossy(&bytes));
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["status"], "export_waiting");
        assert_eq!(v["code"], "generation_in_progress");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 夹具索引追加 provenance 行（与 `attribution_cli.rs` 同款三档：
    /// a.mp4 clean、b.mp4 unknown、m1.wav attribution）。
    fn write_provenance(dir: &Path) {
        let rows = "provenance:\n  media/a.mp4: {source_url: \"https://pixabay.com/videos/a\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://example.com/license\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/b.mp4: {source_url: \"https://pixabay.com/videos/b\", source_platform: pixabay, author: Someone, license: unknown, license_url: \"https://example.com/license\", attribution: \"\", risk: unknown, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m1.wav: {source_url: \"https://incompetech.com/music/m1\", source_platform: pixabay, author: Someone, license: cc-by, license_url: \"https://example.com/license\", attribution: \"Kevin MacLeod (incompetech.com)\", risk: attribution, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n";
        let path = dir.join("media/index.yaml");
        let mut index = fs::read_to_string(&path).unwrap();
        index.push_str(rows);
        fs::write(path, index).unwrap();
    }

    #[test]
    fn export_attribution_returns_same_list_as_cli() {
        // D128：Web 清单与 CLI `clip export` 写盘的 build/attribution.txt
        // 同一口径（clean 不列、attribution 必列、unknown 标来源不明），
        // 且与共享函数 build_attribution 算出的同一份清单逐字节一致。
        let dir = copy_fixture("export-attr");
        write_provenance(&dir);
        let (code, bytes) = export_attribution_route(&dir);
        assert_eq!(code, 200, "{}", String::from_utf8_lossy(&bytes));
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains("media/a.mp4"), "clean 不列：{text}");
        assert!(
            text.contains(
                "media/m1.wav | Kevin MacLeod (incompetech.com) | cc-by | https://incompetech.com/music/m1"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "media/b.mp4 | 来源不明，需人工复核 | unknown | https://pixabay.com/videos/b"
            ),
            "{text}"
        );
        assert!(
            text.contains("# 共 2 条（attribution 1 条，来源不明 1 条）"),
            "{text}"
        );
        // 同一编译结果 + 同一 provenance 表过共享函数，应得同一份清单。
        let (src, timeline) = compile_timeline_for_export(&dir).unwrap();
        let p = core_store::load_for_execute(&src).unwrap();
        let (expected, _, _) = crate::attribution::build_attribution(
            &crate::attribution::used_srcs(&timeline),
            &p.media.provenance,
        );
        assert_eq!(text, expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_attribution_blocked_by_unresolved_placeholders() {
        // D128：清单端点与 /api/export 同一个 D27 gate，阻塞时同样 409。
        let dir = copy_fixture("export-attr-blocked");
        std::fs::write(
            dir.join("generators.yaml"),
            "format: 1\ngenerators: []\nplaceholders:\n  - id: gen:img.S2.1\n    kind: image\n    state: library_miss\n    spec_summary: 火星表面行走\n    package: lib-image\n    progress: [0, 1]\n    est_cost: {amount: 0, currency: USD, formula: 库内命中零 token、零费用, confidence: exact}\n    reason: ''\n    created_by: human\n    fallback: 继续剪辑其他部分\n",
        )
        .unwrap();
        let (code, bytes) = export_attribution_route(&dir);
        assert_eq!(code, 409, "{}", String::from_utf8_lossy(&bytes));
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["status"], "export_blocked");
        assert_eq!(v["code"], "unresolved_placeholders");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn freeze_and_unfreeze_section() {
        let dir = copy_fixture("freeze");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/freeze",
            "{\"section\":\"S2\"}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "frozen");
        assert_eq!(v["project"]["sections"][1]["frozen"], true);
        assert!(dir.join("frozen/S2.json").exists());
        // 决策 32：网页冻结也记一条作者为人的直接变更集
        let cs = v["changeset"].as_str().expect("冻结要记历史").to_string();
        let rec: Value = serde_json::from_str(
            &fs::read_to_string(dir.join(format!("history/{}.json", cs.replace(':', "_"))))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(rec["by"], "human");
        assert_eq!(rec["files"], json!(["frozen/S2.json"]));
        assert!(
            rec["direct"]["before"]["frozen/S2.json"].is_null(),
            "冻结前没有这个文件"
        );
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/unfreeze",
            "{\"section\":\"S2\"}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "unfrozen");
        assert_eq!(v["project"]["sections"][1]["frozen"], false);
        assert!(!dir.join("frozen/S2.json").exists());
        // 没冻结的再解冻，被拒
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/unfreeze",
            "{\"section\":\"S2\"}".as_bytes(),
        );
        assert_eq!(code, 400);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert!(v["message"].as_str().unwrap().contains("没有冻结"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn freeze_unknown_section_rejected() {
        let dir = copy_fixture("freezebad");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/freeze",
            "{\"section\":\"S9\"}".as_bytes(),
        );
        assert_eq!(code, 400);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "invalid");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn retext_must_words_rejected() {
        let dir = copy_fixture("must");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/retext",
            "{\"id\":\"n:S2.1\",\"text\":\"这个计划一开始就失败了。\"}".as_bytes(),
        );
        assert_eq!(code, 400);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "forbidden");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_must_rejected() {
        let dir = copy_fixture("remove");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/remove",
            "{\"id\":\"n:S2.1\"}".as_bytes(),
        );
        assert_eq!(code, 400);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "forbidden");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn page_serves() {
        let dir = copy_fixture("page");
        let (code, body, ctype) = handle(&dir, "GET", "/", b"");
        assert_eq!(code, 200);
        assert!(ctype.starts_with("text/html"));
        assert!(body.contains("脚本视图"));
        assert!(body.contains("大纲"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_json_carries_mood_and_words_estimated() {
        let dir = copy_fixture("mood");
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["sections"][0]["mood"], "平静");
        assert_eq!(v["sections"][1]["mood"], "上扬");
        // 夹具锁文件是 stub 时代的：词时间都是估算标记的缺省值 false
        let n = &v["sections"][0]["beats"][0]["narration"];
        assert_eq!(n["words_estimated"], false);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_json_marks_voice_only_change() {
        // 复现：文本不动、只换声音包 → 锁里的音频是旧声音，/api/project 须标出。
        let dir = copy_fixture("voice-change");
        // 先让 n:S1.1 的锁 hash 成为“用茉莉合成过”的真实指纹。
        let spoken = core_model::spoken_text("城市的夜晚，从不真正入睡。");
        write_real_hash(&dir, "n:S1.1", "茉莉", &spoken);
        // 只换声音包：茉莉 → 小吴，文本一字不动。
        fs::write(
            dir.join("voices.yaml"),
            "narrator: {provider: mimo, voice: 小吴, rate: 1.0}\n",
        )
        .unwrap();
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        let n = &v["sections"][0]["beats"][0]["narration"];
        assert_eq!(n["id"], "n:S1.1");
        assert_eq!(n["estimated"], false, "文本没改过，不标「估算」: {v}");
        assert_eq!(n["voice_changed"], true, "只换了声音包，须标出: {v}");
        // 其余句子没动，不标。
        let n21 = &v["sections"][1]["beats"][0]["narration"];
        assert_eq!(n21["voice_changed"], false, "{v}");
        let n22 = &v["sections"][1]["beats"][1]["narration"];
        assert_eq!(n22["voice_changed"], false, "{v}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_json_no_mark_when_voice_unchanged() {
        // 文本不变、声音包不变 → 两标签都不标。
        let dir = copy_fixture("voice-same");
        let spoken = core_model::spoken_text("城市的夜晚，从不真正入睡。");
        write_real_hash(&dir, "n:S1.1", "茉莉", &spoken);
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        let n = &v["sections"][0]["beats"][0]["narration"];
        assert_eq!(n["estimated"], false);
        assert_eq!(n["voice_changed"], false, "{v}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_json_text_change_still_estimated_not_voice_changed() {
        // 文本改过 → 仍标「估算」，不标换声（文本改过的归报告管，不重复标）。
        let dir = copy_fixture("voice-text");
        let spoken = core_model::spoken_text("城市的夜晚，从不真正入睡。");
        write_real_hash(&dir, "n:S1.1", "茉莉", &spoken);
        fs::write(
            dir.join("narration.yaml"),
            "\"n:S1.1\": {text: \"城市的夜晚，从不真正入睡，灯火通明。\", voice: narrator}\n\"n:S2.1\": {text: \"其实，这个计划从一开始就{注定|zhu4ding4}失败了。[停0.3]\", voice: narrator}\n\"n:S2.2\": {text: \"数据显示，三年里没有一项指标达标。\", voice: narrator}\n",
        )
        .unwrap();
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        let n = &v["sections"][0]["beats"][0]["narration"];
        assert_eq!(n["estimated"], true, "{v}");
        assert_eq!(n["voice_changed"], false, "{v}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_json_speed_entry_unaffected() {
        // 变速条目（报告里 speed_ppm，不带 estimated）不受影响：S2 预算压到 6s
        // 逼出 1080000 变速，dur 短于 natural，两个标签都不标。
        let dir = copy_fixture("voice-speed");
        let text = fs::read_to_string(dir.join("structure.yaml")).unwrap();
        fs::write(
            dir.join("structure.yaml"),
            text.replace("budget: 8s", "budget: 6s"),
        )
        .unwrap();
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        for (i, want) in [(0, "n:S2.1"), (1, "n:S2.2")] {
            let n = &v["sections"][1]["beats"][i]["narration"];
            assert_eq!(n["id"], want);
            assert!(
                n["dur_cs"].as_i64().unwrap() < n["natural_cs"].as_i64().unwrap(),
                "变速在生效：{v}"
            );
            assert_eq!(n["estimated"], false, "{v}");
            assert_eq!(n["voice_changed"], false, "{v}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 给一句旁白写真实指纹进锁（按给定预设音色算）：模拟“这句已经用这个声音合成过”。
    fn write_real_hash(dir: &Path, id: &str, preset: &str, spoken: &str) {
        let fp = crate::resynth::fingerprint(
            crate::resynth::MIMO_TTS_MODEL,
            preset,
            1.0f64.to_bits(),
            spoken,
        );
        let path = dir.join("locks/tts.lock.json");
        let mut v: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        v["entries"][id]["hash"] = json!(fp);
        fs::write(path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
    }

    #[test]
    fn project_json_includes_placeholders_with_slot() {
        // D117：/api/project 带 placeholders 数组，每条带同 id 的 generator
        // 条目的 slot（时间线/脚本视图定位用）；无表时为空数组。
        let dir = copy_fixture("ph");
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            v["placeholders"],
            json!([]),
            "无 generators.yaml 时为空数组"
        );
        std::fs::write(
            dir.join("generators.yaml"),
            "format: 1\ngenerators:\n  - id: gen:vid.S2.2\n    kind: video\n    status: library_hit\n    candidate: shot:D.1\n    fingerprint: lib-video:0000000000000000\n    package: lib-video\n    slot: S2.b2.visual[0]\n    pick: 1\n    spec: {subject: 海浪}\n    lock_ref: null\n  - id: gen:mus.S2\n    kind: music\n    status: library_hit\n    candidate: M1\n    fingerprint: lib-music:0000000000000000\n    package: lib-music\n    slot: S2\n    pick: 1\n    spec: {mood: 轻快, duration: 30-120}\n    lock_ref: locks/generate.lock.json#gen:mus.S2\nplaceholders:\n  - id: gen:vid.S2.2\n    kind: video\n    state: generating\n    spec_summary: 海浪\n    package: lib-video\n    progress: [0, 1]\n    est_cost: {amount: 0, currency: USD, formula: 库内命中零 token、零费用, confidence: exact}\n    reason: ''\n    created_by: human\n    fallback: 继续剪辑其他部分\n  - id: gen:mus.S2\n    kind: music\n    state: generating\n    spec_summary: 轻快配乐\n    package: lib-music\n    progress: [0, 1]\n    est_cost: {amount: 0, currency: USD, formula: 库内命中零 token、零费用, confidence: exact}\n    reason: ''\n    created_by: human\n    fallback: 继续剪辑其他部分\n",
        )
        .unwrap();
        let (code, body, _) = handle(&dir, "GET", "/api/project", b"");
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        let phs = v["placeholders"].as_array().unwrap();
        assert_eq!(phs.len(), 2, "{v}");
        assert_eq!(phs[0]["id"], "gen:vid.S2.2");
        assert_eq!(phs[0]["slot"], "S2.b2.visual[0]");
        assert_eq!(phs[0]["state"], "generating");
        assert_eq!(phs[0]["spec_summary"], "海浪");
        assert_eq!(phs[1]["id"], "gen:mus.S2");
        assert_eq!(phs[1]["slot"], "S2");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resynth_stub_pack_fails_without_api_call() {
        let dir = copy_fixture("resynth-stub");
        fs::write(dir.join("voices.yaml"), "narrator: {provider: stub}\n").unwrap();
        let lock_before = fs::read_to_string(dir.join("locks/tts.lock.json")).unwrap();
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/resynth",
            "{\"id\":\"n:S2.2\"}".as_bytes(),
        );
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["outcomes"][0]["status"], "failed");
        assert!(
            v["outcomes"][0]["detail"]
                .as_str()
                .unwrap()
                .contains("替身"),
            "{body}"
        );
        // 失败不写锁文件
        assert_eq!(
            fs::read_to_string(dir.join("locks/tts.lock.json")).unwrap(),
            lock_before
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inbox_review_accepts_ai_changeset() {
        let dir = copy_fixture("inbox-review");
        let src = read_src_r(&dir).unwrap();
        let op = core_collab::Op::Swap {
            target: "S2.b1.visual[0]".into(),
            shot: "shot:A.1".into(),
        };
        let prop = store_propose(&dir, &src, vec![op], "ai:bot", "换镜头").unwrap();
        assert_eq!(
            store_commit(&dir, &prop.id).unwrap()["status"],
            "pending_review"
        );
        let (code, body, _) = handle(&dir, "GET", "/api/inbox", b"");
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["pending"][0]["id"], prop.id.as_str());
        assert_eq!(v["pending"][0]["by"], "ai:bot");
        assert_eq!(v["pending"][0]["stale"], false);
        assert!(v["pending"][0]["impact_text"]
            .as_str()
            .unwrap()
            .contains("时长"));
        assert!(v["count"].as_u64().unwrap() >= 1);
        let req = json!({"id": prop.id, "action": "accept"}).to_string();
        let (code, body, _) = handle(&dir, "POST", "/api/review", req.as_bytes());
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "applied");
        assert!(v["project"]["total_cs"].is_i64());
        let (_, body, _) = handle(&dir, "GET", "/api/inbox", b"");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["pending"], json!([]));
        let content = fs::read_to_string(dir.join("content.yaml")).unwrap();
        assert_eq!(
            content.matches("\"shot:A.1\"").count(),
            2,
            "S1 和 S2.b1 都用 A.1"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inbox_answer_previews_then_commits() {
        let dir = copy_fixture("inbox-answer");
        let cpath = dir.join("content.yaml");
        let c = fs::read_to_string(&cpath).unwrap().replace(
            r#"- {shot: "shot:B.3", role: b-roll, fit: fill}"#,
            r#"- {shot: "shot:B.3", role: b-roll, fit: fixed, len: 6s}"#,
        );
        assert!(c.contains("len: 6s"));
        fs::write(&cpath, c).unwrap();
        let (code, body, _) = handle(&dir, "GET", "/api/inbox", b"");
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        let ids: Vec<&str> = v["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["id"].as_str())
            .collect();
        assert!(ids.contains(&"q:anchor_diverged:ov2"), "{body}");
        let before = fs::read_to_string(dir.join("overrides.yaml")).unwrap();
        let req = json!({"item": "q:anchor_diverged:ov2", "option": "B"}).to_string();
        let (code, body, _) = handle(&dir, "POST", "/api/answer", req.as_bytes());
        assert_eq!(code, 200, "{body}");
        let p: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(p["status"], "proposed");
        assert!(p["impact_text"].is_string());
        assert_eq!(
            fs::read_to_string(dir.join("overrides.yaml")).unwrap(),
            before,
            "试改不落盘"
        );
        let req = json!({"id": p["id"]}).to_string();
        let (code, body, _) = handle(&dir, "POST", "/api/commit", req.as_bytes());
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "applied", "人的变更直接生效：{body}");
        assert!(!fs::read_to_string(dir.join("overrides.yaml"))
            .unwrap()
            .contains("alt:"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inbox_lists_and_closes_ai_questions() {
        let dir = copy_fixture("inbox-ask");
        let q = crate::ask::store_ask(
            &dir,
            "ai:bot",
            "要删哪一句？",
            &["n:S2.1".to_string(), "n:S2.2".to_string()],
            &["S2".to_string()],
        )
        .unwrap();
        let (_, body, _) = handle(&dir, "GET", "/api/inbox", b"");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["questions"][0]["question"], "要删哪一句？");
        let req = json!({"id": q["id"]}).to_string();
        let (code, body, _) = handle(&dir, "POST", "/api/question/close", req.as_bytes());
        assert_eq!(code, 200, "{body}");
        let (_, body, _) = handle(&dir, "GET", "/api/inbox", b"");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["questions"], json!([]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resynth_unknown_sentence_rejected() {
        let dir = copy_fixture("resynth-bad");
        let (code, body, _) = handle(
            &dir,
            "POST",
            "/api/resynth",
            "{\"id\":\"n:S9.9\"}".as_bytes(),
        );
        assert_eq!(code, 400, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert!(v["message"].as_str().unwrap().contains("不存在"), "{body}");
        let _ = fs::remove_dir_all(&dir);
    }

    // ── 阶段 7 档 B：异步渲染（B-B3） ──

    /// 用 ffmpeg 现场生成测试媒体（min_explainer 时间线要用的源文件）：
    /// a.mp4 24 秒（V1 第二段源窗口 20..24s）、b.mp4 16 秒（V2 第二段 12..16s）、
    /// 旁白 wav 按源窗口长、m1.wav 8 秒。ffmpeg 不可用时返回 false（调用方改断言缺失路径）；
    /// ffmpeg 在但生成失败时直接 panic（那是真失败，不静默跳过）。
    fn gen_render_media(dir: &Path) -> bool {
        if !crate::render::ffmpeg_available() {
            return false;
        }
        // 夹具里没有 gen/ 目录，ffmpeg 不会自己建父目录。
        std::fs::create_dir_all(dir.join("gen")).unwrap();
        let gen = |args: &[&str]| {
            let out = std::process::Command::new("ffmpeg")
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "生成测试媒体失败：ffmpeg {args:?} -> {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        let video = |out: &str, dur: &str| {
            gen(&[
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc=duration={dur}:size=320x240:rate=25"),
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                dir.join(out).to_str().unwrap(),
            ])
        };
        let audio = |out: &str, dur: &str| {
            gen(&[
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("sine=frequency=440:duration={dur}"),
                "-c:a",
                "pcm_s16le",
                dir.join(out).to_str().unwrap(),
            ])
        };
        video("media/a.mp4", "24");
        video("media/b.mp4", "16");
        audio("gen/n_S1.1.wav", "2.4");
        audio("gen/n_S2.1.wav", "3.6");
        audio("gen/n_S2.2.wav", "3.2");
        audio("media/m1.wav", "8");
        true
    }

    /// 轮询任务直到终态（done/failed），返回最后一次状态 JSON；超时返回 None。
    #[allow(clippy::disallowed_methods)] // 轮询只管测试等后台线程多久，不影响编译结果的确定性
    fn poll_render_done(
        dir: &Path,
        state: &Arc<Mutex<RenderState>>,
        id: &str,
        secs: u64,
    ) -> Option<Value> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        loop {
            let (code, body) = render_status_route(dir, state, id);
            assert_eq!(code, 200, "{body}");
            let v: Value = serde_json::from_str(&body).unwrap();
            if v["status"] == "done" || v["status"] == "failed" {
                return Some(v);
            }
            if std::time::Instant::now() > deadline {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }

    fn fresh_render_state() -> Arc<Mutex<RenderState>> {
        Arc::new(Mutex::new(RenderState::new()))
    }

    #[test]
    fn render_start_runs_to_done_and_file_downloads() {
        let dir = copy_fixture("render-done");
        let state = fresh_render_state();
        if !gen_render_media(&dir) {
            // 本机无 ffmpeg：起任务应明确报缺 ffmpeg，不编造成功。
            let (code, body) = render_start_route(&dir, &state);
            assert_eq!(code, 500, "{body}");
            assert!(body.contains("ffmpeg"), "{body}");
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        let (code, body) = render_start_route(&dir, &state);
        assert_eq!(code, 202, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        let id = v["job_id"].as_str().unwrap().to_string();
        let done = poll_render_done(&dir, &state, &id, 180).expect("渲染 180 秒内未完成");
        assert_eq!(done["status"], "done", "{done}");
        assert_eq!(done["progress"], 100, "{done}");
        // 产物在盘上，是真 mp4（ftyp 魔数），状态文件也记 done。
        let out = dir.join("build/export.mp4");
        assert!(out.is_file(), "{}", out.display());
        let bytes = fs::read(&out).unwrap();
        assert!(bytes.len() > 1000, "{}", bytes.len());
        assert_eq!(&bytes[4..8], b"ftyp", "不是 mp4");
        let status_file: Value = serde_json::from_str(
            &fs::read_to_string(dir.join("build/render-status.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(status_file["status"], "done");
        assert_eq!(status_file["job_id"], id);
        // 下载路由返回同一文件。
        let (code, file_bytes) = render_file_route(&dir, &state, &id);
        assert_eq!(code, 200);
        assert_eq!(file_bytes, bytes);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_second_start_is_busy_and_cancel_clears() {
        let dir = copy_fixture("render-busy");
        let state = fresh_render_state();
        if !gen_render_media(&dir) {
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        let (code, body) = render_start_route(&dir, &state);
        assert_eq!(code, 202, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        let id = v["job_id"].as_str().unwrap().to_string();
        // 第二个请求 409 busy。
        let (code, body) = render_start_route(&dir, &state);
        assert_eq!(code, 409, "{body}");
        assert!(body.contains("busy"), "{body}");
        // 取消：任务进 failed + "已取消"，不留产物与暂存。
        let (code, body) = render_cancel_route(&state, &id);
        assert_eq!(code, 200, "{body}");
        let done = poll_render_done(&dir, &state, &id, 60).expect("取消后 60 秒内未终态");
        assert_eq!(done["status"], "failed", "{done}");
        assert!(done["error"].as_str().unwrap().contains("已取消"), "{done}");
        assert!(!dir.join("build/export.mp4").exists());
        assert!(!dir.join("build/.export.mp4.part").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_gate_blocked_is_409() {
        let dir = copy_fixture("render-gate");
        let state = fresh_render_state();
        // 一张 library_miss 占位卡：gate 阻塞（generating 只算等待，不是阻塞）。
        fs::write(
            dir.join("generators.yaml"),
            "format: 1\ngenerators: []\nplaceholders:\n  - id: gen:vid.S2.2\n    kind: video\n    state: library_miss\n    spec_summary: test\n    package: lib-video\n    progress: [0, 1]\n    est_cost: {amount: 0, currency: USD, formula: x, confidence: exact}\n    reason: ''\n    created_by: human\n    fallback: x\n",
        )
        .unwrap();
        let (code, body) = render_start_route(&dir, &state);
        assert_eq!(code, 409, "{body}");
        assert!(body.contains("export_blocked"), "{body}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_latest_reports_disk_done() {
        let dir = copy_fixture("render-disk");
        let state = fresh_render_state();
        // 盘上有成片、无任务记录（CLI 渲的片）：最新任务报合成的 done。
        fs::create_dir_all(dir.join("build")).unwrap();
        fs::write(dir.join("build/export.mp4"), b"fake-mp4").unwrap();
        let (code, body) = render_latest_route(&dir, &state);
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "done", "{body}");
        assert_eq!(v["job_id"], "disk", "{body}");
        let (code, bytes) = render_file_route(&dir, &state, "disk");
        assert_eq!(code, 200);
        assert_eq!(bytes, b"fake-mp4");
        // 成片被删后如实报 none，不再假装 done。
        fs::remove_file(dir.join("build/export.mp4")).unwrap();
        let (code, body) = render_latest_route(&dir, &state);
        assert_eq!(code, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "none", "{body}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_stale_job_marked_failed_on_restart() {
        let dir = copy_fixture("render-stale");
        fs::create_dir_all(dir.join("build")).unwrap();
        fs::write(
            dir.join("build/render-status.json"),
            "{\"job_id\":\"r1-1\",\"status\":\"running\",\"progress\":42,\"error\":null}\n",
        )
        .unwrap();
        mark_stale_render_failed(&dir);
        let v: Value = serde_json::from_str(
            &fs::read_to_string(dir.join("build/render-status.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(v["status"], "failed");
        assert!(v["error"].as_str().unwrap().contains("服务重启"), "{v}");
        let _ = fs::remove_dir_all(&dir);
    }
}

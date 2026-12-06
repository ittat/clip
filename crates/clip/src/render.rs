//! 阶段 7 档 B：FFmpeg 合成渲染（B-B1 渲染核心，B-B2 CLI 与 B-B3 Web 共用）。
//!
//! 输入是编译出的 `timeline.json`（轨道 A1 旁白 / A2 音乐 / V1/V2 画面；
//! 片段字段 `id` / `origin` / `rec_in` / `rec_out` / `speed_ppm` / `src` /
//! `src_in` / `src_out`，时间单位 flicks，`FLICKS_PER_SECOND = 705600000`）。
//! 一次 ffmpeg 调用、一个 `filter_complex` 拼整片，产物固定写
//! `<工程>/build/export.mp4`（720×1280、25fps、libx264 + AAC）。
//!
//! 滤镜图构建是纯函数（[`build_plan`]）：输入 timeline JSON，输出滤镜图字符串 +
//! 输入文件表；ffmpeg 只在 [`run_ffmpeg`] 里跑一次。时间换算全部用整数运算
//! （flicks → 秒只取 6 位小数，atempo 系数取 `speed_ppm` 的 6 位小数），
//! 不引入浮点——工作区禁浮点运算，见 `Cargo.toml` 的 clippy lints。

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use core_model::FLICKS_PER_SECOND;

use crate::execute::GenerateLockFile;
use crate::generate_check::LOUDNESS_TARGET_LUFS;

/// 渲染输出规格（任务书已定，写死，不读配置——原则⑦：固定一档，不猜）。
pub const RENDER_WIDTH: u32 = 720;
pub const RENDER_HEIGHT: u32 = 1280;
pub const RENDER_FPS: u32 = 25;
pub const RENDER_VIDEO_CODEC: &str = "libx264";
pub const RENDER_PRESET: &str = "veryfast";
pub const RENDER_CRF: u32 = 23;
pub const RENDER_AUDIO_CODEC: &str = "aac";
pub const RENDER_AUDIO_BITRATE: &str = "128k";
/// 终混响度目标：I 取 D96 的 -16.0 LUFS；TP 取 0 dBTP——任务书写的 +1.0 是
/// D96 入库实测的拒绝线，但 ffmpeg `loudnorm` 滤镜的 TP 参数只接受 [-9, 0]，
/// 传 +1.0 会直接报错（实测）；0 是滤镜上限，真峰不超过 0 dBTP，比 +1.0 更严，
/// 成片不削波。见任务书进展一节（与任务书口径的出入）。
pub const RENDER_LOUDNESS_TP_DB: f64 = 0.0;
/// 旁白变速允许范围（求解器承诺 ±8%，超出是错误不是近似——任务书决策 6）。
pub const SPEED_MIN_PPM: i64 = 920_000;
pub const SPEED_MAX_PPM: i64 = 1_080_000;
/// 渲染产物名（与 `export.otio` 并列，预览与导出共用同一产物——任务书决策 3）。
pub const RENDER_FILE_NAME: &str = "export.mp4";
/// 渲染中的暂存文件：成功后 rename 成产物，失败/取消时删除——半成品永不落到
/// `export.mp4` 上（原则⑤；CLI 的 Ctrl-C 杀不掉自己，见 [`run_ffmpeg`] 注释）。
pub const RENDER_PART_SUFFIX: &str = ".part";

/// 与前端 `VIDEO_EXT` / `IMAGE_EXT`（`web_ui.html`）同一口径：画面槽位按
/// 扩展名分视频与图片，其余扩展名当没有画面、不进渲染。
const VIDEO_EXTS: [&str; 4] = ["mp4", "mov", "webm", "mkv"];
const IMAGE_EXTS: [&str; 5] = ["jpg", "jpeg", "png", "webp", "gif"];

/// 一路 ffmpeg 输入（`-i` 出现顺序与 [`RenderPlan::inputs`] 一致，滤镜图按
/// 这个顺序引用 `[0:v]` / `[0:a]`……）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderInput {
    /// 工程绝对路径（不依赖 ffmpeg 子进程的 cwd）。
    pub path: PathBuf,
    /// 图片输入才有：循环时长（秒，`loop` 输入选项用）；视频/音频为 `None`。
    pub loop_secs: Option<String>,
}

/// [`build_plan`] 的输出：一次 ffmpeg 调用的全部输入。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderPlan {
    /// 总长（厘秒）。
    pub duration_cs: i64,
    /// 总长（毫秒，进度百分比的分母）。
    pub duration_ms: i64,
    /// ffmpeg `-i` 输入（顺序即滤镜图里的编号）。
    pub inputs: Vec<RenderInput>,
    /// `filter_complex` 图（不含 `-map`；见 [`RenderPlan::output_maps`]）。
    pub filter_complex: String,
    /// 有音频时为 `Some("[aout]")`，无音频时为 `None`（输出加 `-an`）。
    pub audio_out: Option<String>,
    /// 不阻塞的提醒（如音乐找不到锁记录、增益按 0 dB）。
    pub warnings: Vec<String>,
}

impl RenderPlan {
    /// `-map` 参数（视频一路 + 音频一路或 `-an`）。
    pub fn output_maps(&self) -> Vec<String> {
        let mut maps = vec!["-map".to_string(), "[vout]".to_string()];
        match &self.audio_out {
            Some(a) => {
                maps.push("-map".to_string());
                maps.push(a.clone());
            }
            None => maps.push("-an".to_string()),
        }
        maps
    }
}

/// flicks → 秒（6 位小数，整数运算；1 flick ≈ 1.4ns，微秒精度已远超一帧）。
fn fmt_secs(flicks: i64) -> String {
    let whole = flicks / FLICKS_PER_SECOND;
    let frac_us = (flicks % FLICKS_PER_SECOND) * 1_000_000 / FLICKS_PER_SECOND;
    format!("{whole}.{frac_us:06}")
}

/// flicks → 厘秒（整数除法，向下取整；1cs = 7,056,000 flicks）。
fn flicks_to_cs(flicks: i64) -> i64 {
    flicks / (FLICKS_PER_SECOND / 100)
}

/// `speed_ppm` → atempo 系数（6 位小数，整数运算；1,000,000 = 1.0x）。
fn fmt_tempo(speed_ppm: i64) -> String {
    format!("{}.{:06}", speed_ppm / 1_000_000, speed_ppm % 1_000_000)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VisualKind {
    Video,
    Image,
}

/// 时间线里的一个片段（只取渲染要用的字段）。
#[derive(Clone, Debug)]
struct Clip {
    track: &'static str,
    id: String,
    src: String,
    rec_in: i64,
    rec_out: i64,
    src_in: i64,
    src_out: i64,
    speed_ppm: i64,
}

fn parse_clips(timeline: &serde_json::Value) -> Result<Vec<Clip>, String> {
    let tracks = timeline
        .get("tracks")
        .and_then(|t| t.as_object())
        .ok_or_else(|| "时间线里没有 tracks".to_string())?;
    let mut clips = Vec::new();
    for (name, track) in [("V1", "V1"), ("V2", "V2"), ("A1", "A1"), ("A2", "A2")] {
        let Some(list) = tracks.get(name).and_then(|v| v.as_array()) else {
            continue;
        };
        for c in list {
            let num = |k: &str| c.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
            clips.push(Clip {
                track,
                id: c
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                src: c
                    .get("src")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                rec_in: num("rec_in"),
                rec_out: num("rec_out"),
                src_in: num("src_in"),
                src_out: num("src_out"),
                speed_ppm: num("speed_ppm"),
            });
        }
    }
    Ok(clips)
}

fn visual_kind(src: &str) -> Option<VisualKind> {
    let ext = src.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if VIDEO_EXTS.contains(&ext.as_str()) {
        Some(VisualKind::Video)
    } else if IMAGE_EXTS.contains(&ext.as_str()) {
        Some(VisualKind::Image)
    } else {
        None
    }
}

/// 画面播单：V1/V2 按 rec 时间拼成一条，V2 与 V1 重叠时 V2 在上——与档 A
/// 前端 `visualSegments` + `visualAt` 同款语义（后者取最后覆盖的段）。
/// 做法：取全部边界点切分，逐段取覆盖者（优先级 V2 > V1，同轨取后开始的），
/// 再把相邻同片段的段合并。空隙不返回，调用方按黑场补。
fn visual_playlist(clips: &[Clip], duration: i64) -> Vec<(i64, i64, usize, VisualKind)> {
    let visuals: Vec<(usize, VisualKind)> = clips
        .iter()
        .enumerate()
        .filter(|(_, c)| c.track == "V1" || c.track == "V2")
        .filter_map(|(i, c)| visual_kind(&c.src).map(|k| (i, k)))
        .collect();
    if visuals.is_empty() {
        return Vec::new();
    }
    let mut bounds: Vec<i64> = vec![0, duration];
    for (i, _) in &visuals {
        let c = &clips[*i];
        bounds.push(c.rec_in.clamp(0, duration));
        bounds.push(c.rec_out.clamp(0, duration));
    }
    bounds.sort_unstable();
    bounds.dedup();
    // 每段取覆盖者：优先级（V2=1 > V1=0）高者胜，同优先级取 rec_in 最晚的。
    let mut segs: Vec<(i64, i64, usize, VisualKind)> = Vec::new();
    for w in bounds.windows(2) {
        let (t0, t1) = (w[0], w[1]);
        if t0 >= t1 {
            continue;
        }
        let mut best: Option<(i64, i64, usize, VisualKind)> = None;
        for (i, kind) in &visuals {
            let c = &clips[*i];
            if c.rec_in <= t0 && t0 < c.rec_out {
                let prio = if c.track == "V2" { 1 } else { 0 };
                let better = match &best {
                    None => true,
                    Some((b_prio, b_in, _, _)) => {
                        prio > *b_prio || (prio == *b_prio && c.rec_in > *b_in)
                    }
                };
                if better {
                    best = Some((prio, c.rec_in, *i, *kind));
                }
            }
        }
        if let Some((_, _, i, kind)) = best {
            // 相邻同片段合并（V2 边界把 V1 一段切成两截时不重复建输入）。
            if let Some(last) = segs.last_mut() {
                if last.2 == i && last.1 == t0 {
                    last.1 = t1;
                    continue;
                }
            }
            segs.push((t0, t1, i, kind));
        }
    }
    segs
}

/// 音乐片段的增益：锁记录的 `suggested_level_db`（D96/U13 已算好，渲染只读不用重算）。
/// 找不到锁记录时按 0 dB + warning，不编造（任务书决策 7）。
fn music_gain_db(clip_id: &str, locks: &GenerateLockFile) -> (i32, Option<String>) {
    let Some(music_id) = clip_id.strip_prefix("music/") else {
        return (0, None);
    };
    for rec in locks.entries.values() {
        if rec.kind == "music" && rec.entry_ref.as_deref() == Some(music_id) {
            return (rec.check.suggested_level_db.unwrap_or(0), None);
        }
    }
    (
        0,
        Some(format!(
            "音乐 {clip_id} 找不到锁记录，增益按 0 dB（锁文件里没有该条目）"
        )),
    )
}

/// 构建一次 ffmpeg 调用的全部输入（[`build_plan`] 的主入口）。
///
/// `dir` 是工程目录（`src` 是工程相对路径，拼成绝对路径）；`timeline` 是编译
/// 产出的 `timeline.json` 解析值；`locks` 是 `locks/generate.lock.json`
/// （缺文件时传空表——音乐增益按 0 dB + warning）。
pub fn build_plan(
    dir: &Path,
    timeline: &serde_json::Value,
    locks: &GenerateLockFile,
) -> Result<RenderPlan, String> {
    let duration = timeline
        .get("duration")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if duration <= 0 {
        return Err("时间线总长为 0，无法渲染".to_string());
    }
    let duration_cs = flicks_to_cs(duration);
    if duration_cs <= 0 {
        return Err("时间线总长不足 1 厘秒，无法渲染".to_string());
    }
    let duration_ms = duration_cs * 10;
    let clips = parse_clips(timeline)?;
    let mut warnings = Vec::new();
    let mut inputs: Vec<RenderInput> = Vec::new();
    let mut filters: Vec<String> = Vec::new();

    // —— 视频轨：V1/V2 拼成一条，空隙黑场补 ——
    let playlist = visual_playlist(&clips, duration);
    let mut video_outs: Vec<String> = Vec::new();
    let mut cursor = 0i64;
    for (t0, t1, i, kind) in &playlist {
        if *t0 > cursor {
            // 无画面时段：黑场静帧补（占位槽位不在时间线里，不进渲染——D27 口径）。
            let label = format!("[blk{cursor}]");
            filters.push(format!(
                "color=c=black:s={}x{}:r={}:d={},format=yuv420p,setsar=1{label}",
                RENDER_WIDTH,
                RENDER_HEIGHT,
                RENDER_FPS,
                fmt_secs(t0 - cursor)
            ));
            video_outs.push(label);
        }
        let c = &clips[*i];
        let seg_len = t1 - t0;
        match kind {
            VisualKind::Video => {
                let path = dir.join(&c.src);
                if !path.is_file() {
                    return Err(format!("渲染缺源文件：{}（片段 {}）", c.src, c.id));
                }
                // 该片段在源文件里的窗口：V2 边界切开 V1 时，后半截从中间起播。
                let offset = t0 - c.rec_in;
                let win_in = c.src_in + offset;
                let win_len = c.src_out - win_in;
                let (take_len, freeze_len) = if win_len >= seg_len {
                    (seg_len, 0)
                } else {
                    // 源窗口比槽位短：视频不拉伸（任务书：视频永远原速），末帧冻结补齐。
                    (win_len.max(0), seg_len - win_len.max(0))
                };
                if win_len < 0 {
                    return Err(format!("片段 {} 的源窗口无效：src_out < src_in", c.id));
                }
                let idx = inputs.len();
                inputs.push(RenderInput {
                    path,
                    loop_secs: None,
                });
                let label = format!("[v{}]", video_outs.len());
                let mut chain = format!(
                    "[{idx}:v]trim=start={}:end={},setpts=PTS-STARTPTS,fps={},scale={}:{}:force_original_aspect_ratio=decrease,pad={}:{}:(ow-iw)/2:(oh-ih)/2:black,setsar=1,format=yuv420p",
                    fmt_secs(win_in),
                    fmt_secs(win_in + take_len),
                    RENDER_FPS,
                    RENDER_WIDTH,
                    RENDER_HEIGHT,
                    RENDER_WIDTH,
                    RENDER_HEIGHT
                );
                if freeze_len > 0 {
                    chain.push_str(&format!(
                        ",tpad=stop_mode=clone:stop_duration={}",
                        fmt_secs(freeze_len)
                    ));
                }
                chain.push_str(&label);
                filters.push(chain);
                video_outs.push(label);
            }
            VisualKind::Image => {
                let path = dir.join(&c.src);
                if !path.is_file() {
                    return Err(format!("渲染缺源文件：{}（片段 {}）", c.src, c.id));
                }
                let idx = inputs.len();
                inputs.push(RenderInput {
                    path,
                    loop_secs: Some(fmt_secs(seg_len)),
                });
                let label = format!("[v{}]", video_outs.len());
                filters.push(format!(
                    "[{idx}:v]setpts=PTS-STARTPTS,fps={},scale={}:{}:force_original_aspect_ratio=decrease,pad={}:{}:(ow-iw)/2:(oh-ih)/2:black,setsar=1,format=yuv420p,trim=0:{}{label}",
                    RENDER_FPS,
                    RENDER_WIDTH,
                    RENDER_HEIGHT,
                    RENDER_WIDTH,
                    RENDER_HEIGHT,
                    fmt_secs(seg_len)
                ));
                video_outs.push(label);
            }
        }
        cursor = *t1;
    }
    if cursor < duration {
        let label = format!("[blk{cursor}]");
        filters.push(format!(
            "color=c=black:s={}x{}:r={}:d={},format=yuv420p,setsar=1{label}",
            RENDER_WIDTH,
            RENDER_HEIGHT,
            RENDER_FPS,
            fmt_secs(duration - cursor)
        ));
        video_outs.push(label);
    }
    if video_outs.is_empty() {
        // 全片无画面：整段黑场（纯旁白工程也能出片）。
        filters.push(format!(
            "color=c=black:s={}x{}:r={}:d={},format=yuv420p,setsar=1[v0]",
            RENDER_WIDTH,
            RENDER_HEIGHT,
            RENDER_FPS,
            fmt_secs(duration)
        ));
        video_outs.push("[v0]".to_string());
    }
    filters.push(format!(
        "{}concat=n={}:v=1:a=0[vout]",
        video_outs.concat(),
        video_outs.len()
    ));

    // —— 音频轨：A1 旁白 + A2 音乐，按 rec_in 对齐，混音后 loudnorm ——
    let mut audio_outs: Vec<String> = Vec::new();
    for c in clips.iter().filter(|c| c.track == "A1" || c.track == "A2") {
        if c.src.is_empty() {
            return Err(format!("片段 {} 没有音频源文件", c.id));
        }
        let path = dir.join(&c.src);
        if !path.is_file() {
            return Err(format!("渲染缺源文件：{}（片段 {}）", c.src, c.id));
        }
        let rec_len = c.rec_out - c.rec_in;
        if rec_len <= 0 {
            continue;
        }
        let idx = inputs.len();
        inputs.push(RenderInput {
            path,
            loop_secs: None,
        });
        let src_len = c.src_out - c.src_in;
        if src_len <= 0 {
            return Err(format!("片段 {} 的源窗口无效：src_out < src_in", c.id));
        }
        let label = format!("[a{}]", audio_outs.len());
        let mut chain = format!(
            "[{idx}:a]atrim=start={}:end={},asetpts=PTS-STARTPTS",
            fmt_secs(c.src_in),
            fmt_secs(c.src_out)
        );
        if c.track == "A1" {
            // 旁白变速按 speed_ppm；超出 ±8% 是求解器错误，不静默接受。
            if c.speed_ppm < SPEED_MIN_PPM || c.speed_ppm > SPEED_MAX_PPM {
                return Err(format!(
                    "片段 {} 的变速超出 ±8%（speed_ppm={}），求解器不应产出这种值",
                    c.id, c.speed_ppm
                ));
            }
            if c.speed_ppm != 1_000_000 {
                chain.push_str(&format!(",atempo={}", fmt_tempo(c.speed_ppm)));
            }
        }
        // 每段音频精确收尾到 rec 长（atempo 采样取整会差一两采样；音乐源窗口
        // 与槽位不等长时截断或静音补齐，不让它漫进下一段）。
        chain.push_str(&format!(
            ",apad=whole_dur={},atrim=0:{}",
            fmt_secs(rec_len),
            fmt_secs(rec_len)
        ));
        chain.push_str(",aresample=48000,aformat=channel_layouts=stereo");
        if c.track == "A2" {
            let (gain, warn) = music_gain_db(&c.id, locks);
            if let Some(w) = warn {
                warnings.push(w);
            }
            if gain != 0 {
                chain.push_str(&format!(",volume={gain}dB"));
            }
        }
        // adelay 按 rec_in 对齐到时间轴（毫秒，整数）。
        chain.push_str(&format!(
            ",adelay={}|{}{label}",
            c.rec_in * 1000 / FLICKS_PER_SECOND,
            c.rec_in * 1000 / FLICKS_PER_SECOND
        ));
        filters.push(chain);
        audio_outs.push(label);
    }
    let audio_out = if audio_outs.is_empty() {
        None
    } else {
        let total_s = fmt_secs(duration);
        filters.push(format!(
            "{}amix=inputs={}:normalize=0:duration=longest[amix]",
            audio_outs.concat(),
            audio_outs.len()
        ));
        // loudnorm 输出 96kHz，强制重采样回 48kHz（每段音频已是 48kHz，
        // 成片采样率固定一档，不随滤镜内部实现漂移——原则⑦）。
        filters.push(format!(
            "[amix]loudnorm=I={:.1}:TP={}:LRA=11,aresample=48000[anorm]",
            LOUDNESS_TARGET_LUFS, RENDER_LOUDNESS_TP_DB
        ));
        filters.push(format!(
            "[anorm]apad=whole_dur={total_s},atrim=0:{total_s}[aout]"
        ));
        Some("[aout]".to_string())
    };

    Ok(RenderPlan {
        duration_cs,
        duration_ms,
        inputs,
        filter_complex: filters.join(";"),
        audio_out,
        warnings,
    })
}

/// ffmpeg 在不在（`-version` 能跑即算可用；缺失时渲染直接报错，不编造）。
pub fn ffmpeg_available() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// pid 文件路径：与 `.part` 同目录，`.part` 后缀换成 `.pid`
/// （`.export.mp4.part` → `.export.mp4.pid`）。
fn pid_path_for(out_part: &Path) -> PathBuf {
    let name = out_part
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = name.strip_suffix(RENDER_PART_SUFFIX).unwrap_or(&name);
    out_part.with_file_name(format!("{stem}.pid"))
}

/// 清理上次渲染可能留下的孤儿 ffmpeg（父进程被 kill -9 时子进程成孤儿，
/// 继续写 `.part`）。工作区禁 `unsafe`，用不了 prctl/pre_exec 让子进程随
/// 父进程死，只能靠 pid 文件在下次渲染开头回收：spawn 后写 pid 文件
/// （子进程 pid + `.part` 文件名两行），这里读出来确认后杀掉。
///
/// 确认手段：仅 Linux 读 `/proc/<pid>/cmdline`，含记录的 `.part` 文件名
/// 才杀——pid 会被系统复用，不确认可能误杀无关进程。非 Linux、读不到、
/// 对不上，一律不杀、删 pid 文件放行：孤儿写完 `.part` 自行退出，下次
/// 渲染清 `.part`，危害有界（多烧一会儿 CPU），不值得为它阻塞渲染。
/// 本函数永不报错。
fn cleanup_stale_ffmpeg(out_part: &Path) {
    let pid_path = pid_path_for(out_part);
    let Ok(content) = std::fs::read_to_string(&pid_path) else {
        return;
    };
    let mut lines = content.lines();
    let pid = lines.next().and_then(|s| s.trim().parse::<u32>().ok());
    let part_name = lines.next().map(|s| s.trim().to_string());
    if let (Some(pid), Some(part_name)) = (pid, part_name) {
        kill_if_orphan(pid, &part_name);
    }
    let _ = std::fs::remove_file(&pid_path);
}

/// 确认 `pid` 还是那个写 `part_name` 的 ffmpeg 才杀（见
/// [`cleanup_stale_ffmpeg`] 的 pid 复用说明）；确认不了就不杀。
#[cfg(target_os = "linux")]
fn kill_if_orphan(pid: u32, part_name: &str) {
    // cmdline 是 NUL 分隔的参数表；读不到（进程已退出/无权限）即放行。
    let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
        return;
    };
    if String::from_utf8_lossy(&cmdline).contains(part_name) {
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }
}

/// 非 Linux 无 `/proc` 可确认，一律放行（孤儿危害有界，见
/// [`cleanup_stale_ffmpeg`]）。
#[cfg(not(target_os = "linux"))]
fn kill_if_orphan(_pid: u32, _part_name: &str) {}

/// 运行一次渲染：`plan` 是 [`build_plan`] 的输出，`out_part` 是暂存产物路径
/// （调用方在成功后 rename 成 `export.mp4`，失败时删除）。
///
/// 进度：ffmpeg `-progress pipe:1` 的 `out_time_ms` / 总时长，`on_progress`
/// 每变 1% 调一次（整数百分比）。`cancel` 置位时杀 ffmpeg 子进程并返回
/// `Err("已取消")`。调用方须先查 [`ffmpeg_available`]（缺 ffmpeg 时渲染
/// 直接报错，退出码 2——本函数只负责跑，不再重复查）。
///
/// Ctrl-C 说明：CLI 与 ffmpeg 同属前台进程组，终端 Ctrl-C 会同时杀掉两者，
/// CLI 自己收不到信号做清理（工作区禁 `unsafe`，接不了信号 handler，也不为
/// 这事新加依赖）；所以产物先写 `.part` 暂存、成功才 rename——半成品永不落到
/// `export.mp4` 上；下次渲染开始时先清旧 `.part`。Web 端取消走 `cancel` 标志，
/// 服务进程活着，能正常杀子进程、删暂存。服务被 kill -9 时 ffmpeg 成孤儿，
/// 靠 pid 文件在下次渲染开头回收（见 [`cleanup_stale_ffmpeg`]）。
pub fn run_ffmpeg(
    plan: &RenderPlan,
    out_part: &Path,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u8),
) -> Result<(), String> {
    // 先回收上次可能留下的孤儿 ffmpeg，再清旧 .part（顺序不能反：
    // 孤儿还在写时先确认身份杀掉，.part 才归本次渲染）。
    cleanup_stale_ffmpeg(out_part);
    let pid_path = pid_path_for(out_part);
    let _ = std::fs::remove_file(out_part);
    if let Some(parent) = out_part.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建渲染目录失败：{e}"))?;
    }
    let mut args: Vec<String> = vec![
        "-y".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-nostats".to_string(),
    ];
    for input in &plan.inputs {
        if let Some(loop_s) = &input.loop_secs {
            args.push("-loop".to_string());
            args.push("1".to_string());
            args.push("-t".to_string());
            args.push(loop_s.clone());
        }
        args.push("-i".to_string());
        args.push(input.path.to_string_lossy().into_owned());
    }
    args.push("-filter_complex".to_string());
    args.push(plan.filter_complex.clone());
    args.extend(plan.output_maps());
    args.push("-c:v".to_string());
    args.push(RENDER_VIDEO_CODEC.to_string());
    args.push("-preset".to_string());
    args.push(RENDER_PRESET.to_string());
    args.push("-crf".to_string());
    args.push(RENDER_CRF.to_string());
    args.push("-pix_fmt".to_string());
    args.push("yuv420p".to_string());
    args.push("-r".to_string());
    args.push(RENDER_FPS.to_string());
    if plan.audio_out.is_some() {
        args.push("-c:a".to_string());
        args.push(RENDER_AUDIO_CODEC.to_string());
        args.push("-b:a".to_string());
        args.push(RENDER_AUDIO_BITRATE.to_string());
    }
    args.push("-movflags".to_string());
    args.push("+faststart".to_string());
    args.push("-progress".to_string());
    args.push("pipe:1".to_string());
    // 暂存文件是 `.export.mp4.part`，ffmpeg 认不出后缀格式，显式指定 mp4。
    args.push("-f".to_string());
    args.push("mp4".to_string());
    args.push(out_part.to_string_lossy().into_owned());

    let mut child: Child = Command::new("ffmpeg")
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动 ffmpeg 失败：{e}"))?;
    // 写 pid 文件（pid + .part 文件名）：父进程被 kill -9 时，下次渲染靠它
    // 回收孤儿 ffmpeg（见 cleanup_stale_ffmpeg）。写失败不阻塞渲染——
    // 最坏退回旧行为（孤儿写完 .part 自行退出）。
    let part_name = out_part
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let _ = std::fs::write(&pid_path, format!("{}\n{part_name}\n", child.id()));
    // stderr 另起线程排空并留最后 20 行（不排空会堵住管道、ffmpeg 卡死；
    // 失败时把末尾日志带回给调用方，不只报退出码）。
    let stderr_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stderr_lines_clone = Arc::clone(&stderr_lines);
    let stderr = child.stderr.take();
    let stderr_thread = std::thread::spawn(move || {
        if let Some(stderr) = stderr {
            let reader = BufReader::new(stderr);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let mut guard = stderr_lines_clone.lock().unwrap_or_else(|e| e.into_inner());
                guard.push(line);
                if guard.len() > 20 {
                    guard.remove(0);
                }
            }
        }
    });
    // stdout（-progress）另起线程读，进度经 channel 送回主循环；主循环每 100ms
    // 看一次子进程状态与 cancel 标志（读 progress 行会阻塞，不能在主循环里读）。
    let (progress_tx, progress_rx) = std::sync::mpsc::channel::<i64>();
    let stdout = child.stdout.take();
    let progress_thread = std::thread::spawn(move || {
        if let Some(stdout) = stdout {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if let Some(v) = line.strip_prefix("out_time_ms=") {
                    if let Ok(ms) = v.trim().parse::<i64>() {
                        let _ = progress_tx.send(ms);
                    }
                }
            }
        }
    });
    let mut last_pct: i64 = -1;
    loop {
        if cancel.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr_thread.join();
            let _ = progress_thread.join();
            let _ = std::fs::remove_file(out_part);
            let _ = std::fs::remove_file(&pid_path);
            return Err("已取消".to_string());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = stderr_thread.join();
                let _ = progress_thread.join();
                if status.success() {
                    let _ = std::fs::remove_file(&pid_path);
                    on_progress(100);
                    return Ok(());
                }
                let tail = stderr_lines
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .join("\n");
                let _ = std::fs::remove_file(out_part);
                let _ = std::fs::remove_file(&pid_path);
                return Err(if tail.is_empty() {
                    format!("ffmpeg 失败（退出码 {status}）")
                } else {
                    format!("ffmpeg 失败（退出码 {status}）：{tail}")
                });
            }
            Ok(None) => {
                while let Ok(ms) = progress_rx.try_recv() {
                    let pct = (ms * 100 / plan.duration_ms).clamp(0, 100);
                    if pct != last_pct {
                        last_pct = pct;
                        on_progress(pct as u8);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stderr_thread.join();
                let _ = progress_thread.join();
                let _ = std::fs::remove_file(out_part);
                let _ = std::fs::remove_file(&pid_path);
                return Err(format!("等 ffmpeg 退出失败：{e}"));
            }
        }
    }
}

/// 渲染产物路径（`<工程>/build/export.mp4`）。
pub fn render_out_path(dir: &Path) -> PathBuf {
    dir.join("build").join(RENDER_FILE_NAME)
}

/// 任意产物路径对应的暂存路径（同目录隐藏文件，成功后 rename）。
pub fn part_path_for(out: &Path) -> PathBuf {
    let name = out
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| RENDER_FILE_NAME.to_string());
    out.with_file_name(format!(".{name}{RENDER_PART_SUFFIX}"))
}

/// 渲染暂存路径（产物同目录的隐藏文件，成功后 rename）。
pub fn render_part_path(dir: &Path) -> PathBuf {
    part_path_for(&render_out_path(dir))
}

/// 锁文件读入口（`execute.rs` 的同名函数是私有的，渲染复用同一份解析——
/// 锁文件格式只有一个主人，原则⑤）。
pub fn read_locks(dir: &Path) -> GenerateLockFile {
    crate::execute::read_generate_lock(dir).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 锁文件 JSON（测试用）：一条音乐锁，suggested_level_db = -3。
    fn locks_with_music() -> GenerateLockFile {
        serde_json::from_value(json!({
            "entries": {
                "gen:mus.S2.1": {
                    "provider": "lib-music", "model": "lib-music",
                    "fingerprint": "fp", "kind": "music", "slot": "S2.b1",
                    "entry_ref": "M1", "created_by": "human",
                    "entry_hash": "", "library_version": "", "pick": 1,
                    "provenance": {"source_url": "", "source_platform": "user_upload", "author": "", "license": "own", "license_url": "", "attribution": "", "risk": "clean", "fetched_at": ""},
                    "check": {
                        "kind": "music", "verdict": "warn", "note": "",
                        "loudness": "warn", "suggested_level_db": -3
                    }
                }
            },
            "format": 1
        }))
        .unwrap()
    }

    /// min_explainer 夹具的时间线（`build/timeline.json` 的形状）。
    fn min_explainer_timeline() -> serde_json::Value {
        json!({
            "duration": 7620480000u64, "format": 1,
            "tracks": {
                "A1": [
                    {"id": "S1.b1/voice", "origin": "S1.b1", "rec_in": 0, "rec_out": 1693440000u64, "speed_ppm": 1000000, "src": "gen/n_S1.1.wav", "src_in": 0, "src_out": 1693440000u64},
                    {"id": "S2.b1/voice", "origin": "S2.b1", "rec_in": 1975680000u64, "rec_out": 4515840000u64, "speed_ppm": 1000000, "src": "gen/n_S2.1.wav", "src_in": 0, "src_out": 2540160000u64},
                    {"id": "S2.b2/voice", "origin": "S2.b2", "rec_in": 4798080000u64, "rec_out": 7056000000u64, "speed_ppm": 1000000, "src": "gen/n_S2.2.wav", "src_in": 0, "src_out": 2257920000u64}
                ],
                "A2": [
                    {"id": "music/M1", "origin": "S2.b1", "rec_in": 1975680000u64, "rec_out": 7620480000u64, "speed_ppm": 1000000, "src": "media/m1.wav", "src_in": 0, "src_out": 5644800000u64}
                ],
                "V1": [
                    {"id": "S1.b1/visual[0]", "origin": "S1.b1", "rec_in": 0, "rec_out": 1975680000u64, "speed_ppm": 1000000, "src": "media/a.mp4", "src_in": 0, "src_out": 1975680000u64},
                    {"id": "S2.b1/visual[0]", "origin": "S2.b1", "rec_in": 1975680000u64, "rec_out": 4798080000u64, "speed_ppm": 1000000, "src": "media/a.mp4", "src_in": 14112000000u64, "src_out": 16934400000u64}
                ],
                "V2": [
                    {"id": "S2.b1/visual[1]", "origin": "S2.b1", "rec_in": 4092480000u64, "rec_out": 4798080000u64, "speed_ppm": 946970, "src": "media/b.mp4", "src_in": 3212618181u64, "src_out": 3880800000u64},
                    {"id": "S2.b2/visual[0]", "origin": "S2.b2", "rec_in": 4798080000u64, "rec_out": 7620480000u64, "speed_ppm": 1000000, "src": "media/b.mp4", "src_in": 8467200000u64, "src_out": 11289600000u64}
                ]
            }
        })
    }

    /// A7 时间线（`~/workspace/clip-acceptance/a7-news/build/timeline.json` 的形状，
    /// 6 段、总长 1496cs，V2 在 V1 之后、无重叠）。
    fn a7_timeline() -> serde_json::Value {
        json!({
            "duration": 10555776000u64, "format": 1,
            "tracks": {
                "A1": [
                    {"id": "S1.b1/voice", "origin": "S1.b1", "rec_in": 0, "rec_out": 1806336000u64, "speed_ppm": 1000000, "src": "gen/n_S1.1.wav", "src_in": 0, "src_out": 1806336000u64},
                    {"id": "S2.b1/voice", "origin": "S2.b1", "rec_in": 2088576000u64, "rec_out": 6285991384u64, "speed_ppm": 1075862, "src": "gen/n_S2.1.wav", "src_in": 0, "src_out": 4515840000u64},
                    {"id": "S2.b2/voice", "origin": "S2.b2", "rec_in": 6427111384u64, "rec_out": 10414656000u64, "speed_ppm": 1075862, "src": "gen/n_S2.2.wav", "src_in": 0, "src_out": 4290048000u64}
                ],
                "V1": [
                    {"id": "S1.b1/visual[0]", "origin": "S1.b1", "rec_in": 0, "rec_out": 2088576000u64, "speed_ppm": 1000000, "src": "media/user_upload/cairo_ringroad_fire_high_720x1280.mp4", "src_in": 0, "src_out": 2088576000u64},
                    {"id": "S2.b1/visual[0]", "origin": "S2.b1", "rec_in": 2088576000u64, "rec_out": 6427111384u64, "speed_ppm": 1000000, "src": "media/user_upload/cairo_ringroad_fire_ground_720x1280.mp4", "src_in": 11473960616u64, "src_out": 15812496000u64}
                ],
                "V2": [
                    {"id": "S2.b2/visual[0]", "origin": "S2.b2", "rec_in": 6427111384u64, "rec_out": 10555776000u64, "speed_ppm": 1000000, "src": "media/user_upload/cairo_ringroad_fire_low_320x568.mp4", "src_in": 4409095384u64, "src_out": 8537760000u64}
                ]
            }
        })
    }

    /// 在临时目录里放空文件，骗过 `build_plan` 的存在性检查（滤镜图构建不读内容）。
    fn touch(dir: &Path, rel: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"").unwrap();
    }

    fn fixture_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("clip-render-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn plan_min_explainer_merges_v1_v2_and_gains_music() {
        let dir = fixture_dir("plan-min");
        for rel in [
            "gen/n_S1.1.wav",
            "gen/n_S2.1.wav",
            "gen/n_S2.2.wav",
            "media/m1.wav",
            "media/a.mp4",
            "media/b.mp4",
        ] {
            touch(&dir, rel);
        }
        let plan = build_plan(&dir, &min_explainer_timeline(), &locks_with_music()).unwrap();
        assert_eq!(plan.duration_cs, 1080);
        assert_eq!(plan.duration_ms, 10800);
        // 6 个输入：3 旁白 + 1 音乐 + 4 画面段（a.mp4 用两次、b.mp4 用两次，各自建输入）。
        assert_eq!(plan.inputs.len(), 8);
        // V1/V2 拼成一条：V1 两段 + V2 两段，V2 第一段与 V1 第二段重叠、V2 在上，
        // 切分后是 4 个画面段（V1 段 1、V1 段 2 前半、V2 段 1、V2 段 2）。
        assert!(plan.filter_complex.contains("concat=n=4:v=1:a=0"));
        // V2 第一段源窗口（94.74cs）比槽位（100cs）短：视频不拉伸，末帧冻结补齐。
        assert!(plan.filter_complex.contains("tpad=stop_mode=clone"));
        // 音乐按锁记录 -3 dB，旁白不加 volume。
        assert!(plan.filter_complex.contains("volume=-3dB"));
        // 终混 loudnorm 单遍 -16，TP 0（滤镜上限，见 RENDER_LOUDNESS_TP_DB 注释）。
        assert!(plan.filter_complex.contains("loudnorm=I=-16.0:TP=0:LRA=11"));
        // 旁白与音乐混音 normalize=0。
        assert!(plan.filter_complex.contains("amix=inputs=4:normalize=0"));
        assert!(plan.warnings.is_empty());
        assert!(plan.audio_out.is_some());
    }

    #[test]
    fn plan_a7_three_video_segments_and_tempo() {
        let dir = fixture_dir("plan-a7");
        for rel in [
            "gen/n_S1.1.wav",
            "gen/n_S2.1.wav",
            "gen/n_S2.2.wav",
            "media/user_upload/cairo_ringroad_fire_high_720x1280.mp4",
            "media/user_upload/cairo_ringroad_fire_ground_720x1280.mp4",
            "media/user_upload/cairo_ringroad_fire_low_320x568.mp4",
        ] {
            touch(&dir, rel);
        }
        let plan = build_plan(&dir, &a7_timeline(), &GenerateLockFile::default()).unwrap();
        assert_eq!(plan.duration_cs, 1496);
        // V1 两段 + V2 一段，无重叠、无空隙：3 个画面段。
        assert!(plan.filter_complex.contains("concat=n=3:v=1:a=0"));
        // S2 两句旁白变速 1.075862（在 ±8% 内，放行）。
        assert!(plan.filter_complex.contains("atempo=1.075862"));
        // A7 无音乐：只有 3 路旁白混音。
        assert!(plan.filter_complex.contains("amix=inputs=3:normalize=0"));
        assert!(plan.warnings.is_empty());
    }

    #[test]
    fn plan_image_and_black_gap() {
        let dir = fixture_dir("plan-img");
        touch(&dir, "media/frame.jpg");
        touch(&dir, "gen/n_S1.1.wav");
        let tl = json!({
            "duration": 7056000000u64,
            "tracks": {
                "A1": [
                    {"id": "S1.b1/voice", "origin": "S1.b1", "rec_in": 0, "rec_out": 7056000000u64, "speed_ppm": 1000000, "src": "gen/n_S1.1.wav", "src_in": 0, "src_out": 7056000000u64}
                ],
                "V1": [
                    {"id": "S1.b1/visual[0]", "origin": "S1.b1", "rec_in": 0, "rec_out": 3528000000u64, "speed_ppm": 1000000, "src": "media/frame.jpg", "src_in": 0, "src_out": 3528000000u64}
                ]
            }
        });
        let plan = build_plan(&dir, &tl, &GenerateLockFile::default()).unwrap();
        assert_eq!(plan.duration_cs, 1000);
        // 图片段 500cs + 后半 500cs 黑场：2 个画面段。
        assert!(plan.filter_complex.contains("concat=n=2:v=1:a=0"));
        assert!(plan.filter_complex.contains("color=c=black"));
        // 图片输入带 -loop 1 -t。
        assert_eq!(
            plan.inputs.iter().filter(|i| i.loop_secs.is_some()).count(),
            1
        );
        assert_eq!(
            plan.inputs
                .iter()
                .find(|i| i.loop_secs.is_some())
                .unwrap()
                .loop_secs
                .as_deref(),
            Some("5.000000")
        );
    }

    #[test]
    fn plan_rejects_speed_beyond_8_percent() {
        let dir = fixture_dir("plan-speed");
        touch(&dir, "gen/n_S1.1.wav");
        let tl = json!({
            "duration": 7056000000u64,
            "tracks": {
                "A1": [
                    {"id": "S1.b1/voice", "origin": "S1.b1", "rec_in": 0, "rec_out": 7056000000u64, "speed_ppm": 1200000, "src": "gen/n_S1.1.wav", "src_in": 0, "src_out": 7056000000u64}
                ]
            }
        });
        let err = build_plan(&dir, &tl, &GenerateLockFile::default()).unwrap_err();
        assert!(err.contains("超出 ±8%"), "{err}");
    }

    #[test]
    fn plan_missing_source_file_errors() {
        let dir = fixture_dir("plan-missing");
        let tl = json!({
            "duration": 7056000000u64,
            "tracks": {
                "V1": [
                    {"id": "S1.b1/visual[0]", "origin": "S1.b1", "rec_in": 0, "rec_out": 7056000000u64, "speed_ppm": 1000000, "src": "media/gone.mp4", "src_in": 0, "src_out": 7056000000u64}
                ]
            }
        });
        let err = build_plan(&dir, &tl, &GenerateLockFile::default()).unwrap_err();
        assert!(err.contains("缺源文件"), "{err}");
    }

    #[test]
    fn plan_music_without_lock_warns_zero_db() {
        let dir = fixture_dir("plan-nolock");
        touch(&dir, "media/m1.wav");
        let tl = json!({
            "duration": 7056000000u64,
            "tracks": {
                "A2": [
                    {"id": "music/M1", "origin": "S2.b1", "rec_in": 0, "rec_out": 7056000000u64, "speed_ppm": 1000000, "src": "media/m1.wav", "src_in": 0, "src_out": 7056000000u64}
                ]
            }
        });
        let plan = build_plan(&dir, &tl, &GenerateLockFile::default()).unwrap();
        assert_eq!(plan.warnings.len(), 1);
        assert!(
            plan.warnings[0].contains("找不到锁记录"),
            "{}",
            plan.warnings[0]
        );
        assert!(!plan.filter_complex.contains("volume="));
        // 无画面：整段黑场。
        assert!(plan.filter_complex.contains("color=c=black"));
    }

    #[test]
    fn plan_empty_timeline_errors() {
        let dir = fixture_dir("plan-empty");
        let tl = json!({"duration": 0, "tracks": {}});
        let err = build_plan(&dir, &tl, &GenerateLockFile::default()).unwrap_err();
        assert!(err.contains("总长为 0"), "{err}");
    }

    #[test]
    fn fmt_helpers_are_exact() {
        assert_eq!(fmt_secs(705600000), "1.000000");
        assert_eq!(fmt_secs(10555776000), "14.960000");
        assert_eq!(fmt_secs(7056), "0.000010");
        assert_eq!(fmt_tempo(1000000), "1.000000");
        assert_eq!(fmt_tempo(1075862), "1.075862");
        assert_eq!(flicks_to_cs(10555776000), 1496);
    }

    #[test]
    fn plan_loudnorm_resamples_to_48k() {
        let dir = fixture_dir("plan-aresample");
        for rel in [
            "gen/n_S1.1.wav",
            "gen/n_S2.1.wav",
            "gen/n_S2.2.wav",
            "media/m1.wav",
            "media/a.mp4",
            "media/b.mp4",
        ] {
            touch(&dir, rel);
        }
        let plan = build_plan(&dir, &min_explainer_timeline(), &locks_with_music()).unwrap();
        // loudnorm 输出 96kHz，终混链必须紧跟 aresample=48000 强制回 48kHz。
        assert!(
            plan.filter_complex
                .contains("loudnorm=I=-16.0:TP=0:LRA=11,aresample=48000[anorm]"),
            "{}",
            plan.filter_complex
        );
    }

    #[test]
    fn cleanup_stale_ffmpeg_dead_pid() {
        let dir = fixture_dir("pid-dead");
        let out_part = dir.join(".export.mp4.part");
        let pid_path = pid_path_for(&out_part);
        assert_eq!(
            pid_path.file_name().unwrap().to_string_lossy(),
            ".export.mp4.pid"
        );
        // pid 不存在：清理不报错、pid 文件被删。
        std::fs::write(&pid_path, "99999999\n.export.mp4.part\n").unwrap();
        cleanup_stale_ffmpeg(&out_part);
        assert!(!pid_path.exists());
    }

    #[test]
    fn cleanup_stale_ffmpeg_alive_pid_not_killed() {
        let dir = fixture_dir("pid-alive");
        let out_part = dir.join(".export.mp4.part");
        let pid_path = pid_path_for(&out_part);
        // 指向活进程（测试进程自己）但 cmdline 不含 .part 名：
        // 模拟 pid 被复用，绝不能杀；pid 文件照删。
        std::fs::write(
            &pid_path,
            format!("{}\n.export.mp4.part\n", std::process::id()),
        )
        .unwrap();
        cleanup_stale_ffmpeg(&out_part);
        assert!(!pid_path.exists());
        // 能走到这里说明没被杀（杀了测试进程就没了）。
    }
}

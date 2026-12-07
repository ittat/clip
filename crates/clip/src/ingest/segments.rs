//! 镜头切分 / ASR / 可剪点 / 事件 / 画质（阶段 6 C-M1，设计 §4、§6.10）。
//!
//! 链路：ffprobe 探针 → ffmpeg 场景切分（`select='gt(scene,0.4)'`）→
//! 每镜头 25%/50%/75% 处抽 3 帧 → ffmpeg 抽 16k 单声道 wav →
//! 已有 `resynth::WhisperAsr` 转写（词级时间戳）→ 可剪点与 pause 事件 →
//! 灰度采样算画质原始指标。描述（VLM）不在这里，由 `vlm` 填。
//!
//! 原则（设计 §1）：
//! - ③ “看”是一次性成本：切分 / ASR / 画质的结果进索引缓存，重跑同一份
//!   素材直接复用（复用逻辑在 `index`，这里只保证同一输入同一输出）。
//! - ④ 能确定的事交给程序：切分、可剪点、画质全是确定信号，不靠模型猜；
//!   动作结束点 `action_end` 没有确定检测手段，不硬编、不出。
//! - ⑤ 每条事实只有一个主人：时间一律素材坐标秒（f64），写盘格式化只由
//!   `index` 侧的 `fmt_dur` 做，这里不碰 YAML。
//!
//! 确定性：不读时钟、不读随机数；子进程超时用循环计数（不用 `Instant`，
//! 工作区 clippy 禁 `Instant::now`）；ffmpeg/ffprobe 的 stderr 截断后进
//! 错误信息（与 `resynth.rs` 的 curl 子进程同款写法；ffmpeg 没有
//! `--max-time` 对应物，本地有限文件必结束，超时靠上面的计数兜底）。

#![allow(clippy::float_arithmetic)]
#![allow(clippy::float_cmp)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value;

use super::{DescSource, EventDraft, Quality, ShotDraft, WordDraft};
use crate::resynth::{AsrProvider, WhisperAsr};

/// 场景切分阈值（2026-11-30 验收实测定 0.4；2026-12-07 九素材 × 四阈值
/// 复测仍是 0.4 最优，见 D122：0.5 修不好冰雹 13.15s 切分（该切点分数
/// 0.533 仍过阈）却丢已验真的切点；0.3 多出摇镜假切点。阈值是全局常量，
/// 不按工程/素材配——同一素材在任何工程里切分结果必须相同，否则索引
/// 缓存无法复用（原则③⑦）。
const SCENE_THRESHOLD: &str = "0.4";
/// 镜头最短时长（秒）：短于此的镜头不独立成镜（合并规则见
/// `merge_short_shots`）。
const MIN_SHOT_S: f64 = 0.5;
/// 可剪点判定：同一镜头内相邻两词间隔 ≥ 此值（秒）时，取间隔中点。
const CUT_GAP_S: f64 = 0.5;
/// 抽帧宽度（px），JPEG 质量 q4（与验收一致，已验证 token 数）。
const FRAME_WIDTH: u32 = 768;
/// 画质采样帧率（fps）与采样宽度（px）。
const QUALITY_FPS: f64 = 2.0;
const QUALITY_WIDTH: usize = 160;
/// 子进程超时（秒）：ffmpeg/ffprobe/抽帧都是本地有限文件，600 秒是上限。
const CMD_TIMEOUT_SECS: u64 = 600;
/// 截进错误信息的 stderr 上限（字符数）。
const STDERR_LIMIT: usize = 300;
/// 画质判定：亮度 <8 或 >247 的像素计入 clipped。
const CLIP_LOW: u8 = 8;
const CLIP_HIGH: u8 = 247;

/// 子进程临时文件序号（进程内唯一，不读时钟；`resynth.rs` 同款）。
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// ffprobe 探针结果。`fps` 是探针元数据（供调用方 / C-M2 用），当前编排
/// 未读，特许 dead_code（不用 `#[allow]` 之外的办法：删了它以后还得加回来）。
#[derive(Clone, Debug)]
pub struct Probe {
    pub duration_s: f64,
    pub has_video: bool,
    pub has_audio: bool,
    pub width: u32,
    pub height: u32,
    #[allow(dead_code)]
    pub fps: f64,
}

struct CmdOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: String,
}

/// 跑一个子进程：stdout/stderr 各重定向到临时文件（避免管道写满死锁），
/// 循环计数等退出，超时先杀再报错。只在启动失败或超时时返回 Err；
/// 退出码非 0 时由调用方按命令语义处理（ffprobe 非 0 即“不是视频文件”）。
fn run_cmd(program: &str, args: &[String]) -> Result<CmdOutput, String> {
    let tag = format!(
        "{}-{}",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let dir = std::env::temp_dir();
    let out_path = dir.join(format!("clip-seg-{tag}.out"));
    let err_path = dir.join(format!("clip-seg-{tag}.err"));
    let out_file = fs::File::create(&out_path).map_err(|e| format!("建子进程临时文件失败：{e}"))?;
    let err_file = fs::File::create(&err_path).map_err(|e| format!("建子进程临时文件失败：{e}"))?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out_file))
        .stderr(Stdio::from(err_file))
        .spawn()
        .map_err(|e| format!("启动 {program} 失败：{e}"))?;
    let mut waited: u64 = 0;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if waited >= CMD_TIMEOUT_SECS * 10 {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = fs::remove_file(&out_path);
                    let _ = fs::remove_file(&err_path);
                    return Err(format!("{program} 超时（>{CMD_TIMEOUT_SECS} 秒）"));
                }
                std::thread::sleep(Duration::from_millis(100));
                waited += 1;
            }
            Err(e) => {
                let _ = child.kill();
                let _ = fs::remove_file(&out_path);
                let _ = fs::remove_file(&err_path);
                return Err(format!("等 {program} 退出失败：{e}"));
            }
        }
    };
    let stdout = fs::read(&out_path).unwrap_or_default();
    let stderr = fs::read_to_string(&err_path).unwrap_or_default();
    let _ = fs::remove_file(&out_path);
    let _ = fs::remove_file(&err_path);
    Ok(CmdOutput {
        status,
        stdout,
        stderr,
    })
}

/// 子进程非 0 退出时转成 Err（stderr 截断）。
fn ensure_success(out: &CmdOutput, what: &str) -> Result<(), String> {
    if out.status.success() {
        return Ok(());
    }
    Err(format!(
        "{what} 失败（退出码 {}）：{}",
        out.status,
        truncate(&out.stderr, STDERR_LIMIT)
    ))
}

/// 截断到 n 个字符（按字符截，不切断 UTF-8）。
fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n).collect()
    }
}

/// `"30/1"` / `"30000/1001"` → 帧率；`"0/0"` 与非法值 → None。
fn parse_fps(s: &str) -> Option<f64> {
    let (num, den) = s.split_once('/')?;
    let num: f64 = num.trim().parse().ok()?;
    let den: f64 = den.trim().parse().ok()?;
    if den == 0.0 || num <= 0.0 {
        return None;
    }
    Some(num / den)
}

/// JSON 值里的时长：数字或 `"2.000000"` 字符串。
fn json_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// ffprobe 拿时长、视频流（宽/高/帧率）、音频流有无。
/// ffprobe 不可用（启动失败）返回 Err；文件解析不出媒体信息返回
/// Err("不是视频文件")；只有音频流时返回 Ok（has_video=false），调用方
/// 据此转音乐分支；既无视频流又无音频流时返回 Err("不是视频文件")。
pub fn probe(path: &Path) -> Result<Probe, String> {
    let args: Vec<String> = vec![
        "-v".to_string(),
        "error".to_string(),
        "-show_entries".to_string(),
        "format=duration".to_string(),
        "-show_entries".to_string(),
        "stream=index,codec_type,width,height,r_frame_rate,avg_frame_rate".to_string(),
        "-of".to_string(),
        "json".to_string(),
        path.to_string_lossy().into_owned(),
    ];
    let out = run_cmd("ffprobe", &args)?;
    if !out.status.success() {
        return Err("不是视频文件".to_string());
    }
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|_| "不是视频文件".to_string())?;
    let duration_s = v
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(json_f64)
        .filter(|d| *d > 0.0)
        .ok_or_else(|| "ffprobe 未给出有效时长".to_string())?;
    let streams = v
        .get("streams")
        .and_then(|s| s.as_array())
        .ok_or_else(|| "不是视频文件".to_string())?;
    let has_audio = streams
        .iter()
        .any(|s| s.get("codec_type").and_then(|c| c.as_str()) == Some("audio"));
    let Some(video) = streams
        .iter()
        .find(|s| s.get("codec_type").and_then(|c| c.as_str()) == Some("video"))
    else {
        // 无视频流：有音频就是音频文件（走音乐分支），否则不是媒体文件。
        if has_audio {
            return Ok(Probe {
                duration_s,
                has_video: false,
                has_audio: true,
                width: 0,
                height: 0,
                fps: 0.0,
            });
        }
        return Err("不是视频文件".to_string());
    };
    let width = video
        .get("width")
        .and_then(|w| w.as_u64())
        .and_then(|w| u32::try_from(w).ok())
        .ok_or_else(|| "不是视频文件".to_string())?;
    let height = video
        .get("height")
        .and_then(|h| h.as_u64())
        .and_then(|h| u32::try_from(h).ok())
        .ok_or_else(|| "不是视频文件".to_string())?;
    let fps = video
        .get("r_frame_rate")
        .and_then(|f| f.as_str())
        .and_then(parse_fps)
        .or_else(|| {
            video
                .get("avg_frame_rate")
                .and_then(|f| f.as_str())
                .and_then(parse_fps)
        })
        .unwrap_or(0.0);
    Ok(Probe {
        duration_s,
        has_video: true,
        has_audio,
        width,
        height,
        fps,
    })
}

/// ffprobe 读静帧图片的宽/高（D98：`clip ingest-image` 用）。
/// 图片没有时长，不走 `probe`（它要求有效 duration）；只取第一个视频流的
/// width/height，读不到或为 0 时报“不是图片文件”。
pub fn probe_image(path: &Path) -> Result<(u32, u32), String> {
    let args: Vec<String> = vec![
        "-v".to_string(),
        "error".to_string(),
        "-select_streams".to_string(),
        "v:0".to_string(),
        "-show_entries".to_string(),
        "stream=width,height".to_string(),
        "-of".to_string(),
        "json".to_string(),
        path.to_string_lossy().into_owned(),
    ];
    let out = run_cmd("ffprobe", &args)?;
    if !out.status.success() {
        return Err("不是图片文件".to_string());
    }
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|_| "不是图片文件".to_string())?;
    let stream = v
        .get("streams")
        .and_then(|s| s.as_array())
        .and_then(|s| s.first())
        .ok_or_else(|| "不是图片文件".to_string())?;
    let w = stream
        .get("width")
        .and_then(|w| w.as_u64())
        .and_then(|w| u32::try_from(w).ok())
        .filter(|w| *w > 0)
        .ok_or_else(|| "不是图片文件".to_string())?;
    let h = stream
        .get("height")
        .and_then(|h| h.as_u64())
        .and_then(|h| u32::try_from(h).ok())
        .filter(|h| *h > 0)
        .ok_or_else(|| "不是图片文件".to_string())?;
    Ok((w, h))
}

/// ffmpeg `showinfo` 输出里解析场景切点（`pts_time:` 后的秒数）。
/// 只取严格在 (0, duration) 内的切点，去重、升序。
fn parse_pts_times(stderr: &str, duration_s: f64) -> Vec<f64> {
    let mut cuts: Vec<f64> = Vec::new();
    for line in stderr.lines() {
        let Some(pos) = line.find("pts_time:") else {
            continue;
        };
        let rest = &line[pos + "pts_time:".len()..];
        let Some(tok) = rest.split_whitespace().next() else {
            continue;
        };
        if let Ok(t) = tok.parse::<f64>() {
            if t > 0.0 && t < duration_s {
                cuts.push(t);
            }
        }
    }
    cuts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    cuts
}

/// 场景切分：`select='gt(scene,0.4)'` + showinfo，返回镜头边界
/// `[0, 切点..., duration]`（已按 `merge_short_shots` 合并短镜头）。
fn scene_bounds(path: &Path, duration_s: f64) -> Result<Vec<f64>, String> {
    let args: Vec<String> = vec![
        "-nostdin".to_string(),
        "-v".to_string(),
        "info".to_string(),
        "-i".to_string(),
        path.to_string_lossy().into_owned(),
        "-an".to_string(),
        "-vf".to_string(),
        format!("select='gt(scene,{SCENE_THRESHOLD})',showinfo"),
        "-f".to_string(),
        "null".to_string(),
        "-".to_string(),
    ];
    let out = run_cmd("ffmpeg", &args)?;
    ensure_success(&out, "ffmpeg 场景切分")?;
    let cuts = parse_pts_times(&out.stderr, duration_s);
    let mut bounds = vec![0.0];
    bounds.extend(cuts);
    bounds.push(duration_s);
    Ok(merge_short_shots(bounds, MIN_SHOT_S))
}

/// 合并短镜头（确定规则，写死不靠模型猜）：
/// 短于 `min_len` 的镜头并进前一个镜头（延长前一个的出点）；
/// 第一个镜头短时无法并进前一个，改为并进下一个（出点后移）；
/// 只剩一个镜头时保留（再短也是一镜到底的素材本身）。
/// 按时间顺序逐个处理：每次只合并最早的短镜头，再重扫，直到没有短镜头。
fn merge_short_shots(mut bounds: Vec<f64>, min_len: f64) -> Vec<f64> {
    loop {
        if bounds.len() <= 2 {
            break;
        }
        let mut short: Option<usize> = None;
        for i in 0..bounds.len() - 1 {
            if bounds[i + 1] - bounds[i] < min_len {
                short = Some(i);
                break;
            }
        }
        let Some(i) = short else { break };
        if i == 0 {
            bounds.remove(1);
        } else {
            bounds.remove(i);
        }
    }
    bounds
}

/// 抽帧：每镜头在 25%/50%/75% 处各抽 1 帧，缩到 768px 宽、JPEG q4，
/// 存 `work/frames/<stem>.<n>_f<i>.jpg`（i=1..=3）。返回每镜头的 3 帧路径。
fn extract_frames(
    path: &Path,
    work: &Path,
    stem: &str,
    shots: &[(f64, f64)],
    duration_s: f64,
) -> Result<Vec<Vec<PathBuf>>, String> {
    let frames_dir = work.join("frames");
    fs::create_dir_all(&frames_dir).map_err(|e| format!("建 frames 目录失败：{e}"))?;
    let mut all: Vec<Vec<PathBuf>> = Vec::new();
    for (idx, (start, end)) in shots.iter().enumerate() {
        let n = idx + 1;
        let len = end - start;
        let mut frames: Vec<PathBuf> = Vec::new();
        for (j, frac) in [0.25, 0.5, 0.75].iter().enumerate() {
            let mut t = start + len * frac;
            let ceiling = (duration_s - 0.001).max(*start);
            if t > ceiling {
                t = ceiling;
            }
            let out = frames_dir.join(format!("{stem}.{n}_f{}.jpg", j + 1));
            let args: Vec<String> = vec![
                "-nostdin".to_string(),
                "-y".to_string(),
                "-ss".to_string(),
                format!("{t:.3}"),
                "-i".to_string(),
                path.to_string_lossy().into_owned(),
                "-frames:v".to_string(),
                "1".to_string(),
                "-vf".to_string(),
                format!("scale={FRAME_WIDTH}:-1"),
                "-q:v".to_string(),
                "4".to_string(),
                out.to_string_lossy().into_owned(),
            ];
            let r = run_cmd("ffmpeg", &args)?;
            ensure_success(&r, "ffmpeg 抽帧")?;
            frames.push(out);
        }
        all.push(frames);
    }
    Ok(all)
}

/// 抽音频：16k 单声道 wav，供 faster-whisper 用。
fn extract_wav(path: &Path, work: &Path, stem: &str) -> Result<PathBuf, String> {
    let out = work.join(format!("{stem}.wav"));
    let args: Vec<String> = vec![
        "-nostdin".to_string(),
        "-y".to_string(),
        "-i".to_string(),
        path.to_string_lossy().into_owned(),
        "-vn".to_string(),
        "-ac".to_string(),
        "1".to_string(),
        "-ar".to_string(),
        "16000".to_string(),
        out.to_string_lossy().into_owned(),
    ];
    let r = run_cmd("ffmpeg", &args)?;
    ensure_success(&r, "ffmpeg 抽音频")?;
    Ok(out)
}

/// 灰度采样帧：((时间戳, 灰度字节) 列表, 帧高)。
type GraySamples = (Vec<(f64, Vec<u8>)>, usize);

/// 画质采样：灰度 rawvideo（fps=2, scale=160:-1, format=gray），
/// 返回 `((时间戳, 灰度字节) 列表, 帧高)`。帧高由原始宽高比推算，
/// 总字节数对不上时在 ±2 内找能整除的高度（scale 的 -1 取整口径）。
fn sample_gray_frames(path: &Path, width: u32, height: u32) -> Result<GraySamples, String> {
    let args: Vec<String> = vec![
        "-nostdin".to_string(),
        "-i".to_string(),
        path.to_string_lossy().into_owned(),
        "-an".to_string(),
        "-vf".to_string(),
        format!("fps={QUALITY_FPS},scale={QUALITY_WIDTH}:-1,format=gray"),
        "-f".to_string(),
        "rawvideo".to_string(),
        "-pix_fmt".to_string(),
        "gray".to_string(),
        "-".to_string(),
    ];
    let out = run_cmd("ffmpeg", &args)?;
    ensure_success(&out, "ffmpeg 灰度采样")?;
    let expected_h = ((height as f64 * QUALITY_WIDTH as f64) / width as f64).round() as i64;
    let total = out.stdout.len();
    let mut frame_h: Option<usize> = None;
    for off in [0, 1, -1, 2, -2] {
        let h = expected_h + off;
        if h <= 0 {
            continue;
        }
        let bytes = QUALITY_WIDTH * h as usize;
        if bytes > 0 && total % bytes == 0 && total / bytes >= 1 {
            frame_h = Some(h as usize);
            break;
        }
    }
    let Some(h) = frame_h else {
        return Err(format!(
            "灰度采样帧尺寸无法确定（总 {total} 字节，期望高 {expected_h}）"
        ));
    };
    let frame_bytes = QUALITY_WIDTH * h;
    let mut frames: Vec<(f64, Vec<u8>)> = Vec::new();
    for (k, chunk) in out.stdout.chunks(frame_bytes).enumerate() {
        frames.push((k as f64 / QUALITY_FPS, chunk.to_vec()));
    }
    Ok((frames, h))
}

/// 单帧拉普拉斯方差（3x3 核 `[0,1,0;1,-4,1;0,1,0]`，只算内圈像素，
/// 越大越清晰）。帧太小（宽/高 <3）时返回 0。
fn laplacian_variance(frame: &[u8], w: usize, h: usize) -> f64 {
    if w < 3 || h < 3 || frame.len() < w * h {
        return 0.0;
    }
    let mut sum = 0.0;
    let mut count = 0usize;
    let mut laps: Vec<f64> = Vec::new();
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let c = frame[y * w + x] as f64;
            let lap = frame[(y - 1) * w + x] as f64
                + frame[(y + 1) * w + x] as f64
                + frame[y * w + x - 1] as f64
                + frame[y * w + x + 1] as f64
                - 4.0 * c;
            laps.push(lap);
            sum += lap;
            count += 1;
        }
    }
    if count == 0 {
        return 0.0;
    }
    let mean = sum / count as f64;
    let mut var = 0.0;
    for lap in &laps {
        let d = lap - mean;
        var += d * d;
    }
    var / count as f64
}

/// 中位数（偶数个取中间两数均值）。
fn median(mut values: Vec<f64>) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = values.len();
    if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    }
}

/// 采样帧按时间戳分到镜头，算每镜头的画质原始指标（只记原始数，
/// 不聚合、不分档、不编阈值）。
/// - blur：镜头内采样帧拉普拉斯方差的中位数；
/// - shake：镜头内相邻采样帧平均绝对差（<2 帧时为 0）；
/// - luma：镜头内全部采样像素的平均亮度；
/// - clipped：亮度 <8 或 >247 的像素占比。
///
/// 镜头内没有采样帧时（极短镜头落在两次采样之间），blur/luma/clipped
/// 取时间上最近的一帧，shake 为 0——不编造，不静默填 0。
fn quality_for_shots(
    samples: &[(f64, Vec<u8>)],
    w: usize,
    h: usize,
    shots: &[(f64, f64)],
) -> Vec<Quality> {
    let frame_bytes = w * h;
    let mut out: Vec<Quality> = Vec::new();
    for (si, (start, end)) in shots.iter().enumerate() {
        let last = si + 1 == shots.len();
        let mut idxs: Vec<usize> = Vec::new();
        for (k, (t, _)) in samples.iter().enumerate() {
            let inside = if last {
                *t >= *start && *t <= *end
            } else {
                *t >= *start && *t < *end
            };
            if inside {
                idxs.push(k);
            }
        }
        let fallback = idxs.is_empty();
        if fallback {
            let mid = (start + end) / 2.0;
            let mut best: Option<usize> = None;
            let mut best_d = f64::MAX;
            for (k, (t, _)) in samples.iter().enumerate() {
                let d = (t - mid).abs();
                if d < best_d {
                    best_d = d;
                    best = Some(k);
                }
            }
            if let Some(k) = best {
                idxs.push(k);
            }
        }
        if idxs.is_empty() {
            out.push(Quality::default());
            continue;
        }
        let mut blurs: Vec<f64> = Vec::new();
        let mut luma_sum = 0.0;
        let mut clipped_count = 0usize;
        let mut pixel_count = 0usize;
        for &k in &idxs {
            let frame = &samples[k].1;
            if frame.len() < frame_bytes {
                continue;
            }
            blurs.push(laplacian_variance(frame, w, h));
            for &px in frame.iter().take(frame_bytes) {
                luma_sum += px as f64;
                if !(CLIP_LOW..=CLIP_HIGH).contains(&px) {
                    clipped_count += 1;
                }
                pixel_count += 1;
            }
        }
        let shake = if fallback || idxs.len() < 2 {
            0.0
        } else {
            let mut diff_sum = 0.0;
            let mut pairs = 0usize;
            for pair in idxs.windows(2) {
                let a = &samples[pair[0]].1;
                let b = &samples[pair[1]].1;
                if a.len() < frame_bytes || b.len() < frame_bytes {
                    continue;
                }
                for i in 0..frame_bytes {
                    diff_sum += (a[i] as f64 - b[i] as f64).abs();
                }
                pairs += 1;
            }
            if pairs == 0 {
                0.0
            } else {
                diff_sum / (pairs * frame_bytes) as f64
            }
        };
        let luma = if pixel_count == 0 {
            0.0
        } else {
            luma_sum / pixel_count as f64
        };
        let clipped = if pixel_count == 0 {
            0.0
        } else {
            clipped_count as f64 / pixel_count as f64
        };
        out.push(Quality {
            blur: median(blurs),
            shake,
            luma,
            clipped,
        });
    }
    out
}

/// 词按中点时间分到所属镜头：镜头按时间平铺，每个词恰好进一个镜头。
/// 中点落在边界上时进后一个镜头；超出首尾时分别进首/末镜头。
/// 跨切点的词（起点在镜头 in 之前、或终点在 out 之后）把起止钳进
/// 镜头 [in, out]：加载器要求词时间必须在镜头 in/out 之间（否则整
/// 个镜头被丢弃，连带其事件报“镜头不存在”），钳制量至多是词跨过
/// 切点的那一小段，词仍归属中点所在的镜头（原则 ④ 确定性、⑦ 不
/// 产加载器拒收的数据）。
fn assign_words_to_shots(words: Vec<WordDraft>, shots: &[(f64, f64)]) -> Vec<Vec<WordDraft>> {
    let mut per_shot: Vec<Vec<WordDraft>> = vec![Vec::new(); shots.len()];
    if shots.is_empty() {
        return per_shot;
    }
    for mut word in words {
        let mid = (word.start_s + word.end_s) / 2.0;
        let mut target = shots.len() - 1;
        for (i, (_, end)) in shots.iter().enumerate() {
            if mid < *end {
                target = i;
                break;
            }
        }
        let (shot_in, shot_out) = shots[target];
        word.start_s = word.start_s.clamp(shot_in, shot_out);
        word.end_s = word.end_s.clamp(shot_in, shot_out);
        per_shot[target].push(word);
    }
    per_shot
}

/// 同一镜头内的可剪点：相邻两词间隔 ≥0.5s 时，切点取间隔中点
/// （自然停顿，确定性规则）。无词的镜头没有可剪点。
fn cut_points_for_shot(words: &[WordDraft]) -> Vec<f64> {
    let mut cuts: Vec<f64> = Vec::new();
    for pair in words.windows(2) {
        let gap = pair[1].start_s - pair[0].end_s;
        if gap >= CUT_GAP_S {
            cuts.push((pair[0].end_s + pair[1].start_s) / 2.0);
        }
    }
    cuts
}

/// 视频入库分析：切分 → 抽帧 → 画质 → ASR → 可剪点/事件。
/// 非视频文件（无视频流）返回 Err("不是视频文件")；
/// 无音频流时 words 为空，不报错；ASR 失败返回 Err（不静默出无词索引）。
/// `desc` 留空、`desc_source` 为 None，由 `vlm` 或人工填写。
pub fn analyze_video(
    path: &Path,
    work: &Path,
    src_file: &str,
    stem: &str,
) -> Result<Vec<ShotDraft>, String> {
    let probe = probe(path)?;
    if !probe.has_video {
        return Err("不是视频文件".to_string());
    }
    fs::create_dir_all(work).map_err(|e| format!("建工作目录失败：{e}"))?;
    let bounds = scene_bounds(path, probe.duration_s)?;
    let shots: Vec<(f64, f64)> = bounds.windows(2).map(|w| (w[0], w[1])).collect();
    if shots.is_empty() {
        return Err("视频时长无效，未切出镜头".to_string());
    }
    let frames = extract_frames(path, work, stem, &shots, probe.duration_s)?;
    let (samples, gray_h) = sample_gray_frames(path, probe.width, probe.height)?;
    let qualities = quality_for_shots(&samples, QUALITY_WIDTH, gray_h, &shots);
    let mut all_words: Vec<WordDraft> = Vec::new();
    if probe.has_audio {
        let wav = extract_wav(path, work, stem)?;
        // B-roll 语种不定：自动检测语种 + VAD 滤无语音段。
        // 强制 zh 会把英文访谈转成中文幻觉词，风声/噪声段会出“温/泉”式幻觉
        // （2026-11-30 首轮验收实测），所以这里不用缺省的 zh、不开 VAD 的做法。
        let asr = WhisperAsr::resolve().with_language("auto").with_vad(true);
        let transcript = asr.transcribe(&wav).map_err(|e| format!("ASR 失败：{e}"))?;
        all_words = transcript
            .words
            .into_iter()
            .map(|w| WordDraft {
                text: w.text,
                start_s: w.start,
                end_s: w.end,
            })
            .collect();
        all_words.sort_by(|a, b| {
            a.start_s
                .partial_cmp(&b.start_s)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    let words_per_shot = assign_words_to_shots(all_words, &shots);
    let mut drafts: Vec<ShotDraft> = Vec::new();
    for (i, (start, end)) in shots.iter().enumerate() {
        let words = words_per_shot[i].clone();
        let cut_points_s = cut_points_for_shot(&words);
        let events: Vec<EventDraft> = cut_points_s
            .iter()
            .map(|at| EventDraft {
                kind: "pause".to_string(),
                at_s: *at,
            })
            .collect();
        drafts.push(ShotDraft {
            src_file: src_file.to_string(),
            stem: stem.to_string(),
            index: i + 1,
            start_s: *start,
            end_s: *end,
            frames: frames[i].clone(),
            desc: Default::default(),
            desc_source: DescSource::None,
            words,
            cut_points_s,
            events,
            quality: qualities[i].clone(),
        });
    }
    Ok(drafts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as ProcCommand;

    fn word(text: &str, start: f64, end: f64) -> WordDraft {
        WordDraft {
            text: text.to_string(),
            start_s: start,
            end_s: end,
        }
    }

    fn test_tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("clip-seg-test-{}-{name}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    /// whisper 不可用时跳过需要 ASR 的测试（环境依赖，music.rs 同款做法）：
    /// 打印原因后返回 true。
    fn skip_if_no_whisper() -> bool {
        if !WhisperAsr::resolve().python_available() {
            eprintln!(
                "跳过需要 ASR 的测试：找不到 faster-whisper 的 python（设 WHISPER_PYTHON 指定）"
            );
            true
        } else {
            false
        }
    }

    /// 用 ffmpeg 生成测试视频：红 1s + 蓝 1s（两场景）或 testsrc 2s（单场景），
    /// 可选 sine 音轨。失败时直接 panic（本模块测试依赖 ffmpeg）。
    fn make_video(path: &Path, two_scene: bool, with_audio: bool) {
        let mut cmd = ProcCommand::new("ffmpeg");
        cmd.args(["-y", "-v", "error"]);
        if two_scene {
            cmd.args([
                "-f",
                "lavfi",
                "-i",
                "color=c=red:d=1:r=30:size=320x240",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:d=1:r=30:size=320x240",
                "-filter_complex",
                "[0:v][1:v]concat=n=2:v=1:a=0",
            ]);
        } else {
            cmd.args([
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=2:size=320x240:rate=30",
            ]);
        }
        if with_audio {
            cmd.args(["-f", "lavfi", "-i", "sine=frequency=440:duration=2"]);
            cmd.args(["-shortest"]);
        }
        cmd.args(["-c:v", "libx264", "-pix_fmt", "yuv420p"]);
        if with_audio {
            cmd.args(["-c:a", "aac"]);
        }
        cmd.arg(path);
        let out = cmd.output().expect("启动 ffmpeg 失败");
        assert!(
            out.status.success(),
            "生成测试视频失败：{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn fps_parses_rational_rates() {
        assert_eq!(parse_fps("30/1"), Some(30.0));
        let fps = parse_fps("30000/1001").unwrap();
        assert!((fps - 29.970_029_97).abs() < 1e-6);
        assert_eq!(parse_fps("0/0"), None);
        assert_eq!(parse_fps("30"), None);
        assert_eq!(parse_fps("x/y"), None);
    }

    #[test]
    fn pts_times_parsed_and_clamped() {
        let stderr = "[Parsed_showinfo_1 @ 0x1] config in time_base: 1/15360\n\
             [Parsed_showinfo_1 @ 0x1] n:   0 pts:  15360 pts_time:1       duration:    512 fmt:yuv420p\n\
             [Parsed_showinfo_1 @ 0x1] n:   1 pts:  53760 pts_time:3.5 duration:    512 fmt:yuv420p\n\
             [Parsed_showinfo_1 @ 0x1] n:   2 pts:      0 pts_time:0 duration:    512 fmt:yuv420p\n";
        assert_eq!(parse_pts_times(stderr, 4.0), vec![1.0, 3.5]);
        assert_eq!(parse_pts_times(stderr, 2.0), vec![1.0]);
        assert!(parse_pts_times("", 2.0).is_empty());
    }

    #[test]
    fn short_shots_merge_into_previous() {
        // 短镜头 [1.0,1.3] 并进前一个：删前边界，前一个出点延到 1.3。
        assert_eq!(
            merge_short_shots(vec![0.0, 1.0, 1.3, 2.0], 0.5),
            vec![0.0, 1.3, 2.0]
        );
        // 两段连续短镜头逐个并进前一个：[0,1.3,1.6,3.0] → [0,1.6,3.0]。
        assert_eq!(
            merge_short_shots(vec![0.0, 1.0, 1.3, 1.6, 3.0], 0.5),
            vec![0.0, 1.6, 3.0]
        );
    }

    #[test]
    fn first_short_shot_merges_into_next() {
        assert_eq!(
            merge_short_shots(vec![0.0, 0.3, 1.0, 2.0], 0.5),
            vec![0.0, 1.0, 2.0]
        );
        assert_eq!(
            merge_short_shots(vec![0.0, 0.3, 0.6, 2.0], 0.5),
            vec![0.0, 0.6, 2.0]
        );
    }

    #[test]
    fn single_short_video_keeps_one_shot() {
        assert_eq!(merge_short_shots(vec![0.0, 0.4], 0.5), vec![0.0, 0.4]);
        assert_eq!(merge_short_shots(vec![0.0, 2.0], 0.5), vec![0.0, 2.0]);
    }

    #[test]
    fn cut_points_use_gap_midpoints() {
        let words = vec![
            word("你好", 0.0, 0.5),
            word("世界", 1.0, 1.5),
            word("再见", 1.9, 2.4),
        ];
        assert_eq!(cut_points_for_shot(&words), vec![0.75]);
        // 间隔恰好 0.5s 时出切点。
        let words = vec![word("甲", 0.0, 1.0), word("乙", 1.5, 2.0)];
        assert_eq!(cut_points_for_shot(&words), vec![1.25]);
        // 无词 / 单词时没有可剪点。
        assert!(cut_points_for_shot(&[]).is_empty());
        assert!(cut_points_for_shot(&[word("甲", 0.0, 1.0)]).is_empty());
    }

    #[test]
    fn words_assigned_by_midpoint_exactly_once() {
        let shots = vec![(0.0, 1.0), (1.0, 2.0)];
        let words = vec![
            word("甲", 0.2, 0.4),
            word("乙", 0.9, 1.1), // 中点 1.0 落在边界，进后一个镜头
            word("丙", 1.8, 2.2), // 中点 2.0 超出末尾，进末镜头
        ];
        let per = assign_words_to_shots(words, &shots);
        assert_eq!(per.len(), 2);
        assert_eq!(per[0].len(), 1);
        assert_eq!(per[0][0].text, "甲");
        assert_eq!(per[1].len(), 2);
        assert_eq!(per[1][0].text, "乙");
        assert_eq!(per[1][1].text, "丙");
    }

    #[test]
    fn words_straddling_a_cut_are_clamped_into_the_shot() {
        // 词横跨切点：起点在镜头 in 之前（中点在后一镜头），加载器会拒收；
        // 归属仍按中点，起止钳进镜头 [in, out]。
        let shots = vec![(0.0, 5.0), (5.0, 10.0)];
        let words = vec![
            word("甲", 4.8, 5.4),  // 中点 5.1，进第 2 个镜头，起点钳到 5.0
            word("乙", 9.7, 10.3), // 中点 10.0，进末镜头，终点钳到 10.0
        ];
        let per = assign_words_to_shots(words, &shots);
        assert_eq!(per[0].len(), 0);
        assert_eq!(per[1].len(), 2);
        assert_eq!(per[1][0].start_s, 5.0);
        assert_eq!(per[1][0].end_s, 5.4);
        assert_eq!(per[1][1].start_s, 9.7);
        assert_eq!(per[1][1].end_s, 10.0);
    }

    #[test]
    fn median_covers_odd_and_even() {
        assert_eq!(median(vec![3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(vec![1.0, 2.0, 3.0, 4.0]), 2.5);
        assert_eq!(median(vec![]), 0.0);
    }

    #[test]
    fn laplacian_zero_on_uniform_frame() {
        let frame = vec![128u8; 25];
        assert_eq!(laplacian_variance(&frame, 5, 5), 0.0);
        // 中心一个亮点：内圈拉普拉斯不为 0。
        let mut frame = vec![0u8; 25];
        frame[12] = 255;
        assert!(laplacian_variance(&frame, 5, 5) > 0.0);
        // 帧太小直接给 0，不 panic。
        assert_eq!(laplacian_variance(&[1, 2, 3, 4], 2, 2), 0.0);
    }

    #[test]
    fn quality_stats_on_synthetic_frames() {
        // 全黑帧：luma 0，clipped 1（<8），blur 0，单帧 shake 0。
        let black = vec![0u8; 160 * 120];
        let samples = vec![(0.0, black)];
        let q = quality_for_shots(&samples, 160, 120, &[(0.0, 1.0)]);
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].blur, 0.0);
        assert_eq!(q[0].shake, 0.0);
        assert_eq!(q[0].luma, 0.0);
        assert_eq!(q[0].clipped, 1.0);
        // 全白帧：luma 255，clipped 1（>247）。
        let white = vec![255u8; 160 * 120];
        let samples = vec![(0.0, white)];
        let q = quality_for_shots(&samples, 160, 120, &[(0.0, 1.0)]);
        assert_eq!(q[0].luma, 255.0);
        assert_eq!(q[0].clipped, 1.0);
        // 两帧黑白交替：shake 为满幅 255。
        let samples = vec![(0.0, vec![0u8; 160 * 120]), (0.5, vec![255u8; 160 * 120])];
        let q = quality_for_shots(&samples, 160, 120, &[(0.0, 1.0)]);
        assert_eq!(q[0].shake, 255.0);
        assert_eq!(q[0].luma, 127.5);
    }

    #[test]
    fn quality_falls_back_to_nearest_frame() {
        // 镜头 [0.9, 1.0] 内没有采样帧（采样在 0 与 0.5）：取最近帧，不 panic。
        let frame = vec![100u8; 160 * 120];
        let samples = vec![(0.0, frame.clone()), (0.5, frame)];
        let q = quality_for_shots(&samples, 160, 120, &[(0.9, 1.0)]);
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].luma, 100.0);
        assert_eq!(q[0].shake, 0.0);
    }

    #[test]
    fn probe_rejects_non_video() {
        let dir = test_tmp("probe_text");
        let txt = dir.join("note.txt");
        fs::write(&txt, "这不是视频").unwrap();
        let err = probe(&txt).unwrap_err();
        assert_eq!(err, "不是视频文件");
        let missing = dir.join("nope.mp4");
        assert!(probe(&missing).is_err());
    }

    #[test]
    fn probe_reads_generated_video() {
        let dir = test_tmp("probe_video");
        let path = dir.join("two.mp4");
        make_video(&path, true, true);
        let p = probe(&path).unwrap();
        assert!(p.has_video);
        assert!(p.has_audio);
        assert_eq!(p.width, 320);
        assert_eq!(p.height, 240);
        assert!((p.fps - 30.0).abs() < 1e-6);
        assert!((p.duration_s - 2.0).abs() < 0.05);
    }

    #[test]
    fn probe_audio_only_returns_no_video() {
        let dir = test_tmp("probe_audio");
        let path = dir.join("tone.wav");
        let mut cmd = ProcCommand::new("ffmpeg");
        cmd.args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
        ]);
        cmd.arg(&path);
        let out = cmd.output().expect("启动 ffmpeg 失败");
        assert!(
            out.status.success(),
            "生成测试音频失败：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let p = probe(&path).unwrap();
        assert!(!p.has_video);
        assert!(p.has_audio);
        assert!((p.duration_s - 2.0).abs() < 0.05);
    }

    #[test]
    fn analyze_video_two_scenes_with_audio() {
        if skip_if_no_whisper() {
            return;
        }
        let dir = test_tmp("analyze_two");
        let path = dir.join("two.mp4");
        make_video(&path, true, true);
        let work = dir.join("work");
        let shots = analyze_video(&path, &work, "media/two.mp4", "two").unwrap();
        assert_eq!(shots.len(), 2);
        assert_eq!(shots[0].index, 1);
        assert_eq!(shots[1].index, 2);
        assert!((shots[0].start_s - 0.0).abs() < 1e-6);
        assert!((shots[0].end_s - 1.0).abs() < 0.05);
        assert!((shots[1].end_s - 2.0).abs() < 0.05);
        for shot in &shots {
            assert_eq!(shot.src_file, "media/two.mp4");
            assert_eq!(shot.stem, "two");
            assert_eq!(shot.frames.len(), 3);
            for f in &shot.frames {
                assert!(f.exists(), "抽帧不存在：{}", f.display());
            }
            assert!(shot.desc.is_empty());
            assert_eq!(shot.desc_source, DescSource::None);
            assert_eq!(shot.events.len(), shot.cut_points_s.len());
            assert!(shot.events.iter().all(|e| e.kind == "pause"));
            assert!(shot.quality.blur >= 0.0);
            assert!((0.0..=255.0).contains(&shot.quality.luma));
            assert!((0.0..=1.0).contains(&shot.quality.clipped));
            assert!(shot.quality.shake >= 0.0);
        }
        // 纯音调无语音：只断言词按时间分进镜头、切点升序且与事件一一对应，
        // 不断言词数（whisper 对纯音调的输出本身就不确定）。
        for shot in &shots {
            let mut prev = f64::MIN;
            for w in &shot.words {
                assert!(w.start_s >= prev);
                prev = w.start_s;
            }
            let mut prev_cut = f64::MIN;
            for c in &shot.cut_points_s {
                assert!(*c > prev_cut);
                prev_cut = *c;
            }
        }
    }

    #[test]
    fn analyze_video_without_audio_has_no_words() {
        let dir = test_tmp("analyze_noaudio");
        let path = dir.join("one.mp4");
        make_video(&path, false, false);
        let work = dir.join("work");
        let shots = analyze_video(&path, &work, "media/one.mp4", "one").unwrap();
        assert_eq!(shots.len(), 1);
        assert!(shots[0].words.is_empty());
        assert!(shots[0].cut_points_s.is_empty());
        assert!(shots[0].events.is_empty());
        assert_eq!(shots[0].frames.len(), 3);
    }

    #[test]
    fn analyze_video_rejects_non_video() {
        let dir = test_tmp("analyze_text");
        let txt = dir.join("note.txt");
        fs::write(&txt, "这不是视频").unwrap();
        let err = analyze_video(&txt, &dir.join("work"), "media/note.txt", "note").unwrap_err();
        assert_eq!(err, "不是视频文件");
    }
}

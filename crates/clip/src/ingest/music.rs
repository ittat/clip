//! 音乐节拍检测（阶段 6 C-M1，设计 §4、§6.9）：`scripts/music_beats.py`
//! 的 Rust 壳，调 numpy 谱通量 + 自相关算 BPM、first_bar，
//! 供 §6.9 的段落切点吸附强拍、片尾对齐小节线用。
//!
//! 合同（`super::MusicDraft`）：`analyze(path, work, bpm_override)`。
//! `src_file` 填 `path` 的文件名（`file_name()`）；编排侧随后会用复制进
//! 工程后的相对路径覆盖它——analyze 只负责算数，不负责复制文件。
//!
//! 原则（设计 §1）：④ 节拍检测是信号处理，交给程序，不靠模型猜；
//! ⑦ 可预测比最优重要——置信度不足就拒绝写音乐条目，不编一个 BPM。
//!
//! 与 `resynth.rs` 的 `WhisperAsr` 同款做法：助手脚本用 `include_str!`
//! 编译进二进制，运行时写临时文件再调；python 路径由环境变量
//! `MUSIC_PYTHON` 指定，未设时回落 `WHISPER_PYTHON`（同一个 venv），
//! 都未设时用缺省路径
//!（`~/workspace/ai-video-editor/data/venv-whisper/bin/python`）；
//! 超时 300 秒，超时杀进程；结果走 out.json 文件，不走管道。
//!
//! BPM 取整（加载器硬性要求，见 `core-store/src/load.rs`）：
//! `60 * 705600000 % bpm == 0`，否则加载报错。检测出的 BPM 若不整除，
//! 取最近的能整除的整数，并列取小的（见 `snap_bpm`）。
//!
//! 拍号固定 4/4（`meter: 4`）：拍号检测超出范围，列为未决。
//! 置信度门：`confidence < 1.5` 时拒绝，返回 Err（写明置信度数值，
//! 并提示“请用 --bpm 指定”），不猜 BPM。阈值 1.5 是实测标定的
//! （D113，U21 重校准 2026-12-04，维持不变）：通过侧 4 首节拍清晰配乐
//! 全部 ≥1.581（vibe-bgm 1.581、kulakovka 1.805、atlas 1.908、vaitsez
//! 2.630），拒绝侧全部 BPM 不可信（白噪声 10 样本上限 1.046、古琴 1.164、
//! 氛围垫子 1.019、混音 1.27–1.34、实拍音轨 1.02–1.07）；降门到 1.2 会
//! 放进错 BPM，升门到 1.6 会拒掉 vibe-bgm。校准报告见
//! `~/workspace/clip-acceptance/u21-calibration/CALIBRATION-REPORT.md`。
//! `bpm_override` 有值时跳过检测直接用它（仍取整；first_bar 与 bars
//! 按给定 BPM 算；检测也失败时 first_bar=0s、bars=1、confidence=0.0）。

#![allow(clippy::float_arithmetic)] // 秒、置信度是入库边界值，不是求解器状态
#![allow(clippy::float_cmp)] // 置信度门、时长比较只在入库边界上做

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use super::MusicDraft;

/// 音乐节拍助手脚本（`scripts/music_beats.py`），编译进二进制，运行时写
/// 到工作目录再调。脚本本身也能独立跑：`music_beats.py <音频> <out.json>`。
const MUSIC_SCRIPT: &str = include_str!("../../../../scripts/music_beats.py");
/// 临时文件名序号（进程内唯一，不读时钟）。
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
/// 单次检测超时（python + numpy 启动约 2 秒，30 秒音频约 2.5 秒；
/// 300 秒是上限，不是预期耗时）。
const MUSIC_TIMEOUT_SECS: u64 = 300;
/// 置信度门：低于它不写音乐条目（原则 ⑦：宁缺毋滥，不编 BPM）。
/// 1.5 是实测标定值（D113，U21 重校准 2026-12-04 维持：通过侧 ≥1.581、
/// 拒绝侧 ≤1.34、白噪声上限 1.046）。
const CONFIDENCE_MIN: f64 = 1.5;
/// 拍号：C-M1 只认 4/4（检测拍号超出范围，列为未决）。
const METER: u32 = 4;

/// python 路径回落链（纯函数，方便单测；不在测试里改环境变量，
/// 并行测试共享 env 会竞态）：`MUSIC_PYTHON` → `WHISPER_PYTHON` →
/// 缺省 venv 路径。空串当未设。两个变量本就指向同一个 venv，
/// 只设一个时不该去找不存在的缺省路径（2026-12-06 冰雹样片实测卡点）。
fn resolve_python_from(music: Option<String>, whisper: Option<String>, home: &str) -> String {
    music
        .filter(|s| !s.is_empty())
        .or_else(|| whisper.filter(|s| !s.is_empty()))
        .unwrap_or_else(|| format!("{home}/workspace/ai-video-editor/data/venv-whisper/bin/python"))
}

/// python 路径：读环境变量走 `resolve_python_from` 回落链。
fn resolve_python() -> String {
    resolve_python_from(
        std::env::var("MUSIC_PYTHON").ok(),
        std::env::var("WHISPER_PYTHON").ok(),
        &std::env::var("HOME").unwrap_or_default(),
    )
}

/// BPM 取整到最近的能整除 `60 * 705600000`（一分钟的 flicks 数）的整数，
/// 并列取小的；0 不是合法 BPM。加载器硬性要求（见 `core-store/src/load.rs`）：
/// 拍长必须是整数个 flick，否则加载报错。
pub fn snap_bpm(bpm: u32) -> Result<u32, String> {
    if bpm == 0 {
        return Err("bpm 须为正数".to_string());
    }
    let minute: i64 = 60 * 705_600_000;
    let b = i64::from(bpm);
    let mut dist: i64 = 0;
    loop {
        if dist > 1_000_000 {
            return Err(format!("bpm {bpm} 附近找不到能整除一分钟 flicks 数的整数"));
        }
        // 每轮先查小的再查大的：并列时取小的。
        if b - dist >= 1 && minute % (b - dist) == 0 {
            return Ok((b - dist) as u32);
        }
        if b + dist <= i64::from(u32::MAX) && minute % (b + dist) == 0 {
            return Ok((b + dist) as u32);
        }
        dist += 1;
    }
}

/// 小节数：`floor((总时长 - first_bar) / (60/bpm*4))`，不足 1 个小节时为 1。
/// 纯函数，检测与 `--bpm` 两路共用（原则 ⑤：bars 的算法只有一个主人）。
pub fn bars_for(duration_s: f64, first_bar_s: f64, bpm: u32) -> u32 {
    if bpm == 0 {
        return 1;
    }
    let bar_s = 60.0 / f64::from(bpm) * 4.0;
    let remain = duration_s - first_bar_s;
    if remain <= 0.0 || bar_s <= 0.0 {
        return 1;
    }
    let n = (remain / bar_s).floor() as u32;
    n.max(1)
}

/// 置信度门（原则 ⑦）：低于阈值拒绝写音乐条目，写明置信度数值，
/// 并提示用 `--bpm` 指定。
fn check_confidence(confidence: f64) -> Result<(), String> {
    if confidence < CONFIDENCE_MIN {
        return Err(format!(
            "音乐节拍检测置信度 {confidence:.2} 低于阈值 {CONFIDENCE_MIN:.1}，不写音乐条目：请用 --bpm 指定"
        ));
    }
    Ok(())
}

/// 助手脚本的 JSON 输出 → MusicDraft。纯函数，方便单测。
/// `bpm_override` 有值时跳过检测：直接用指定的 BPM（仍取整），
/// first_bar 用检测的起始峰（没有则 0s），bars 按给定 BPM 算，
/// confidence 照实取检测值（检测失败时为 0.0，不拦）。
/// 无指定时：检测不到周期、或置信度低于阈值，都返回 Err。
fn draft_from_detection(
    src_file: &str,
    v: &Value,
    bpm_override: Option<u32>,
) -> Result<MusicDraft, String> {
    let first_bar_s = v
        .get("first_bar_s")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .max(0.0);
    let duration_s = v.get("duration_s").and_then(Value::as_f64);
    let confidence = v.get("confidence").and_then(Value::as_f64).unwrap_or(0.0);
    if let Some(bpm) = bpm_override {
        let bpm = snap_bpm(bpm)?;
        let bars = duration_s.map_or(1, |d| bars_for(d, first_bar_s, bpm));
        return Ok(MusicDraft {
            src_file: src_file.to_string(),
            bpm,
            meter: METER,
            first_bar_s,
            bars,
            loudness_lufs: None,
            true_peak_db: None,
            confidence,
        });
    }
    if let Some(err) = v.get("error").and_then(|x| x.as_str()) {
        return Err(format!("节拍检测失败：{err}"));
    }
    let detected = v
        .get("bpm")
        .and_then(Value::as_u64)
        .ok_or_else(|| "节拍检测未找到周期（bpm 为空）：请用 --bpm 指定".to_string())?;
    let detected = u32::try_from(detected).map_err(|_| "检测到的 bpm 超出范围".to_string())?;
    check_confidence(confidence)?;
    let bpm = snap_bpm(detected)?;
    let duration_s = duration_s.ok_or_else(|| "节拍检测结果里没有 duration_s".to_string())?;
    Ok(MusicDraft {
        src_file: src_file.to_string(),
        bpm,
        meter: METER,
        first_bar_s,
        bars: bars_for(duration_s, first_bar_s, bpm),
        loudness_lufs: None,
        true_peak_db: None,
        confidence,
    })
}

/// 分析一个音乐文件，返回节拍草稿。
///
/// `src_file` 填 `path` 的文件名；编排侧随后会用复制进工程后的相对路径
/// 覆盖它。`work` 是放临时脚本与 out.json 的工作目录（不存在则创建，
/// 用完删除）。`bpm_override` 有值时跳过 BPM 检测直接用它。
pub fn analyze(path: &Path, work: &Path, bpm_override: Option<u32>) -> Result<MusicDraft, String> {
    let src_file = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    if let Some(0) = bpm_override {
        return Err("bpm 须为正数".to_string());
    }
    let python = resolve_python();
    if !Path::new(&python).exists() {
        return Err(format!(
            "找不到音乐分析的 python：{python}（设 MUSIC_PYTHON 或 WHISPER_PYTHON 指定）"
        ));
    }
    fs::create_dir_all(work).map_err(|e| format!("创建工作目录 {} 失败：{e}", work.display()))?;
    let tag = format!(
        "{}-{}",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let script_path = work.join(format!("clip-music-beats-{tag}.py"));
    let out_path = work.join(format!("clip-music-beats-{tag}.json"));
    fs::write(&script_path, MUSIC_SCRIPT)
        .map_err(|e| format!("写 music_beats 助手脚本失败：{e}"))?;
    let run = run_helper(&python, &script_path, path, &out_path);
    let _ = fs::remove_file(&script_path);
    let text = fs::read_to_string(&out_path).ok();
    let _ = fs::remove_file(&out_path);
    let mut draft = match text {
        Some(text) => {
            let v: Value =
                serde_json::from_str(&text).map_err(|e| format!("节拍检测结果解析失败：{e}"))?;
            draft_from_detection(&src_file, &v, bpm_override)
        }
        // 助手完全没产出（超时被杀、进程崩溃）：无指定时报错；
        // 有指定时检测失败只影响 first_bar/bars，按合同降级为
        // first_bar=0s、bars=1、confidence=0.0，仍用指定的 BPM。
        None => match bpm_override {
            Some(bpm) => {
                let bpm = snap_bpm(bpm)?;
                Ok(MusicDraft {
                    src_file,
                    bpm,
                    meter: METER,
                    first_bar_s: 0.0,
                    bars: 1,
                    loudness_lufs: None,
                    true_peak_db: None,
                    confidence: 0.0,
                })
            }
            None => Err(run
                .err()
                .unwrap_or_else(|| "读节拍检测结果失败：out.json 不存在".to_string())),
        },
    }?;
    // U13：入库时量一次响度（loudnorm 综合响度 + 真峰），与 bpm 同口径存字段；
    // 检查侧只读这个数、不对音频重算。测不出不改草稿（None），不拦入库。
    attach_loudness(&mut draft, path);
    Ok(draft)
}

/// U13：入库时量一次响度并写进草稿（只读存量、不重算的源头）。
/// 测不出（无 ffmpeg / 数字静音的 -inf）不改草稿（None），不拦入库。
pub fn attach_loudness(draft: &mut MusicDraft, path: &Path) {
    if let Ok(m) = crate::generate_check::measure_loudness_lufs(path) {
        if m.integrated_lufs.is_finite() && m.true_peak_db.is_finite() {
            draft.loudness_lufs = Some(m.integrated_lufs);
            draft.true_peak_db = Some(m.true_peak_db);
        }
    }
}

/// 调助手脚本，带超时：超时先杀子进程再报错。stdout/stderr 直接丢弃
///（结果走 out.json 文件，避免管道写满死锁）。
#[allow(clippy::disallowed_methods)] // 超时只管等子进程多久，不影响编译结果的确定性
fn run_helper(python: &str, script: &Path, audio: &Path, out: &Path) -> Result<(), String> {
    let mut child = Command::new(python)
        .arg(script)
        .arg(audio)
        .arg(out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("启动 music_beats 失败（{python}）：{e}"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(MUSIC_TIMEOUT_SECS);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(());
                }
                return Err(format!("music_beats 助手退出码异常：{status}"));
            }
            Ok(None) => {
                if std::time::Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("节拍检测超时（>{MUSIC_TIMEOUT_SECS} 秒）"));
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Err(e) => return Err(format!("等 music_beats 退出失败：{e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn resolve_python_fallback_chain() {
        // 只设 MUSIC_PYTHON：用它。
        assert_eq!(
            resolve_python_from(
                Some("/m/python".into()),
                Some("/w/python".into()),
                "/home/x"
            ),
            "/m/python"
        );
        // 只设 WHISPER_PYTHON：回落到它，不去找缺省路径。
        assert_eq!(
            resolve_python_from(None, Some("/w/python".into()), "/home/x"),
            "/w/python"
        );
        // 都不设：缺省 venv 路径。
        assert_eq!(
            resolve_python_from(None, None, "/home/x"),
            "/home/x/workspace/ai-video-editor/data/venv-whisper/bin/python"
        );
        // 空串当未设，继续回落。
        assert_eq!(
            resolve_python_from(Some(String::new()), Some("/w/python".into()), "/home/x"),
            "/w/python"
        );
    }

    #[test]
    fn snap_bpm_takes_nearest_divisor_ties_go_lower() {
        // 120/60/90/100/180 本身就能整除。
        assert_eq!(snap_bpm(120).unwrap(), 120);
        assert_eq!(snap_bpm(60).unwrap(), 60);
        assert_eq!(snap_bpm(90).unwrap(), 90);
        assert_eq!(snap_bpm(100).unwrap(), 100);
        assert_eq!(snap_bpm(180).unwrap(), 180);
        // 121：120（差 1）比 126（差 5）近。
        assert_eq!(snap_bpm(121).unwrap(), 120);
        // 119：118（2×59）不行，120（差 1）最近。
        assert_eq!(snap_bpm(119).unwrap(), 120);
        // 132（2²×3×11）：135（3³×5，差 3）比 128（2⁷，差 4）近。
        assert_eq!(snap_bpm(132).unwrap(), 135);
        // 111：112（2⁴×7，差 1）最近。
        assert_eq!(snap_bpm(111).unwrap(), 112);
        // 11：10 与 12 都差 1，并列取小的 10。
        assert_eq!(snap_bpm(11).unwrap(), 10);
        assert!(snap_bpm(0).is_err());
    }

    #[test]
    fn snap_bpm_results_divide_a_minute_of_flicks() {
        let minute: i64 = 60 * 705_600_000;
        for bpm in 60..=180 {
            let snapped = snap_bpm(bpm).unwrap();
            assert_eq!(minute % i64::from(snapped), 0, "bpm {bpm} -> {snapped}");
            assert!((i64::from(snapped) - i64::from(bpm)).abs() <= 6);
        }
    }

    #[test]
    fn bars_for_floors_and_clamps_to_one() {
        assert_eq!(bars_for(8.0, 0.0, 120), 4);
        assert_eq!(bars_for(10.0, 0.0, 120), 5);
        assert_eq!(bars_for(8.5, 0.5, 120), 4);
        // 不足 1 个小节时为 1。
        assert_eq!(bars_for(1.0, 0.0, 120), 1);
        assert_eq!(bars_for(0.5, 0.0, 120), 1);
        assert_eq!(bars_for(10.0, 9.9, 120), 1);
        assert_eq!(bars_for(1.0, 2.0, 120), 1);
        assert_eq!(bars_for(8.0, 0.0, 0), 1);
    }

    fn detection_json(bpm: Value, confidence: f64, first_bar_s: Value, duration_s: f64) -> Value {
        serde_json::json!({
            "bpm": bpm,
            "confidence": confidence,
            "first_bar_s": first_bar_s,
            "duration_s": duration_s,
        })
    }

    #[test]
    fn json_parses_to_draft_with_snapped_bpm() {
        // 检测到 132：取整到 135；小节 = floor((8-0.064)/(60/135*4)) = 4。
        let v = detection_json(serde_json::json!(132), 100.0, serde_json::json!(0.064), 8.0);
        let d = draft_from_detection("song.mp3", &v, None).unwrap();
        assert_eq!(d.src_file, "song.mp3");
        assert_eq!(d.bpm, 135);
        assert_eq!(d.meter, 4);
        assert!((d.first_bar_s - 0.064).abs() < 1e-9);
        assert_eq!(d.bars, 4);
        assert!((d.confidence - 100.0).abs() < 1e-9);
    }

    #[test]
    fn confidence_gate_rejects_low_with_value_and_hint() {
        let v = detection_json(serde_json::json!(174), 1.04, serde_json::json!(0.064), 8.0);
        let err = draft_from_detection("noise.wav", &v, None).unwrap_err();
        assert!(err.contains("1.04"), "err: {err}");
        assert!(err.contains("--bpm"), "err: {err}");
    }

    #[test]
    fn confidence_gate_boundary_passes_at_one_point_five() {
        // 阈值 1.5 是实测标定值：白噪声约 1.01–1.04，真实 BGM 1.58。
        let v = detection_json(serde_json::json!(120), 1.5, serde_json::json!(0.0), 8.0);
        assert!(draft_from_detection("song.mp3", &v, None).is_ok());
        let v = detection_json(serde_json::json!(120), 1.49, serde_json::json!(0.0), 8.0);
        assert!(draft_from_detection("song.mp3", &v, None).is_err());
    }

    #[test]
    fn json_error_and_missing_bpm_are_errors() {
        let v = serde_json::json!({"error": "ffmpeg 转码失败"});
        let err = draft_from_detection("bad.mp3", &v, None).unwrap_err();
        assert!(err.contains("ffmpeg"), "err: {err}");
        let v = detection_json(serde_json::json!(null), 0.0, serde_json::json!(null), 4.0);
        let err = draft_from_detection("silence.wav", &v, None).unwrap_err();
        assert!(err.contains("--bpm"), "err: {err}");
    }

    #[test]
    fn override_skips_detection_gate_and_uses_given_bpm() {
        // 检测一无所获（bpm 空、置信度 0），指定 120 仍能出结果。
        let v = detection_json(serde_json::json!(null), 0.0, serde_json::json!(null), 16.0);
        let d = draft_from_detection("song.mp3", &v, Some(120)).unwrap();
        assert_eq!(d.bpm, 120);
        assert_eq!(d.first_bar_s, 0.0);
        assert_eq!(d.bars, 8);
        assert!((d.confidence - 0.0).abs() < 1e-9);
    }

    #[test]
    fn override_with_error_json_degrades_to_first_bar_zero_bars_one() {
        let v = serde_json::json!({"error": "ffmpeg 转码失败"});
        let d = draft_from_detection("song.mp3", &v, Some(120)).unwrap();
        assert_eq!(d.bpm, 120);
        assert_eq!(d.first_bar_s, 0.0);
        assert_eq!(d.bars, 1);
    }

    #[test]
    fn override_bpm_is_snapped_too() {
        let v = detection_json(serde_json::json!(null), 0.0, serde_json::json!(0.0), 8.0);
        let d = draft_from_detection("song.mp3", &v, Some(132)).unwrap();
        assert_eq!(d.bpm, 135);
    }

    // --- 端到端：直接写 PCM wav（不依赖 ffmpeg），调 analyze ---

    /// 16k 单声道 16 位 PCM wav。`samples` 为 -1.0..1.0 的采样。
    fn write_wav(path: &Path, samples: &[f64]) {
        let data_len = samples.len() * 2;
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
        v.extend_from_slice(b"WAVE");
        v.extend_from_slice(b"fmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&16000u32.to_le_bytes());
        v.extend_from_slice(&32000u32.to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&(data_len as u32).to_le_bytes());
        for s in samples {
            let q = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
            v.extend_from_slice(&q.to_le_bytes());
        }
        fs::write(path, v).unwrap();
    }

    /// 120 BPM click track：8 秒，每 0.5 秒一个 10ms、1kHz 衰减 burst。
    fn click_track_120() -> Vec<f64> {
        let sr = 16000usize;
        let mut s = vec![0.0f64; 8 * sr];
        for k in 0..16 {
            let t0 = k * sr / 2;
            for j in 0..160 {
                let decay = 1.0 - j as f64 / 160.0;
                let phase = 2.0 * std::f64::consts::PI * 1000.0 * j as f64 / sr as f64;
                s[t0 + j] += 0.8 * decay * phase.sin();
            }
        }
        s
    }

    /// 确定性白噪声：xorshift64，固定种子，不读随机数。
    fn white_noise(secs: usize) -> Vec<f64> {
        let mut state: u64 = 0x1234_5678_9abc_def0;
        let mut out = Vec::with_capacity(secs * 16000);
        for _ in 0..secs * 16000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            out.push((state as f64 / u64::MAX as f64) - 0.5);
        }
        out
    }

    /// 端到端测试的工作目录（进程内唯一）。
    fn e2e_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("clip-music-test-{}-{tag}", std::process::id()))
    }

    /// python 不可用时跳过端到端测试（环境依赖，见 analyze 的报错）：
    /// 打印原因后返回 true。
    fn skip_if_no_python() -> bool {
        let python = resolve_python();
        if !Path::new(&python).exists() {
            eprintln!("跳过端到端测试：找不到 {python}（设 MUSIC_PYTHON 或 WHISPER_PYTHON 指定）");
            true
        } else {
            false
        }
    }

    #[test]
    fn e2e_click_track_120_bpm() {
        if skip_if_no_python() {
            return;
        }
        let dir = e2e_dir("click");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("click120.wav");
        write_wav(&wav, &click_track_120());
        let d = analyze(&wav, &dir, None).unwrap();
        assert_eq!(d.src_file, "click120.wav");
        assert!((119..=121).contains(&d.bpm), "bpm={}", d.bpm);
        assert_eq!(d.meter, 4);
        // 8 秒、first_bar≈0.06、小节 2 秒 → floor((8-0.06)/2)=3。
        assert_eq!(d.bars, 3, "first_bar={}", d.first_bar_s);
        assert!(d.confidence >= CONFIDENCE_MIN, "conf={}", d.confidence);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn e2e_white_noise_is_rejected() {
        if skip_if_no_python() {
            return;
        }
        let dir = e2e_dir("noise");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("noise.wav");
        write_wav(&wav, &white_noise(8));
        let err = analyze(&wav, &dir, None).unwrap_err();
        assert!(err.contains("--bpm"), "err: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn e2e_override_uses_given_bpm() {
        if skip_if_no_python() {
            return;
        }
        let dir = e2e_dir("override");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("click120.wav");
        write_wav(&wav, &click_track_120());
        let d = analyze(&wav, &dir, Some(100)).unwrap();
        assert_eq!(d.bpm, 100);
        // 8 秒、first_bar≈0.06、小节 2.4 秒 → floor((8-0.06)/2.4)=3。
        assert_eq!(d.bars, 3, "first_bar={}", d.first_bar_s);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn attach_loudness_measures_and_stores_lufs() {
        // U13：入库时量一次响度并存进草稿；无 ffmpeg 时跳过（CI 与本机都有 ffmpeg）。
        if std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = e2e_dir("loudness");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("sine.wav");
        let samples: Vec<f64> = (0..16000)
            .map(|i| 0.5 * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 16000.0).sin())
            .collect();
        write_wav(&wav, &samples);
        let mut draft = MusicDraft {
            src_file: "sine.wav".to_string(),
            bpm: 120,
            meter: 4,
            first_bar_s: 0.0,
            bars: 1,
            loudness_lufs: None,
            true_peak_db: None,
            confidence: 0.0,
        };
        attach_loudness(&mut draft, &wav);
        let lufs = draft.loudness_lufs.expect("应量出响度");
        assert!((-10.0..-8.0).contains(&lufs), "lufs: {lufs}");
        let tp = draft.true_peak_db.expect("应量出真峰");
        assert!((-7.0..-5.0).contains(&tp), "tp: {tp}");
        // 数字静音：loudnorm 给 -inf，草稿保持 None（不拦入库）。
        let silent = dir.join("silent.wav");
        write_wav(&silent, &vec![0.0f64; 16000]);
        let mut draft2 = MusicDraft {
            src_file: "silent.wav".to_string(),
            bpm: 120,
            meter: 4,
            first_bar_s: 0.0,
            bars: 1,
            loudness_lufs: None,
            true_peak_db: None,
            confidence: 0.0,
        };
        attach_loudness(&mut draft2, &silent);
        assert!(draft2.loudness_lufs.is_none());
        assert!(draft2.true_peak_db.is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}

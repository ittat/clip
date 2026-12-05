//! 阶段 7 档 B：`clip export --mp4` 的端到端测试。
//!
//! 真跑二进制子进程 + 真跑 ffmpeg（现场生成测试媒体）。min_explainer 夹具的
//! 时间线要用的源文件：a.mp4 24 秒、b.mp4 16 秒、旁白 wav 按源窗口长、m1.wav 8 秒。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("clip-render-cli-test-{tag}-{}", std::process::id()))
}

fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for e in std::fs::read_dir(src).unwrap() {
        let e = e.unwrap();
        let t = dst.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), t).unwrap();
        }
    }
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../golden/fixtures/min_explainer")
}

fn fresh_dir(tag: &str) -> PathBuf {
    let dir = tmp_dir(tag);
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&fixture_dir(), &dir);
    dir
}

fn run_clip(args: &[&str]) -> std::process::Output {
    let bin = env!("CARGO_BIN_EXE_clip");
    std::process::Command::new(bin)
        .args(args)
        .env_remove("MAGPIE_API_KEY")
        .env_remove("MIMO_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .output()
        .unwrap()
}

fn run_clip_no_path(args: &[&str]) -> std::process::Output {
    let bin = env!("CARGO_BIN_EXE_clip");
    std::process::Command::new(bin)
        .args(args)
        .env("PATH", "/tmp/clip-render-no-such-path-dir")
        .env_remove("MAGPIE_API_KEY")
        .env_remove("MIMO_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .output()
        .unwrap()
}

fn ffmpeg_available() -> bool {
    std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// 现场生成测试媒体（见文件头注释）。ffmpeg 在但生成失败时直接 panic。
fn gen_media(dir: &Path) {
    assert!(ffmpeg_available(), "本机没有 ffmpeg，跑不了渲染测试");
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
}

fn export_mp4(dir: &Path, extra: &[&str]) -> std::process::Output {
    let mut args = vec!["export", dir.to_str().unwrap(), "--mp4", "--json"];
    args.extend_from_slice(extra);
    run_clip(&args)
}

/// ffprobe 的 duration 字符串（"10.800000"）→ 整数毫秒（工作区禁浮点运算）。
fn parse_duration_ms(s: &str) -> i64 {
    let (secs, frac) = match s.split_once('.') {
        Some((a, b)) => (a, b),
        None => (s, ""),
    };
    let secs: i64 = secs.parse().unwrap();
    let mut frac_ms = frac.to_string();
    while frac_ms.len() < 3 {
        frac_ms.push('0');
    }
    frac_ms.truncate(3);
    let frac: i64 = if frac_ms.is_empty() {
        0
    } else {
        frac_ms.parse().unwrap()
    };
    secs * 1000 + frac
}

/// ffprobe 读产物信息（JSON）。
fn probe(path: &Path) -> serde_json::Value {
    let out = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-show_entries",
            "stream=codec_name,width,height,r_frame_rate",
            "-of",
            "json",
            path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "ffprobe 失败");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn write_placeholders(dir: &Path, state: &str) {
    std::fs::write(
        dir.join("generators.yaml"),
        format!(
            "format: 1\ngenerators: []\nplaceholders:\n  - id: gen:vid.S2.2\n    kind: video\n    state: {state}\n    spec_summary: test\n    package: lib-video\n    progress: [0, 1]\n    est_cost: {{amount: 0, currency: USD, formula: x, confidence: exact}}\n    reason: ''\n    created_by: human\n    fallback: x\n"
        ),
    )
    .unwrap();
}

#[test]
fn export_mp4_renders_film() {
    let dir = fresh_dir("renders-film");
    gen_media(&dir);
    let out = export_mp4(&dir, &[]);
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["status"], "ok");
    assert_eq!(v["duration_cs"], 1080);
    let mp4 = dir.join("build/export.mp4");
    assert!(mp4.is_file(), "{}", mp4.display());
    // 不留暂存；署名清单随成片写出。
    assert!(!dir.join("build/.export.mp4.part").exists());
    assert!(dir.join("build/attribution.txt").is_file());
    let info = probe(&mp4);
    // 时长用整数毫秒比（工作区禁浮点运算）：ffprobe 给 "10.800000" 形字符串。
    let dur_str = info["format"]["duration"].as_str().unwrap();
    let dur_ms = parse_duration_ms(dur_str);
    assert!((dur_ms - 10800).abs() < 40, "时长 {dur_str}");
    let streams = info["streams"].as_array().unwrap();
    let video = streams.iter().find(|s| s["codec_name"] == "h264").unwrap();
    assert_eq!(video["width"], 720);
    assert_eq!(video["height"], 1280);
    assert_eq!(video["r_frame_rate"], "25/1");
    assert!(streams.iter().any(|s| s["codec_name"] == "aac"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_mp4_gate_blocked_exits_1() {
    let dir = fresh_dir("gate-blocked");
    gen_media(&dir);
    write_placeholders(&dir, "library_miss");
    let out = export_mp4(&dir, &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(!dir.join("build/export.mp4").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_mp4_exclude_unresolved_passes_gate() {
    let dir = fresh_dir("gate-pass");
    gen_media(&dir);
    write_placeholders(&dir, "library_miss");
    let out = export_mp4(&dir, &["--exclude-unresolved"]);
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.join("build/export.mp4").is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_mp4_corrupt_source_fails_clean() {
    let dir = fresh_dir("corrupt");
    gen_media(&dir);
    std::fs::write(dir.join("media/a.mp4"), b"not a video").unwrap();
    let out = export_mp4(&dir, &[]);
    assert!(!out.status.success());
    assert_eq!(out.status.code(), Some(3));
    // 失败不留产物、不留暂存。
    assert!(!dir.join("build/export.mp4").exists());
    assert!(!dir.join("build/.export.mp4.part").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_mp4_no_ffmpeg_exits_2() {
    let dir = fresh_dir("no-ffmpeg");
    let out = run_clip_no_path(&["export", dir.to_str().unwrap(), "--mp4", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("ffmpeg"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_mp4_custom_out_clears_stale_default_part() {
    let dir = fresh_dir("custom-out-part");
    gen_media(&dir);
    // 模拟一次被 Ctrl-C 打断的默认路径渲染留下的暂存。
    std::fs::create_dir_all(dir.join("build")).unwrap();
    std::fs::write(dir.join("build/.export.mp4.part"), b"stale").unwrap();
    let custom = dir.join("custom.mp4");
    let out = run_clip(&[
        "export",
        dir.to_str().unwrap(),
        "--mp4",
        "--json",
        "--out",
        custom.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(custom.is_file());
    assert!(!dir.join("build/.export.mp4.part").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

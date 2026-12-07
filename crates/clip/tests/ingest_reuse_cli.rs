//! D118 复用判定端到端测试：分析失败无产出不算「看过」，重跑须重新
//! 分析（自愈）；真有产出条目时照旧复用。真跑二进制子进程，不调网络。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "clip-ingest-reuse-cli-test-{tag}-{}",
        std::process::id()
    ))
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

/// 复制夹具到临时目录（不改黄金夹具本身）；tag 必须唯一，
/// 并行测试同 tag 会互相删目录。
fn fresh_dir(tag: &str) -> PathBuf {
    let dir = tmp_dir(tag);
    let _ = std::fs::remove_dir_all(&dir);
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../golden/fixtures/min_explainer");
    copy_dir(&fixture, &dir);
    dir
}

/// 用 ffmpeg 生成 8 秒咔哒节拍 wav（120 BPM，同 generate_cli 口径：
/// 正弦波过不了配乐置信度门，咔哒声才是正路）。
fn make_click_track(path: &Path) {
    let src = "aevalsrc=0.9*sin(2*PI*1000*t)*exp(-30*mod(t\\,0.5)):duration=8";
    let out = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            src,
            "-t",
            "8",
            path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success() && path.exists(),
        "ffmpeg 生成咔哒音轨失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// python3 的绝对路径。注意不能传裸名字 `python3`：`analyze` 用
/// `Path::exists` 查路径，裸名字查不到（generate_cli 传裸名字时音乐
/// 分析其实一直失败，只是它没断言 music 条目、没暴露）。
fn python3_path() -> String {
    let names: &[&str] = if cfg!(windows) {
        &["python3.exe", "python.exe"]
    } else {
        &["python3", "python"]
    };
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in names {
                let p = dir.join(name);
                if p.exists() {
                    return p.to_string_lossy().into_owned();
                }
            }
        }
    }
    "python3".to_string()
}

/// 音乐分析要 numpy（scripts/music_beats.py）。CI 的 python3 没装
/// numpy 时整测跳过（同 segments ASR 测试、music 端到端测试的既有口径），
/// 不能让环境缺件伪装成产品失败。
fn numpy_available() -> bool {
    std::process::Command::new(python3_path())
        .args(["-c", "import numpy"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn run_ingest(dir: &Path, file: &Path, music_python: &str) -> serde_json::Value {
    let bin = env!("CARGO_BIN_EXE_clip");
    let out = std::process::Command::new(bin)
        .args([
            "ingest",
            dir.to_str().unwrap(),
            file.to_str().unwrap(),
            "--no-vlm",
            "--no-emb",
            "--json",
        ])
        .env_remove("MAGPIE_API_KEY")
        .env_remove("MIMO_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("WHISPER_PYTHON")
        .env("MUSIC_PYTHON", music_python)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "ingest 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap()
}

#[test]
fn failed_music_analysis_is_retried_not_reused() {
    // D118：第一次分析失败（python 不存在）只 warning、music 无条目，
    // 但 sources 哈希已写盘；补好环境重跑同一命令必须重新分析，
    // 不能凭哈希复用跳过（假成功，音乐永远入不了库）。
    if !numpy_available() {
        eprintln!("跳过：python3 无 numpy，音乐分析跑不了");
        return;
    }
    let dir = fresh_dir("ingest-reuse-heal");
    let stage = tmp_dir("ingest-reuse-heal").join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let click = stage.join("click.wav");
    make_click_track(&click);

    let v = run_ingest(&dir, &click, "/nonexistent/clip-test-python");
    assert_eq!(v["music"], 1, "只有夹具 M1，click 未入库：{v}");
    assert_eq!(v["reused"], serde_json::json!([]), "{v}");
    let warnings = v["warnings"].to_string();
    assert!(warnings.contains("未入库"), "应有未入库警告：{v}");
    let idx = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
    assert!(
        idx.contains("media/user_upload/click.wav"),
        "sources/provenance 已写盘（中毒状态）：{idx}"
    );
    assert!(
        !idx.contains("src: media/user_upload/click.wav"),
        "music 表里不应有 click 条目：{idx}"
    );

    // 补好环境重跑：不复用、重新分析，音乐条目出现。
    let v = run_ingest(&dir, &click, &python3_path());
    assert_eq!(v["reused"], serde_json::json!([]), "无产出不得复用：{v}");
    assert_eq!(v["music"], 2, "click 应已入库：{v}");
    let idx = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
    assert!(
        idx.contains("src: media/user_upload/click.wav"),
        "music 表应有 click 条目：{idx}"
    );
}

#[test]
fn music_with_entry_is_reused_without_reanalysis() {
    // D118 反面：真有音乐条目时照旧复用——python 再坏掉也不重跑分析。
    if !numpy_available() {
        eprintln!("跳过：python3 无 numpy，音乐分析跑不了");
        return;
    }
    let dir = fresh_dir("ingest-reuse-hit");
    let stage = tmp_dir("ingest-reuse-hit").join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let click = stage.join("click.wav");
    make_click_track(&click);

    let v = run_ingest(&dir, &click, &python3_path());
    assert_eq!(v["music"], 2, "{v}");
    assert_eq!(v["reused"], serde_json::json!([]), "{v}");

    let v = run_ingest(&dir, &click, "/nonexistent/clip-test-python");
    assert_eq!(
        v["reused"],
        serde_json::json!(["media/user_upload/click.wav"]),
        "有产出应复用：{v}"
    );
    assert_eq!(v["music"], 2, "{v}");
    let warnings = v["warnings"].to_string();
    assert!(
        !warnings.contains("未入库"),
        "复用不应重跑分析、不应有未入库警告：{v}"
    );
}

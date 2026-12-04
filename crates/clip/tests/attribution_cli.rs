//! U16 导出署名清单（D116）的端到端测试：真实 `clip export` 写出
//! `build/export.otio` 的同时写 `build/attribution.txt`，按时间线实际
//! 用到的 src 拼清单（clean 不列、attribution 必列、unknown 标来源不明）。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "clip-attribution-cli-test-{tag}-{}",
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

/// 最小测试库：夹具骨架 + 自定义 provenance 行（风险档各不相同）。
fn write_library(dir: &Path, provenance_rows: &str) {
    let mut index = String::new();
    index.push_str("shots:\n  \"shot:A.1\": {src: media/a.mp4, in: 0s, out: 20s, desc: {景别: 中, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.9}\n  \"shot:A.2\": {src: media/a.mp4, in: 20s, out: 40s, desc: {景别: 近, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.88}\n  \"shot:B.2\": {src: media/b.mp4, in: 3s, out: 5.5s, desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}, focus: 0.8}\n  \"shot:B.3\": {src: media/b.mp4, in: 12s, out: 18s, desc: {景别: 近, 主体: 报表, 动作: 翻页, 环境: 办公室}, focus: 0.92}\nevents:\n  \"ev:B.2.1\": {shot: \"shot:B.2\", at: 4.48s, kind: action_end}\nmusic:\n  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\nmarks: {}\nprovenance:\n");
    index.push_str(provenance_rows);
    std::fs::write(dir.join("media/index.yaml"), index).unwrap();
}

fn prov_row(src: &str, risk: &str, attribution: &str, license: &str, url: &str) -> String {
    format!(
        "  {src}: {{source_url: \"{url}\", source_platform: pixabay, author: Someone, license: {license}, license_url: \"https://example.com/license\", attribution: \"{attribution}\", risk: {risk}, fetched_at: \"2026-12-02T00:00:00+08:00\"}}\n"
    )
}

#[test]
fn export_writes_attribution_txt_next_to_otio() {
    // D116：成片实际用到 a.mp4（clean）、b.mp4（unknown）、m1.wav
    // （attribution，Incompetech 固定署名格式）→ 清单只列后两条。
    let dir = fresh_dir("attr");
    let mut rows = String::new();
    rows.push_str(&prov_row(
        "media/a.mp4",
        "clean",
        "",
        "pixabay",
        "https://pixabay.com/videos/a",
    ));
    rows.push_str(&prov_row(
        "media/b.mp4",
        "unknown",
        "",
        "pixabay",
        "https://pixabay.com/videos/b",
    ));
    rows.push_str(&prov_row(
        "media/m1.wav",
        "attribution",
        "Kevin MacLeod (incompetech.com)",
        "CC-BY 4.0",
        "https://incompetech.com/music/m1",
    ));
    write_library(&dir, &rows);

    let out = run_clip(&["export", dir.to_str().unwrap(), "--json"]);
    assert!(
        out.status.success(),
        "export 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["status"], "ok");
    assert_eq!(v["attribution_count"], 1);
    assert_eq!(v["unknown_count"], 1);
    assert!(dir.join("build/export.otio").exists());
    let text = std::fs::read_to_string(dir.join("build/attribution.txt")).unwrap();
    assert!(!text.contains("media/a.mp4"), "clean 不列：{text}");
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
        text.contains("# 共 2 条（attribution 1 条，来源不明 1 条）"),
        "{text}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn export_with_custom_out_keeps_attribution_beside_otio() {
    // D116：--out 改路径时 attribution.txt 跟 .otio 走（同目录）。
    let dir = fresh_dir("attr-out");
    let mut rows = String::new();
    rows.push_str(&prov_row(
        "media/a.mp4",
        "clean",
        "",
        "pixabay",
        "https://pixabay.com/videos/a",
    ));
    rows.push_str(&prov_row(
        "media/b.mp4",
        "clean",
        "",
        "pixabay",
        "https://pixabay.com/videos/b",
    ));
    rows.push_str(&prov_row(
        "media/m1.wav",
        "attribution",
        "Kevin MacLeod (incompetech.com)",
        "CC-BY 4.0",
        "https://incompetech.com/music/m1",
    ));
    write_library(&dir, &rows);
    let out_path = tmp_dir("attr-out").join("custom.otio");

    let out = run_clip(&[
        "export",
        dir.to_str().unwrap(),
        "--out",
        out_path.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        out.status.success(),
        "export 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out_path.exists());
    let attr_path = tmp_dir("attr-out").join("attribution.txt");
    assert!(attr_path.exists(), "attribution 应跟 .otio 在同目录");
    let text = std::fs::read_to_string(&attr_path).unwrap();
    assert!(text.contains("media/m1.wav"), "{text}");
    assert!(!text.contains("media/a.mp4"), "{text}");
    assert!(
        !dir.join("build/attribution.txt").exists(),
        "不应写默认位置"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("attr-out")).ok();
}

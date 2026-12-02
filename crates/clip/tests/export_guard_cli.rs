//! D27 导出阻塞 hook 的端到端测试：
//!
//! 真跑二进制子进程，不调网络。generators.yaml 手写（`placeholders` 表，
//! 形状照 `gen_ref_cli.rs` 的 `write_generators_yaml`）；content.yaml 不动，
//! 占位卡不接进时间线——拦到的就是还没接进 content.yaml 的未完成工作。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "clip-export-guard-cli-test-{tag}-{}",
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

fn export(dir: &Path, extra: &[&str]) -> std::process::Output {
    let mut args = vec!["export", dir.to_str().unwrap()];
    args.extend_from_slice(extra);
    run_clip(&args)
}

/// 一张占位卡的 YAML 行（generators 表留空，只写 placeholders 表——
/// 出口检查只读这张表，generators 条目不影响 gate）。
fn placeholder_yaml(id: &str, kind: &str, state: &str, summary: &str) -> String {
    format!(
        "  - id: {id}\n    kind: {kind}\n    state: {state}\n    spec_summary: {summary}\n    package: lib-{kind}\n    progress: [0, 1]\n    est_cost: {{amount: 0, currency: USD, formula: 库内命中零 token、零费用, confidence: exact}}\n    reason: ''\n    created_by: human\n    fallback: 继续剪辑其他部分\n"
    )
}

fn write_placeholders(dir: &Path, cards: &[(&str, &str, &str, &str)]) {
    let mut text = String::from("format: 1\ngenerators: []\nplaceholders:\n");
    for (id, kind, state, summary) in cards {
        text.push_str(&placeholder_yaml(id, kind, state, summary));
    }
    std::fs::write(dir.join("generators.yaml"), text).unwrap();
}

fn cleanup(dir: &Path, tag: &str) {
    std::fs::remove_dir_all(dir).ok();
    std::fs::remove_dir_all(tmp_dir(tag)).ok();
}

#[test]
fn export_no_placeholders_succeeds() {
    let dir = fresh_dir("no-placeholders");
    let out = export(&dir, &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.join("build/export.otio").is_file());
    cleanup(&dir, "no-placeholders");
}

#[test]
fn export_library_miss_blocked() {
    let dir = fresh_dir("library-miss");
    write_placeholders(
        &dir,
        &[("gen:img.S2.1", "image", "library_miss", "火星表面行走")],
    );
    let out = export(&dir, &[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    for needle in [
        "gen:img.S2.1",
        "image",
        "library_miss",
        "火星表面行走",
        "继续剪辑其他部分",
        "等生成完",
        "先导出无占位部分",
        "删占位改用其他素材",
    ] {
        assert!(err.contains(needle), "{err}");
    }
    assert!(!dir.join("build/export.otio").exists());
    cleanup(&dir, "library-miss");
}

#[test]
fn export_library_miss_blocked_json() {
    let dir = fresh_dir("library-miss-json");
    write_placeholders(
        &dir,
        &[("gen:img.S2.1", "image", "library_miss", "火星表面行走")],
    );
    let out = export(&dir, &["--json"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("json 模式输出必须是 JSON");
    assert_eq!(v["status"], "export_blocked");
    assert_eq!(v["code"], "unresolved_placeholders");
    assert_eq!(v["unresolved"].as_array().unwrap().len(), 1);
    assert_eq!(v["unresolved"][0]["id"], "gen:img.S2.1");
    assert_eq!(v["unresolved"][0]["kind"], "image");
    assert_eq!(v["unresolved"][0]["state"], "library_miss");
    assert_eq!(v["unresolved"][0]["spec_summary"], "火星表面行走");
    assert_eq!(v["unresolved"][0]["fallback"], "继续剪辑其他部分");
    assert_eq!(v["options"].as_array().unwrap().len(), 3);
    assert!(!dir.join("build/export.otio").exists());
    cleanup(&dir, "library-miss-json");
}

#[test]
fn export_stale_ref_blocked() {
    let dir = fresh_dir("stale-ref");
    write_placeholders(&dir, &[("gen:vid.S2.2", "video", "stale_ref", "海浪")]);
    let out = export(&dir, &[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(err.contains("gen:vid.S2.2"), "{err}");
    assert!(err.contains("stale_ref"), "{err}");
    assert!(err.contains("导出被占位卡阻塞"), "{err}");
    assert!(!dir.join("build/export.otio").exists());
    cleanup(&dir, "stale-ref");
}

#[test]
fn export_generating_waits_not_blocked() {
    let dir = fresh_dir("generating");
    write_placeholders(&dir, &[("gen:vid.S2.2", "video", "generating", "海浪")]);
    let out = export(&dir, &[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(err.contains("正在生成中"), "{err}");
    assert!(err.contains("等生成完"), "{err}");
    assert!(!err.contains("导出被占位卡阻塞"), "{err}");
    assert!(!dir.join("build/export.otio").exists());
    let out = export(&dir, &["--json"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["status"], "export_waiting");
    assert_eq!(v["code"], "generation_in_progress");
    assert_eq!(v["unresolved"][0]["state"], "generating");
    cleanup(&dir, "generating");
}

#[test]
fn export_mixed_placeholders_blocked_not_waiting() {
    let dir = fresh_dir("mixed");
    write_placeholders(
        &dir,
        &[
            ("gen:vid.S2.2", "video", "generating", "海浪"),
            ("gen:img.S2.1", "image", "library_miss", "火星表面行走"),
        ],
    );
    let out = export(&dir, &["--json"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["status"], "export_blocked");
    assert_eq!(v["unresolved"].as_array().unwrap().len(), 2);
    cleanup(&dir, "mixed");
}

#[test]
fn export_exclude_unresolved_flag_passes() {
    let dir = fresh_dir("exclude");
    write_placeholders(
        &dir,
        &[("gen:img.S2.1", "image", "library_miss", "火星表面行走")],
    );
    let out = export(&dir, &["--exclude-unresolved"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.join("build/export.otio").is_file());
    cleanup(&dir, "exclude");
}

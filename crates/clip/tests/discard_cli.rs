//! D101 `clip discard` 的端到端测试：
//!
//! 真跑二进制子进程，不调网络。generators.yaml 手写（一条未锁定、
//! 一条已锁定、一条 superseded，各带占位卡）；验证丢弃改状态、
//! 删占位卡、已锁定拒绝、幂等，以及丢弃后 D27 出口放行。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "clip-discard-cli-test-{tag}-{}",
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

fn discard(dir: &Path, id: &str) -> std::process::Output {
    run_clip(&["discard", dir.to_str().unwrap(), id, "--json"])
}

fn export(dir: &Path) -> std::process::Output {
    run_clip(&["export", dir.to_str().unwrap()])
}

fn write_generators_yaml(dir: &Path) {
    std::fs::write(
        dir.join("generators.yaml"),
        "format: 1\ngenerators:\n  - id: gen:vid.S2.2\n    kind: video\n    status: library_hit\n    candidate: shot:D.1\n    fingerprint: lib-video:0000000000000000\n    package: lib-video\n    slot: S2.b2.visual[0]\n    pick: 1\n    spec: {subject: 海浪}\n    lock_ref: null\n  - id: gen:mus.S2\n    kind: music\n    status: library_hit\n    candidate: M1\n    fingerprint: lib-music:0000000000000000\n    package: lib-music\n    slot: S2\n    pick: 1\n    spec: {mood: 轻快, duration: 30-120}\n    lock_ref: locks/generate.lock.json#gen:mus.S2\n  - id: gen:img.S2.3\n    kind: image\n    status: superseded\n    candidate: img:sea\n    fingerprint: lib-image:0000000000000000\n    package: lib-image\n    slot: S2.b3.visual[0]\n    pick: 1\n    spec: {subject: 海}\n    lock_ref: null\nplaceholders:\n  - id: gen:vid.S2.2\n    kind: video\n    state: generating\n    spec_summary: 海浪\n    package: lib-video\n    progress: [0, 1]\n    est_cost: {amount: 0, currency: USD, formula: 库内命中零 token、零费用, confidence: exact}\n    reason: ''\n    created_by: human\n    fallback: 继续剪辑其他部分\n  - id: gen:mus.S2\n    kind: music\n    state: generating\n    spec_summary: 轻快配乐\n    package: lib-music\n    progress: [0, 1]\n    est_cost: {amount: 0, currency: USD, formula: 库内命中零 token、零费用, confidence: exact}\n    reason: ''\n    created_by: human\n    fallback: 继续剪辑其他部分\n",
    )
    .unwrap();
}

fn generators_text(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("generators.yaml")).unwrap()
}

fn cleanup(dir: &Path, tag: &str) {
    std::fs::remove_dir_all(dir).ok();
    std::fs::remove_dir_all(tmp_dir(tag)).ok();
}

#[test]
fn discard_unlocked_removes_placeholder_and_unblocks_export() {
    let dir = fresh_dir("unlocked");
    write_generators_yaml(&dir);
    // 丢弃前：占位卡拦住导出（退出 1）。
    let out = export(&dir);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(!dir.join("build/export.otio").exists());

    let out = discard(&dir, "gen:vid.S2.2");
    assert!(out.status.success(), "{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("discard 应输出 JSON");
    assert_eq!(v["status"], "discarded");
    let text = generators_text(&dir);
    assert!(text.contains("status: discarded"), "{text}");
    assert!(
        !text.contains("gen:vid.S2.2\n    kind: video\n    state:"),
        "{text}"
    );
    // 另一条的占位卡还在，导出仍被拦（只剩音乐那张）。
    let out = export(&dir);
    assert_eq!(out.status.code(), Some(1), "{out:?}");

    // 把剩下那张也丢弃（已锁定那条不能丢——先不断言，见 locked 测试）；
    // 这里只验证：丢弃 superseded 条目成功。
    let out = discard(&dir, "gen:img.S2.3");
    assert!(out.status.success(), "{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["status"], "discarded");
    cleanup(&dir, "unlocked");
}

#[test]
fn discard_locked_is_refused_exit_1_and_file_unchanged() {
    let dir = fresh_dir("locked");
    write_generators_yaml(&dir);
    let before = generators_text(&dir);
    let out = discard(&dir, "gen:mus.S2");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["status"], "refused");
    assert!(v["reason"].as_str().unwrap().contains("已锁定"), "{v}");
    assert_eq!(generators_text(&dir), before, "拒绝时文件不得改动");
    cleanup(&dir, "locked");
}

#[test]
fn discard_twice_is_idempotent() {
    let dir = fresh_dir("twice");
    write_generators_yaml(&dir);
    let out = discard(&dir, "gen:vid.S2.2");
    assert!(out.status.success(), "{out:?}");
    let after_first = generators_text(&dir);
    let out = discard(&dir, "gen:vid.S2.2");
    assert!(out.status.success(), "{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["status"], "already_discarded");
    assert_eq!(generators_text(&dir), after_first, "幂等：第二次不写盘");
    cleanup(&dir, "twice");
}

#[test]
fn discard_missing_entry_exits_2() {
    let dir = fresh_dir("missing");
    write_generators_yaml(&dir);
    let out = discard(&dir, "gen:vid.S9.9");
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    cleanup(&dir, "missing");
}

#[test]
fn discard_last_placeholder_unblocks_export() {
    // 只有一张未锁定占位卡：丢弃后导出放行（D27 出口只认 placeholders 表）。
    let dir = fresh_dir("unblock");
    std::fs::write(
        dir.join("generators.yaml"),
        "format: 1\ngenerators:\n  - id: gen:vid.S2.2\n    kind: video\n    status: library_miss\n    candidate: ''\n    fingerprint: lib-video:0000000000000000\n    package: lib-video\n    slot: S2.b2.visual[0]\n    pick: 1\n    spec: {subject: 海浪}\n    lock_ref: null\nplaceholders:\n  - id: gen:vid.S2.2\n    kind: video\n    state: library_miss\n    spec_summary: 海浪\n    package: lib-video\n    progress: [0, 1]\n    est_cost: {amount: 0, currency: USD, formula: 库内命中零 token、零费用, confidence: exact}\n    reason: ''\n    created_by: human\n    fallback: 继续剪辑其他部分\n",
    )
    .unwrap();
    let out = export(&dir);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let out = discard(&dir, "gen:vid.S2.2");
    assert!(out.status.success(), "{out:?}");
    let out = export(&dir);
    assert!(out.status.success(), "{out:?}");
    assert!(dir.join("build/export.otio").is_file());
    cleanup(&dir, "unblock");
}

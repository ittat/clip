//! D99 `Op::Swap` 在 gen / 图片槽位上的守卫：
//!
//! 真跑二进制子进程，不调网络。库复用 `gen_ref_cli.rs` 的同款最小库
//! （9 镜头 + 3 配乐 + 3 张图，provenance 全 clean）；
//! gen 槽位用 `gen_ref_cli.rs` 同款流程造出来（手写 generators.yaml +
//! content.yaml 改写成 `{gen:}` + execute 锁定），图片槽位直接改写
//! content.yaml；对照组是普通 shot 槽位。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("clip-swap-cli-test-{tag}-{}", std::process::id()))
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

/// 最小测试库：与 `gen_ref_cli.rs` 的 `write_test_library` 同款。
fn write_test_library(dir: &Path) {
    std::fs::write(
        dir.join("media/index.yaml"),
        "shots:\n  \"shot:A.1\": {src: media/a.mp4, in: 0s, out: 20s, desc: {景别: 中, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.9}\n  \"shot:A.2\": {src: media/a.mp4, in: 20s, out: 40s, desc: {景别: 近, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.88}\n  \"shot:B.2\": {src: media/b.mp4, in: 3s, out: 5.5s, desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}, focus: 0.8}\n  \"shot:B.3\": {src: media/b.mp4, in: 12s, out: 18s, desc: {景别: 近, 主体: 报表, 动作: 翻页, 环境: 办公室}, focus: 0.92}\n  \"shot:C.1\": {src: media/c.mp4, in: 0s, out: 5s, desc: {景别: 远, 主体: 废弃工厂, 动作: 静止, 环境: 荒野}}\n  \"shot:C.2\": {src: media/c.mp4, in: 5s, out: 10s, desc: {景别: 全, 主体: 城市, 动作: 俯瞰, 环境: 夜景}}\n  \"shot:C.3\": {src: media/c.mp4, in: 10s, out: 15s, desc: {景别: 近, 主体: 咖啡, 动作: 冒热气, 环境: 桌面}}\n  \"shot:D.1\": {src: media/d.mp4, in: 0s, out: 6s, desc: {景别: 远, 主体: 海浪, 动作: 拍打, 环境: 海岸}}\n  \"shot:D.2\": {src: media/d.mp4, in: 6s, out: 12s, desc: {景别: 全, 主体: 街道, 动作: 车流, 环境: 白天}}\nevents:\n  \"ev:B.2.1\": {shot: \"shot:B.2\", at: 4.48s, kind: action_end}\nmusic:\n  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\n  M2: {src: media/m2.wav, bpm: 100, meter: 4, first_bar: 0s, bars: 24}\n  M3: {src: media/m3.wav, bpm: 90, meter: 4, first_bar: 0s, bars: 8}\nmarks: {}\nprovenance:\n  media/a.mp4: {source_url: \"https://pixabay.com/videos/a\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/b.mp4: {source_url: \"https://pixabay.com/videos/b\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/c.mp4: {source_url: \"https://pixabay.com/videos/c\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/d.mp4: {source_url: \"https://pixabay.com/videos/d\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m1.wav: {source_url: \"https://pixabay.com/music/m1\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/music/m1\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m2.wav: {source_url: \"https://pixabay.com/music/m2\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m3.wav: {source_url: \"https://pixabay.com/music/m3\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/factory.jpg: {source_url: \"https://pixabay.com/photos/factory\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/sea.jpg: {source_url: \"https://pixabay.com/photos/sea\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/street.jpg: {source_url: \"https://pixabay.com/photos/street\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("media/images.yaml"),
        "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    w: 1920\n    h: 1080\n    authorized: true\n  \"img:sea\":\n    src: media/pixabay/sea.jpg\n    desc: {景别: 远, 主体: 海浪, 动作: 拍打, 环境: 海岸}\n    w: 1920\n    h: 1080\n    authorized: true\n  \"img:street\":\n    src: media/pixabay/street.jpg\n    desc: {景别: 全, 主体: 街道, 动作: 车流, 环境: 白天}\n    w: 1920\n    h: 1080\n    authorized: true\n",
    )
    .unwrap();
}

fn write_generators_yaml(dir: &Path) {
    std::fs::write(
        dir.join("generators.yaml"),
        "format: 1\ngenerators:\n  - id: gen:vid.S2.2\n    kind: video\n    status: library_hit\n    candidate: shot:D.1\n    fingerprint: lib-video:0000000000000000\n    package: lib-video\n    slot: S2.b2.visual[0]\n    pick: 1\n    spec: {subject: 海浪}\n    lock_ref: null\nplaceholders:\n  - id: gen:vid.S2.2\n    kind: video\n    state: generating\n    spec_summary: 海浪\n    package: lib-video\n    progress: [0, 1]\n    est_cost: {amount: 0, currency: USD, formula: 库内命中零 token、零费用, confidence: exact}\n    reason: ''\n    created_by: human\n    fallback: 继续剪辑其他部分\n",
    )
    .unwrap();
}

fn rewrite_content_to_gen_ref(dir: &Path) {
    let path = dir.join("content.yaml");
    let text = std::fs::read_to_string(&path).unwrap();
    let text = text.replace(
        "{shot: \"shot:B.3\", role: b-roll, fit: fill}",
        "{gen: \"gen:vid.S2.2\", role: b-roll, fit: fill}",
    );
    std::fs::write(&path, text).unwrap();
}

fn rewrite_content_to_image(dir: &Path) {
    let path = dir.join("content.yaml");
    let text = std::fs::read_to_string(&path).unwrap();
    let text = text.replace(
        "{shot: \"shot:B.3\", role: b-roll, fit: fill}",
        "{image: img:sea, role: b-roll, fit: fill}",
    );
    std::fs::write(&path, text).unwrap();
}

fn execute(dir: &Path) -> std::process::Output {
    run_clip(&["execute", dir.to_str().unwrap()])
}

fn propose_swap(dir: &Path, tag: &str) -> std::process::Output {
    let ops_file = tmp_dir(tag).join("ops.json");
    std::fs::create_dir_all(tmp_dir(tag)).unwrap();
    std::fs::write(
        &ops_file,
        serde_json::to_string(&[serde_json::json!({
            "op": "swap",
            "target": "S2.b2.visual[0]",
            "shot": "shot:D.1",
        })])
        .unwrap(),
    )
    .unwrap();
    run_clip(&[
        "propose",
        dir.to_str().unwrap(),
        "--ops",
        ops_file.to_str().unwrap(),
        "--json",
    ])
}

fn cleanup(dir: &Path, tag: &str) {
    std::fs::remove_dir_all(dir).ok();
    std::fs::remove_dir_all(tmp_dir(tag)).ok();
}

#[test]
fn swap_on_gen_slot_is_rejected() {
    let dir = fresh_dir("gen");
    write_test_library(&dir);
    write_generators_yaml(&dir);
    rewrite_content_to_gen_ref(&dir);
    let out = execute(&dir);
    assert!(out.status.success(), "{out:?}");
    let out = propose_swap(&dir, "gen");
    assert!(!out.status.success(), "gen 槽位 Swap 应被拒绝：{out:?}");
    // --json 时拒绝信息走 stdout 的 JSON（reject_exit 的 print_value）。
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let msg = v["message"].as_str().unwrap_or("");
    assert!(msg.contains("gen 槽位"), "{v}");
    assert!(
        v["fix"].as_str().unwrap_or("").contains("clip discard"),
        "{v}"
    );
    // content.yaml 未被改动（拒绝发生在 propose 试改阶段，不写盘）。
    let text = std::fs::read_to_string(dir.join("content.yaml")).unwrap();
    assert!(text.contains("{gen: \"gen:vid.S2.2\""), "{text}");
    cleanup(&dir, "gen");
}

#[test]
fn swap_on_image_slot_is_rejected() {
    let dir = fresh_dir("image");
    write_test_library(&dir);
    rewrite_content_to_image(&dir);
    let out = propose_swap(&dir, "image");
    assert!(!out.status.success(), "图片槽位 Swap 应被拒绝：{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let msg = v["message"].as_str().unwrap_or("");
    assert!(msg.contains("图片槽位"), "{v}");
    let text = std::fs::read_to_string(dir.join("content.yaml")).unwrap();
    assert!(text.contains("{image: img:sea"), "{text}");
    cleanup(&dir, "image");
}

#[test]
fn swap_on_shot_slot_still_works() {
    let dir = fresh_dir("shot");
    write_test_library(&dir);
    let out = propose_swap(&dir, "shot");
    assert!(out.status.success(), "shot 槽位 Swap 应通过：{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["status"], "proposed");
    cleanup(&dir, "shot");
}

//! `clip execute` → `clip compile` 的端到端接线（U4）：
//!
//! 真跑二进制子进程，不调网络。generators.yaml 手写（propose/commit 的行为
//! 已由 `generate_cli.rs`/`execute_cli.rs` 覆盖，这里只测 execute 造锁、
//! compile 消费 `{gen:}` 引用这一段）；库复用 `execute_cli.rs` 的
//! `write_test_library` 同款最小库（9 镜头 + 3 配乐 + 3 张图，provenance 全 clean）。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "clip-gen-ref-cli-test-{tag}-{}",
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

/// 最小测试库：与 `execute_cli.rs` 的 `write_test_library` 同款
/// （9 镜头 + 3 配乐 + 3 张图，provenance 全 clean）。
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

fn compile(dir: &Path) -> std::process::Output {
    run_clip(&["compile", dir.to_str().unwrap()])
}

fn execute(dir: &Path) -> std::process::Output {
    run_clip(&["execute", dir.to_str().unwrap()])
}

/// 两条待锁定项（手写 generators.yaml，lock_ref 全为 null）：
/// gen:vid.S2.2 → shot:D.1（S2.b2 visual[0]），gen:mus.S2 → M1（两处 music）。
fn write_generators_yaml(dir: &Path) {
    std::fs::write(
        dir.join("generators.yaml"),
        "format: 1\ngenerators:\n  - id: gen:vid.S2.2\n    kind: video\n    status: library_hit\n    candidate: shot:D.1\n    fingerprint: lib-video:0000000000000000\n    package: lib-video\n    slot: S2.b2.visual[0]\n    pick: 1\n    spec: {subject: 海浪}\n    lock_ref: null\n  - id: gen:mus.S2\n    kind: music\n    status: library_hit\n    candidate: M1\n    fingerprint: lib-music:0000000000000000\n    package: lib-music\n    slot: S2\n    pick: 1\n    spec: {mood: 轻快, duration: 30-120}\n    lock_ref: null\nplaceholders:\n  - id: gen:vid.S2.2\n    kind: video\n    state: generating\n    spec_summary: 海浪\n    package: lib-video\n    progress: [0, 1]\n    est_cost: {amount: 0, currency: USD, formula: 库内命中零 token、零费用, confidence: exact}\n    reason: ''\n    created_by: human\n    fallback: 继续剪辑其他部分\n  - id: gen:mus.S2\n    kind: music\n    state: generating\n    spec_summary: 轻快配乐\n    package: lib-music\n    progress: [0, 1]\n    est_cost: {amount: 0, currency: USD, formula: 库内命中零 token、零费用, confidence: exact}\n    reason: ''\n    created_by: human\n    fallback: 继续剪辑其他部分\n",
    )
    .unwrap();
}

/// content.yaml：S2.b2 visual[0] 与两处 music 改写成 `{gen:}` 引用。
fn rewrite_content_to_gen_refs(dir: &Path) {
    let path = dir.join("content.yaml");
    let text = std::fs::read_to_string(&path).unwrap();
    let text = text
        .replace(
            "{shot: \"shot:B.3\", role: b-roll, fit: fill}",
            "{gen: \"gen:vid.S2.2\", role: b-roll, fit: fill}",
        )
        .replace(
            "music: {cue: M1, fit: bars}",
            "music: {gen: \"gen:mus.S2\", fit: bars}",
        );
    std::fs::write(&path, text).unwrap();
}

/// 对照组 content.yaml：与 gen 组同一批素材，但直接写 shot/cue。
fn rewrite_content_to_direct_refs(dir: &Path) {
    let path = dir.join("content.yaml");
    let text = std::fs::read_to_string(&path).unwrap();
    let text = text.replace(
        "{shot: \"shot:B.3\", role: b-roll, fit: fill}",
        "{shot: \"shot:D.1\", role: b-roll, fit: fill}",
    );
    std::fs::write(&path, text).unwrap();
}

#[test]
fn gen_refs_execute_then_compile_same_as_direct() {
    let dir = fresh_dir("e2e");
    write_test_library(&dir);
    write_generators_yaml(&dir);
    rewrite_content_to_gen_refs(&dir);

    // 未锁定就编译：拒绝并报清（去跑 clip execute），退出码 2（格式错误）。
    let out = compile(&dir);
    assert_eq!(out.status.code(), Some(2), "未锁定应退出 2：{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("gen:vid.S2.2"), "{stderr}");
    assert!(stderr.contains("还没锁定"), "{stderr}");
    assert!(stderr.contains("clip execute"), "{stderr}");

    // execute 锁定两条（它只读库，不消费 content.yaml 的 gen 引用，不死锁）。
    let out = execute(&dir);
    assert!(
        out.status.success(),
        "execute 应退出 0：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("gen:vid.S2.2 locked"), "{stdout}");
    assert!(stdout.contains("gen:mus.S2 locked"), "{stdout}");
    let lock: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("locks/generate.lock.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(lock["entries"]["gen:vid.S2.2"]["entry_ref"], "shot:D.1");
    assert_eq!(lock["entries"]["gen:mus.S2"]["entry_ref"], "M1");

    // 锁定后编译通过；时间线与报告与直接写 shot/cue 的对照组逐字节相同。
    let out = compile(&dir);
    assert!(
        out.status.success(),
        "锁定后编译应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let timeline = std::fs::read(dir.join("build/timeline.json")).unwrap();
    let report = std::fs::read(dir.join("build/solve_report.json")).unwrap();
    assert!(
        !String::from_utf8_lossy(&timeline).contains("gen:"),
        "时间线里不应有 gen: 引用"
    );

    let control = fresh_dir("e2e-control");
    write_test_library(&control);
    rewrite_content_to_direct_refs(&control);
    let out = compile(&control);
    assert!(
        out.status.success(),
        "对照组编译应成功：stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read(control.join("build/timeline.json")).unwrap(),
        timeline,
        "时间线须与直接写 shot/cue 的对照组逐字节相同"
    );
    assert_eq!(
        std::fs::read(control.join("build/solve_report.json")).unwrap(),
        report,
        "报告须与直接写 shot/cue 的对照组逐字节相同"
    );

    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&control).ok();
    std::fs::remove_dir_all(tmp_dir("e2e")).ok();
    std::fs::remove_dir_all(tmp_dir("e2e-control")).ok();
}

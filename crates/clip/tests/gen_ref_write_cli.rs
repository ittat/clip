//! `clip execute` 写 `{gen:}` 引用（D88 写侧）的端到端测试：真跑二进制子进程，
//! 去掉密钥，不调网络。
//!
//! 测试库复用 `generate_cli.rs` 的 `write_test_library` 同款最小库
//! （9 镜头 + 3 配乐 + 3 张图，provenance 全 clean）。
//! 走完整流程 Generate（propose + commit）→ execute → compile，
//! 不手写 generators.yaml、不手写 content.yaml 引用。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "clip-gen-ref-write-cli-test-{tag}-{}",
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

/// 最小测试库：与 `generate_cli.rs` 的 `write_test_library` 同款
/// （9 镜头 + 3 配乐 + 3 张图，provenance 全 clean）。
fn write_test_library(dir: &Path) {
    std::fs::write(
        dir.join("media/index.yaml"),
        "shots:\n  \"shot:A.1\": {src: media/a.mp4, in: 0s, out: 20s, desc: {景别: 中, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.9}\n  \"shot:A.2\": {src: media/a.mp4, in: 20s, out: 40s, desc: {景别: 近, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.88}\n  \"shot:B.2\": {src: media/b.mp4, in: 3s, out: 5.5s, desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}, focus: 0.8}\n  \"shot:B.3\": {src: media/b.mp4, in: 12s, out: 18s, desc: {景别: 近, 主体: 报表, 动作: 翻页, 环境: 办公室}, focus: 0.92}\n  \"shot:C.1\": {src: media/c.mp4, in: 0s, out: 5s, desc: {景别: 远, 主体: 废弃工厂, 动作: 静止, 环境: 荒野}}\n  \"shot:C.2\": {src: media/c.mp4, in: 5s, out: 10s, desc: {景别: 全, 主体: 城市, 动作: 俯瞰, 环境: 夜景}}\n  \"shot:C.3\": {src: media/c.mp4, in: 10s, out: 15s, desc: {景别: 近, 主体: 咖啡, 动作: 冒热气, 环境: 桌面}}\n  \"shot:D.1\": {src: media/d.mp4, in: 0s, out: 6s, desc: {景别: 远, 主体: 海浪, 动作: 拍打, 环境: 海岸}}\n  \"shot:D.2\": {src: media/d.mp4, in: 6s, out: 12s, desc: {景别: 全, 主体: 街道, 动作: 车流, 环境: 白天}}\nevents:\n  \"ev:B.2.1\": {shot: \"shot:B.2\", at: 4.48s, kind: action_end}\nmusic:\n  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\n  M2: {src: media/m2.wav, bpm: 100, meter: 4, first_bar: 0s, bars: 24}\n  M3: {src: media/m3.wav, bpm: 90, meter: 4, first_bar: 0s, bars: 8}\nmarks: {}\nprovenance:\n  media/a.mp4: {source_url: \"https://pixabay.com/videos/a\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/b.mp4: {source_url: \"https://pixabay.com/videos/b\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/c.mp4: {source_url: \"https://pixabay.com/videos/c\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/d.mp4: {source_url: \"https://pixabay.com/videos/d\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m1.wav: {source_url: \"https://pixabay.com/music/m1\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m2.wav: {source_url: \"https://pixabay.com/music/m2\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/factory.jpg: {source_url: \"https://pixabay.com/photos/factory\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/sea.jpg: {source_url: \"https://pixabay.com/photos/sea\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/street.jpg: {source_url: \"https://pixabay.com/photos/street\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n",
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

fn gen_op(kind: &str, spec: serde_json::Value, slot: &str) -> serde_json::Value {
    serde_json::json!({"op": "generate", "kind": kind, "spec": spec, "slot": slot})
}

fn propose(dir: &Path, tag: &str, ops: &[serde_json::Value]) -> serde_json::Value {
    let ops_file = tmp_dir(tag).join("ops.json");
    std::fs::create_dir_all(tmp_dir(tag)).unwrap();
    std::fs::write(&ops_file, serde_json::to_string(ops).unwrap()).unwrap();
    let out = run_clip(&[
        "propose",
        dir.to_str().unwrap(),
        "--ops",
        ops_file.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        out.status.success(),
        "propose 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap()
}

fn commit(dir: &Path, id: &str) -> serde_json::Value {
    let out = run_clip(&["commit", dir.to_str().unwrap(), id, "--json"]);
    assert!(
        out.status.success(),
        "commit 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap()
}

/// Generate（propose + commit）一条，返回 gen id。
fn generate_one(dir: &Path, tag: &str, kind: &str, spec: serde_json::Value, slot: &str) -> String {
    let p = propose(dir, tag, &[gen_op(kind, spec, slot)]);
    assert_eq!(p["status"], "proposed", "{p}");
    let id = p["id"].as_str().unwrap().to_string();
    let c = commit(dir, &id);
    assert_eq!(c["status"], "applied", "{c}");
    let gens = generators(dir);
    // 本次新写的条目：slot 相同的最后一条。
    let found: Vec<&serde_json::Value> = gens["generators"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["slot"] == slot)
        .collect();
    found
        .last()
        .unwrap_or_else(|| panic!("generators.yaml 里找不到 slot {slot} 的条目：{gens}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn execute(dir: &Path, extra: &[&str]) -> std::process::Output {
    let mut args = vec!["execute", dir.to_str().unwrap()];
    args.extend_from_slice(extra);
    run_clip(&args)
}

fn execute_ok(dir: &Path, extra: &[&str]) -> String {
    let out = execute(dir, extra);
    assert!(
        out.status.success(),
        "execute 应退出 0：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn compile_ok(dir: &Path) {
    let out = run_clip(&["compile", dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "compile 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn freeze_ok(dir: &Path, section: &str) {
    let out = run_clip(&["freeze", dir.to_str().unwrap(), section]);
    assert!(
        out.status.success(),
        "freeze 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn generators(dir: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(dir.join("generators.yaml")).unwrap();
    serde_yaml_ng::from_str(&text).unwrap()
}

fn gen_entry<'a>(gens: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    gens["generators"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == id)
        .unwrap_or_else(|| panic!("generators.yaml 里找不到 {id}：{gens}"))
}

fn placeholder<'a>(gens: &'a serde_json::Value, id: &str) -> Option<&'a serde_json::Value> {
    gens["placeholders"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
}

fn content(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("content.yaml")).unwrap()
}

#[test]
fn generate_keeps_old_shot_execute_writes_ref_then_compiles() {
    let dir = fresh_dir("video-ref");
    write_test_library(&dir);
    let gen_id = generate_one(
        &dir,
        "video-ref",
        "video",
        serde_json::json!({"subject": "海浪"}),
        "S2.b2.visual[0]",
    );
    assert_eq!(gen_id, "gen:vid.S2.2");
    // D88 的关键性质：Generate 之后、execute 之前，content.yaml 仍是旧 shot，
    // 工程完全可用（编译通过），引用一个字都没写。
    let before = content(&dir);
    assert!(
        before.contains("{shot: \"shot:B.3\", role: b-roll, fit: fill}"),
        "{before}"
    );
    assert!(!before.contains("gen:vid"), "{before}");
    compile_ok(&dir);

    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:vid.S2.2 locked"), "{out}");
    assert!(out.contains("引用已写入 S2.b2.visual[0]"), "{out}");
    let after = content(&dir);
    assert!(
        after.contains("{gen: \"gen:vid.S2.2\", role: b-roll, fit: fill}"),
        "{after}"
    );
    assert!(!after.contains("shot:B.3"), "{after}");
    // 旧 shot 记进条目 replaced。
    let gens = generators(&dir);
    assert_eq!(
        gen_entry(&gens, "gen:vid.S2.2")["replaced"]["S2.b2.visual[0]"],
        "shot:B.3",
        "{gens}"
    );
    // 锁定后编译通过；时间线与直接写 shot:D.1 的对照组逐字节相同。
    compile_ok(&dir);
    let timeline = std::fs::read(dir.join("build/timeline.json")).unwrap();
    assert!(
        !String::from_utf8_lossy(&timeline).contains("gen:"),
        "时间线里不应有 gen: 引用"
    );

    let control = fresh_dir("video-ref-control");
    write_test_library(&control);
    let text = std::fs::read_to_string(control.join("content.yaml")).unwrap();
    std::fs::write(
        control.join("content.yaml"),
        text.replace(
            "{shot: \"shot:B.3\", role: b-roll, fit: fill}",
            "{shot: \"shot:D.1\", role: b-roll, fit: fill}",
        ),
    )
    .unwrap();
    compile_ok(&control);
    assert_eq!(
        std::fs::read(control.join("build/timeline.json")).unwrap(),
        timeline,
        "时间线须与直接写 shot:D.1 的对照组逐字节相同"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&control).ok();
    std::fs::remove_dir_all(tmp_dir("video-ref")).ok();
    std::fs::remove_dir_all(tmp_dir("video-ref-control")).ok();
}

#[test]
fn music_execute_writes_ref_into_all_section_beats() {
    let dir = fresh_dir("music-ref");
    write_test_library(&dir);
    let gen_id = generate_one(
        &dir,
        "music-ref",
        "music",
        serde_json::json!({"mood": "轻快", "duration": "30-120"}),
        "S2",
    );
    assert_eq!(gen_id, "gen:mus.S2");
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:mus.S2 locked"), "{out}");
    assert!(out.contains("引用已写入 S2"), "{out}");
    let after = content(&dir);
    // 两处 music 都写成 gen 引用，fit 不动。
    assert_eq!(
        after
            .matches("music: {gen: \"gen:mus.S2\", fit: bars}")
            .count(),
        2,
        "{after}"
    );
    assert!(!after.contains("cue: M1"), "{after}");
    let gens = generators(&dir);
    let replaced = &gen_entry(&gens, "gen:mus.S2")["replaced"];
    assert_eq!(replaced["S2.b1"], "M1", "{gens}");
    assert_eq!(replaced["S2.b2"], "M1", "{gens}");
    // 解析到 M1，与夹具原样编译的时间线逐字节相同。
    compile_ok(&dir);
    let timeline = std::fs::read(dir.join("build/timeline.json")).unwrap();
    let control = fresh_dir("music-ref-control");
    write_test_library(&control);
    compile_ok(&control);
    assert_eq!(
        std::fs::read(control.join("build/timeline.json")).unwrap(),
        timeline,
        "时间线须与直接写 cue M1 的对照组逐字节相同"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&control).ok();
    std::fs::remove_dir_all(tmp_dir("music-ref")).ok();
    std::fs::remove_dir_all(tmp_dir("music-ref-control")).ok();
}

#[test]
fn repeat_generate_hit_supersedes_unlocked_entry() {
    let dir = fresh_dir("repeat-hit");
    write_test_library(&dir);
    let first = generate_one(
        &dir,
        "repeat-hit",
        "video",
        serde_json::json!({"subject": "海浪"}),
        "S2.b2.visual[0]",
    );
    assert_eq!(first, "gen:vid.S2.2");
    // 同一槽位再 Generate 一次（同样命中）：旧条目被取代。
    let second = generate_one(
        &dir,
        "repeat-hit-2",
        "video",
        serde_json::json!({"subject": "海浪"}),
        "S2.b2.visual[0]",
    );
    assert_eq!(second, "gen:vid.S2.2.2");
    let gens = generators(&dir);
    assert_eq!(
        gen_entry(&gens, "gen:vid.S2.2")["status"],
        "superseded",
        "{gens}"
    );
    assert_eq!(
        gen_entry(&gens, "gen:vid.S2.2.2")["status"],
        "library_hit",
        "{gens}"
    );
    assert!(placeholder(&gens, "gen:vid.S2.2").is_none(), "{gens}");
    assert!(placeholder(&gens, "gen:vid.S2.2.2").is_some(), "{gens}");
    // 执行新条目：引用指向新 gen id；旧条目是历史，不再可执行。
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:vid.S2.2.2 locked"), "{out}");
    assert!(out.contains("引用已写入 S2.b2.visual[0]"), "{out}");
    assert!(
        content(&dir).contains("{gen: \"gen:vid.S2.2.2\", role: b-roll, fit: fill}"),
        "{}",
        content(&dir)
    );
    compile_ok(&dir);
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("repeat-hit")).ok();
    std::fs::remove_dir_all(tmp_dir("repeat-hit-2")).ok();
}

#[test]
fn repeat_generate_miss_does_not_supersede_hit() {
    let dir = fresh_dir("repeat-miss");
    write_test_library(&dir);
    let first = generate_one(
        &dir,
        "repeat-miss",
        "video",
        serde_json::json!({"subject": "海浪"}),
        "S2.b2.visual[0]",
    );
    assert_eq!(first, "gen:vid.S2.2");
    // 同一槽位再 Generate 一次（未命中）：旧 hit 不动。
    let second = generate_one(
        &dir,
        "repeat-miss-2",
        "video",
        serde_json::json!({"subject": "火星表面行走"}),
        "S2.b2.visual[0]",
    );
    assert_eq!(second, "gen:vid.S2.2.2");
    let gens = generators(&dir);
    assert_eq!(
        gen_entry(&gens, "gen:vid.S2.2")["status"],
        "library_hit",
        "{gens}"
    );
    assert_eq!(
        gen_entry(&gens, "gen:vid.S2.2.2")["status"],
        "library_miss",
        "{gens}"
    );
    assert!(placeholder(&gens, "gen:vid.S2.2").is_some(), "{gens}");
    assert!(placeholder(&gens, "gen:vid.S2.2.2").is_some(), "{gens}");
    // 执行旧 hit 仍可锁定，引用指向旧 gen id。
    let out = execute_ok(&dir, &["--id", "gen:vid.S2.2"]);
    assert!(out.contains("gen:vid.S2.2 locked"), "{out}");
    assert!(out.contains("引用已写入 S2.b2.visual[0]"), "{out}");
    compile_ok(&dir);
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("repeat-miss")).ok();
    std::fs::remove_dir_all(tmp_dir("repeat-miss-2")).ok();
}

#[test]
fn frozen_section_visual_execute_skips_whole_lock() {
    let dir = fresh_dir("frozen-video");
    write_test_library(&dir);
    generate_one(
        &dir,
        "frozen-video",
        "video",
        serde_json::json!({"subject": "海浪"}),
        "S2.b2.visual[0]",
    );
    freeze_ok(&dir, "S2");
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:vid.S2.2 skipped"), "{out}");
    assert!(out.contains("已冻结"), "{out}");
    // 锁没写、占位卡还在、content.yaml 一字未动。
    assert!(!dir.join("locks/generate.lock.json").exists());
    let gens = generators(&dir);
    assert!(placeholder(&gens, "gen:vid.S2.2").is_some(), "{gens}");
    assert_eq!(
        gen_entry(&gens, "gen:vid.S2.2")["lock_ref"],
        serde_json::Value::Null
    );
    assert!(content(&dir).contains("{shot: \"shot:B.3\", role: b-roll, fit: fill}"));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("frozen-video")).ok();
}

#[test]
fn frozen_section_music_execute_still_writes_ref() {
    let dir = fresh_dir("frozen-music");
    write_test_library(&dir);
    generate_one(
        &dir,
        "frozen-music",
        "music",
        serde_json::json!({"mood": "轻快", "duration": "30-120"}),
        "S2",
    );
    freeze_ok(&dir, "S2");
    // 音乐不冻结（D87/D-10）：冻结段里的 music 引用照常写、改动即生效。
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:mus.S2 locked"), "{out}");
    assert!(out.contains("引用已写入 S2"), "{out}");
    assert_eq!(
        content(&dir)
            .matches("music: {gen: \"gen:mus.S2\", fit: bars}")
            .count(),
        2,
        "{}",
        content(&dir)
    );
    compile_ok(&dir);
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("frozen-music")).ok();
}

#[test]
fn image_execute_locks_and_writes_ref() {
    let dir = fresh_dir("image-ref");
    write_test_library(&dir);
    let gen_id = generate_one(
        &dir,
        "image-ref",
        "image",
        serde_json::json!({"subject": "工厂"}),
        "S2.b1.visual[1]",
    );
    assert_eq!(gen_id, "gen:img.S2.1");
    // U24，D95：image 锁定后引用照常写进 visual 槽位（与 video 同款行编辑）。
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:img.S2.1 locked"), "{out}");
    assert!(out.contains("引用已写入 S2.b1.visual[1]"), "{out}");
    let after = content(&dir);
    assert!(
        after.contains("{gen: \"gen:img.S2.1\", role: b-roll, fit: fill, from: \"n:S2.1.w5\"}"),
        "{after}"
    );
    assert!(!after.contains("shot:B.2"), "{after}");
    // 旧 shot 记进条目 replaced。
    let gens = generators(&dir);
    assert_eq!(
        gen_entry(&gens, "gen:img.S2.1")["replaced"]["S2.b1.visual[1]"],
        "shot:B.2",
        "{gens}"
    );
    // 锁定后 compile → export 全流程通过，OTIO 里有图片片段。
    compile_ok(&dir);
    let out = run_clip(&["export", dir.to_str().unwrap(), "--json"]);
    assert!(
        out.status.success(),
        "export 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let otio = std::fs::read_to_string(dir.join("build/export.otio")).unwrap();
    assert!(
        otio.contains("media/pixabay/factory.jpg"),
        "OTIO 里应有图片片段：{otio}"
    );
    let timeline = std::fs::read(dir.join("build/timeline.json")).unwrap();
    assert!(
        !String::from_utf8_lossy(&timeline).contains("gen:"),
        "时间线里不应有 gen: 引用"
    );

    // 与直接写 `{image: img:factory}` 的对照组逐字节相同（同一条下游路径）。
    let control = fresh_dir("image-ref-control");
    write_test_library(&control);
    let text = std::fs::read_to_string(control.join("content.yaml")).unwrap();
    std::fs::write(
        control.join("content.yaml"),
        text.replace(
            "{shot: \"shot:B.2\", role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
            "{image: img:factory, role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
        ),
    )
    .unwrap();
    compile_ok(&control);
    assert_eq!(
        std::fs::read(control.join("build/timeline.json")).unwrap(),
        timeline,
        "时间线须与直接写 image 的对照组逐字节相同"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&control).ok();
    std::fs::remove_dir_all(tmp_dir("image-ref")).ok();
    std::fs::remove_dir_all(tmp_dir("image-ref-control")).ok();
}

#[test]
fn execute_twice_is_idempotent_and_ref_stays() {
    let dir = fresh_dir("twice");
    write_test_library(&dir);
    generate_one(
        &dir,
        "twice",
        "video",
        serde_json::json!({"subject": "海浪"}),
        "S2.b2.visual[0]",
    );
    execute_ok(&dir, &[]);
    let content_after_first = content(&dir);
    let gens_after_first = std::fs::read_to_string(dir.join("generators.yaml")).unwrap();
    // 第二次执行：已锁定条目跳过，什么都不写。
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:vid.S2.2 skipped"), "{out}");
    assert!(out.contains("已锁定"), "{out}");
    assert_eq!(content(&dir), content_after_first);
    assert_eq!(
        std::fs::read_to_string(dir.join("generators.yaml")).unwrap(),
        gens_after_first
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("twice")).ok();
}

//! 图片进时间线（U24）的端到端测试：真跑二进制子进程，去掉密钥，不调网络。
//!
//! 覆盖：直接写 `{image:}` 的 load 解析、图片时长口径（fill 跟随节拍 / fixed
//! 定长 / rigid 拒绝 / 无定长来源拒绝）、Generate image → execute 写引用 →
//! compile → export 全流程（见 `gen_ref_write_cli.rs` 的
//! `image_execute_locks_and_writes_ref`）、冻结段图片处理、Trim 拒绝图片槽位。
//! video 引用行为一字节不变的回归由 `gen_ref_write_cli.rs` 的
//! `generate_keeps_old_shot_execute_writes_ref_then_compiles` 覆盖
//! （时间线与直接写 shot 的对照组逐字节相同）。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "clip-image-timeline-cli-test-{tag}-{}",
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

/// 最小测试库：与 `gen_ref_write_cli.rs` 的 `write_test_library` 同款
/// （9 镜头 + 3 配乐 + 3 张图，provenance 全 clean）。
fn write_test_library(dir: &Path) {
    std::fs::write(
        dir.join("media/index.yaml"),
        "shots:\n  \"shot:A.1\": {src: media/a.mp4, in: 0s, out: 20s, desc: {景别: 中, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.9}\n  \"shot:A.2\": {src: media/a.mp4, in: 20s, out: 40s, desc: {景别: 近, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.88}\n  \"shot:B.2\": {src: media/b.mp4, in: 3s, out: 5.5s, desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}, focus: 0.8}\n  \"shot:B.3\": {src: media/b.mp4, in: 12s, out: 18s, desc: {景别: 近, 主体: 报表, 动作: 翻页, 环境: 办公室}, focus: 0.92}\n  \"shot:C.1\": {src: media/c.mp4, in: 0s, out: 5s, desc: {景别: 远, 主体: 废弃工厂, 动作: 静止, 环境: 荒野}}\n  \"shot:C.2\": {src: media/c.mp4, in: 5s, out: 10s, desc: {景别: 全, 主体: 城市, 动作: 俯瞰, 环境: 夜景}}\n  \"shot:C.3\": {src: media/c.mp4, in: 10s, out: 15s, desc: {景别: 近, 主体: 咖啡, 动作: 冒热气, 环境: 桌面}}\n  \"shot:D.1\": {src: media/d.mp4, in: 0s, out: 6s, desc: {景别: 远, 主体: 海浪, 动作: 拍打, 环境: 海岸}}\n  \"shot:D.2\": {src: media/d.mp4, in: 6s, out: 12s, desc: {景别: 全, 主体: 街道, 动作: 车流, 环境: 白天}}\nevents:\n  \"ev:B.2.1\": {shot: \"shot:B.2\", at: 4.48s, kind: action_end}\nmusic:\n  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\n  M2: {src: media/m2.wav, bpm: 100, meter: 4, first_bar: 0s, bars: 24}\n  M3: {src: media/m3.wav, bpm: 90, meter: 4, first_bar: 0s, bars: 8}\nmarks: {}\nprovenance:\n  media/a.mp4: {source_url: \"https://pixabay.com/videos/a\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/b.mp4: {source_url: \"https://pixabay.com/videos/b\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/c.mp4: {source_url: \"https://pixabay.com/videos/c\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/d.mp4: {source_url: \"https://pixabay.com/videos/d\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m1.wav: {source_url: \"https://pixabay.com/music/m1\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m2.wav: {source_url: \"https://pixabay.com/music/m2\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/factory.jpg: {source_url: \"https://pixabay.com/photos/factory\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/sea.jpg: {source_url: \"https://pixabay.com/photos/sea\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/street.jpg: {source_url: \"https://pixabay.com/photos/street\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("media/images.yaml"),
        "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    w: 1920\n    h: 1080\n    authorized: true\n  \"img:sea\":\n    src: media/pixabay/sea.jpg\n    desc: {景别: 远, 主体: 海浪, 动作: 拍打, 环境: 海岸}\n    w: 1920\n    h: 1080\n    authorized: true\n  \"img:street\":\n    src: media/pixabay/street.jpg\n    desc: {景别: 全, 主体: 街道, 动作: 车流, 环境: 白天}\n    w: 1920\n    h: 1080\n    authorized: true\n  \"img:other\":\n    src: media/pixabay/other.jpg\n    desc: {景别: 近, 主体: 机器, 动作: 运转, 环境: 车间}\n    w: 1920\n    h: 1080\n    authorized: true\n",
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

fn compile_ok(dir: &Path) {
    let out = run_clip(&["compile", dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "compile 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn export_ok(dir: &Path) {
    let out = run_clip(&["export", dir.to_str().unwrap(), "--json"]);
    assert!(
        out.status.success(),
        "export 应成功：stdout={} stderr={}",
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

fn content(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("content.yaml")).unwrap()
}

fn write_content(dir: &Path, text: &str) {
    std::fs::write(dir.join("content.yaml"), text).unwrap();
}

/// S2.b1 的 B-roll 槽位（visual[1]）换成 fill 图片。
fn fill_image_in_s2b1(dir: &Path) {
    let text = content(dir).replace(
        "{shot: \"shot:B.2\", role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
        "{image: img:factory, role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
    );
    write_content(dir, &text);
}

fn timeline(dir: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join("build/timeline.json")).unwrap())
        .unwrap()
}

fn report(dir: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join("build/solve_report.json")).unwrap())
        .unwrap()
}

fn warning_codes(r: &serde_json::Value) -> Vec<String> {
    r["warnings"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|w| w["code"].as_str().map(str::to_string))
        .collect()
}

/// 时间线里 src 等于给定值的片段。
fn clip_with_src(timeline: &serde_json::Value, src: &str) -> serde_json::Value {
    let tracks = timeline["tracks"].as_object().unwrap();
    for (_, clips) in tracks {
        for c in clips.as_array().unwrap() {
            if c["src"].as_str() == Some(src) {
                return c.clone();
            }
        }
    }
    panic!("时间线里找不到 src={src} 的片段：{timeline}");
}

#[test]
fn direct_image_fills_voice_beat_and_exports_otio() {
    // U24，D90–D92：直接写 `{image:}`，fill 图片填满旁白节拍，compile →
    // export 全流程通过，OTIO 里有图片片段（src_in=0，时长等于节拍时长）。
    let dir = fresh_dir("direct-image");
    write_test_library(&dir);
    fill_image_in_s2b1(&dir);
    compile_ok(&dir);
    export_ok(&dir);
    let otio = std::fs::read_to_string(dir.join("build/export.otio")).unwrap();
    assert!(otio.contains("media/pixabay/factory.jpg"), "{otio}");
    let tl = timeline(&dir);
    let clip = clip_with_src(&tl, "media/pixabay/factory.jpg");
    assert_eq!(clip["src_in"], serde_json::json!(0));
    assert_eq!(
        clip["src_out"].as_i64().unwrap() - clip["src_in"].as_i64().unwrap(),
        clip["rec_out"].as_i64().unwrap() - clip["rec_in"].as_i64().unwrap()
    );
    assert!(!warning_codes(&report(&dir)).contains(&"visual_shortfall".to_string()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("direct-image")).ok();
}

#[test]
fn fixed_image_holds_three_seconds() {
    // U24，D91：fit: fixed + len: 3s 的图片按槽位 len 持有 3s。
    let dir = fresh_dir("fixed-image");
    write_test_library(&dir);
    let text = content(&dir).replace(
        "{shot: \"shot:B.3\", role: b-roll, fit: fill}",
        "{image: img:factory, role: b-roll, fit: fixed, len: 3s}",
    );
    write_content(&dir, &text);
    compile_ok(&dir);
    let clip = clip_with_src(&timeline(&dir), "media/pixabay/factory.jpg");
    let three_secs = 3 * 705_600_000_i64;
    assert_eq!(clip["src_in"], serde_json::json!(0));
    assert_eq!(clip["src_out"], serde_json::json!(three_secs));
    assert_eq!(
        clip["rec_out"].as_i64().unwrap() - clip["rec_in"].as_i64().unwrap(),
        three_secs
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("fixed-image")).ok();
}

#[test]
fn image_only_beat_without_duration_is_refused() {
    // U24，D91：节拍里只有 fill 图片、没有旁白/视频/fixed 时，时长无人定 → 拒绝。
    let dir = fresh_dir("image-only");
    write_test_library(&dir);
    let text = content(&dir)
        .replace("    voice: {narration: \"n:S2.2\", fit: rigid}\n", "")
        .replace(
            "{shot: \"shot:B.3\", role: b-roll, fit: fill}",
            "{image: img:factory, role: b-roll, fit: fill}",
        );
    write_content(&dir, &text);
    let out = run_clip(&["compile", dir.to_str().unwrap()]);
    assert!(!out.status.success(), "只有图片的节拍应拒绝编译");
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(err.contains("只有图片画面"), "{err}");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("image-only")).ok();
}

#[test]
fn rigid_image_is_refused() {
    // U24，D91：图片没有天然时长，fit: rigid 拒绝。
    let dir = fresh_dir("rigid-image");
    write_test_library(&dir);
    let text = content(&dir).replace(
        "{shot: \"shot:B.3\", role: b-roll, fit: fill}",
        "{image: img:factory, role: b-roll, fit: rigid}",
    );
    write_content(&dir, &text);
    let out = run_clip(&["compile", dir.to_str().unwrap()]);
    assert!(!out.status.success(), "rigid 图片应拒绝编译");
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(err.contains("fit: rigid 不适用"), "{err}");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("rigid-image")).ok();
}

#[test]
fn frozen_image_slot_change_and_delete_warn() {
    // U24，D92：冻结段里的图片槽位改指另一张图 → frozen_visual_changed；
    // 删槽位 → frozen_visual_missing；画面仍以冻结快照为准。
    let dir = fresh_dir("frozen-image");
    write_test_library(&dir);
    fill_image_in_s2b1(&dir);
    freeze_ok(&dir, "S2");
    // 改引用。
    let text = content(&dir).replace(
        "{image: img:factory, role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
        "{image: img:other, role: b-roll, fit: fill, from: \"n:S2.1.w5\"}",
    );
    write_content(&dir, &text);
    compile_ok(&dir);
    assert!(
        warning_codes(&report(&dir)).contains(&"frozen_visual_changed".to_string()),
        "改引用须报 frozen_visual_changed：{:?}",
        report(&dir)["warnings"]
    );
    assert!(
        timeline(&dir)
            .to_string()
            .contains("media/pixabay/factory.jpg"),
        "画面仍以冻结快照为准"
    );
    // 删槽位（指向该槽位的 overrides ov1/ov2 也一并删掉，否则 load 会因
    // override 目标不存在而拒绝——那是另一条校验，与冻结比对无关）。
    let text = content(&dir).replace(
        "      - {image: img:other, role: b-roll, fit: fill, from: \"n:S2.1.w5\"}   # 从“一开始”切 B-roll\n",
        "",
    );
    write_content(&dir, &text);
    let ovs = std::fs::read_to_string(dir.join("overrides.yaml")).unwrap();
    let ovs = ovs
        .replace(
            "ov1:\n  anchor: {at: \"n:S2.1.w2\"}\n  target: S2.b1.visual[1]\n  patch: {exposure: \"+0.3\"}\n  by: human\n",
            "",
        )
        .replace(
            "# 主锚点（拍子）和备选锚点（动作结束 +2 帧）在基线里重合：相差不到半帧\nov2:\n  anchor: {at: \"bar:M1.2.b3\", offset: 0f}\n  alt:\n    - {at: \"ev:B.2.1\", offset: +2f}\n  target: S2.b1.visual[1]\n  patch: {cut: in}\n  by: human\n",
            "",
        );
    std::fs::write(dir.join("overrides.yaml"), ovs).unwrap();
    compile_ok(&dir);
    assert!(
        warning_codes(&report(&dir)).contains(&"frozen_visual_missing".to_string()),
        "删槽位须报 frozen_visual_missing：{:?}",
        report(&dir)["warnings"]
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("frozen-image")).ok();
}

#[test]
fn trim_on_image_slot_is_rejected() {
    // U24，D92：Trim 拒绝图片槽位——静帧没有媒体窗口可修整。
    let dir = fresh_dir("trim-image");
    write_test_library(&dir);
    fill_image_in_s2b1(&dir);
    let ops_file = tmp_dir("trim-image").join("ops.json");
    std::fs::create_dir_all(tmp_dir("trim-image")).unwrap();
    std::fs::write(
        &ops_file,
        serde_json::to_string(&[serde_json::json!({
            "op": "trim",
            "target": "S2.b1.visual[1]",
            "edge": "in",
            "at": "shot:B.2@+1s"
        })])
        .unwrap(),
    )
    .unwrap();
    let out = run_clip(&[
        "propose",
        dir.to_str().unwrap(),
        "--ops",
        ops_file.to_str().unwrap(),
        "--json",
    ]);
    assert!(!out.status.success(), "Trim 图片槽位应被拒绝");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(stdout.contains("没有媒体窗口可修整"), "{stdout}");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("trim-image")).ok();
}

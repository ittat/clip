//! U6 跨工程重找（D115）的端到端测试：真实 propose→commit→execute 锁定，
//! 再模拟库迁移（改 id / 改 src 路径），跑 `clip relink` 验重绑与报错口径。
//! 夹具与辅助函数仿 calibration_cli.rs（同款 min_explainer 骨架）。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("clip-relink-cli-test-{tag}-{}", std::process::id()))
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

fn prov_row(src: &str, url: &str, platform: &str) -> String {
    format!(
        "  {src}: {{source_url: \"{url}\", source_platform: {platform}, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}}\n"
    )
}

/// 最小测试库：9 镜头 + 参数化 music 表 + 3 张图；`sources` 行按需传
/// （U6 的重找键就从这张表来）。
fn write_library(dir: &Path, music_rows: &str, sources: &str) {
    let mut index = String::new();
    index.push_str("shots:\n  \"shot:A.1\": {src: media/a.mp4, in: 0s, out: 20s, desc: {景别: 中, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.9}\n  \"shot:A.2\": {src: media/a.mp4, in: 20s, out: 40s, desc: {景别: 近, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.88}\n  \"shot:B.2\": {src: media/b.mp4, in: 3s, out: 5.5s, desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}, focus: 0.8}\n  \"shot:B.3\": {src: media/b.mp4, in: 12s, out: 18s, desc: {景别: 近, 主体: 报表, 动作: 翻页, 环境: 办公室}, focus: 0.92}\n  \"shot:C.1\": {src: media/c.mp4, in: 0s, out: 5s, desc: {景别: 远, 主体: 废弃工厂, 动作: 静止, 环境: 荒野}}\n  \"shot:C.2\": {src: media/c.mp4, in: 5s, out: 10s, desc: {景别: 全, 主体: 城市, 动作: 俯瞰, 环境: 夜景}}\n  \"shot:C.3\": {src: media/c.mp4, in: 10s, out: 15s, desc: {景别: 近, 主体: 咖啡, 动作: 冒热气, 环境: 桌面}}\n  \"shot:D.1\": {src: media/d.mp4, in: 0s, out: 6s, desc: {景别: 远, 主体: 海浪, 动作: 拍打, 环境: 海岸}}\n  \"shot:D.2\": {src: media/d.mp4, in: 6s, out: 12s, desc: {景别: 全, 主体: 街道, 动作: 车流, 环境: 白天}}\nevents:\n  \"ev:B.2.1\": {shot: \"shot:B.2\", at: 4.48s, kind: action_end}\nmusic:\n");
    index.push_str(music_rows);
    index.push_str("marks: {}\nprovenance:\n");
    for (src, url, platform) in [
        ("media/a.mp4", "https://pixabay.com/videos/a", "pixabay"),
        ("media/b.mp4", "https://pixabay.com/videos/b", "pixabay"),
        ("media/c.mp4", "https://pixabay.com/videos/c", "pixabay"),
        ("media/d.mp4", "https://pixabay.com/videos/d", "pixabay"),
        ("media/m1.wav", "https://pixabay.com/music/m1", "pixabay"),
        ("media/m2.wav", "https://pixabay.com/music/m2", "pixabay"),
        ("media/m3.wav", "https://pixabay.com/music/m3", "pixabay"),
        (
            "media/pixabay/factory.jpg",
            "https://pixabay.com/photos/factory",
            "pixabay",
        ),
        (
            "media/pixabay/sea.jpg",
            "https://pixabay.com/photos/sea",
            "pixabay",
        ),
        (
            "media/pixabay/street.jpg",
            "https://pixabay.com/photos/street",
            "pixabay",
        ),
    ] {
        index.push_str(&prov_row(src, url, platform));
    }
    index.push_str("sources:\n");
    index.push_str(sources);
    std::fs::write(dir.join("media/index.yaml"), index).unwrap();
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

fn commit(dir: &Path, id: &str) {
    let out = run_clip(&["commit", dir.to_str().unwrap(), id, "--json"]);
    assert!(
        out.status.success(),
        "commit 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn execute_ok(dir: &Path) -> String {
    let out = run_clip(&["execute", dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "execute 应退出 0：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn lock_file(dir: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(dir.join("locks/generate.lock.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn generators(dir: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(dir.join("generators.yaml")).unwrap();
    serde_yaml_ng::from_str(&text).unwrap()
}

fn relink(dir: &Path) -> std::process::Output {
    run_clip(&["relink", dir.to_str().unwrap()])
}

/// 图片 propose→commit→execute，锁定 img:factory，返回锁文件。
fn lock_image(dir: &Path, tag: &str) -> serde_json::Value {
    let p = propose(
        dir,
        tag,
        &[gen_op(
            "image",
            serde_json::json!({"subject": "工厂", "action": "静止", "environment": "黄昏", "framing": "远景"}),
            "S2.b1.visual[1]",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(dir, &id);
    let out = execute_ok(dir);
    assert!(out.contains("gen:img.S2.1 locked"), "{out}");
    let lock = lock_file(dir);
    assert_eq!(lock["entries"]["gen:img.S2.1"]["entry_ref"], "img:factory");
    assert_eq!(
        lock["entries"]["gen:img.S2.1"]["src_hash"], "hash-factory",
        "锁定时应把 sources 表的 src 内容哈希写进锁记录（D115）"
    );
    lock
}

#[test]
fn relink_image_unique_hit_rebinds_and_syncs_candidate() {
    // D115：图片迁移（id 与 src 路径都变、内容哈希不变）→ 唯一命中重绑，
    // entry_ref 与 generators.yaml 的 candidate 同步改新 id，entry_hash 重算。
    let dir = fresh_dir("img-relink");
    write_library(
        &dir,
        "  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\n",
        "  media/pixabay/factory.jpg: hash-factory\n  media/b.mp4: hash-b\n",
    );
    let lock_before = lock_image(&dir, "img-relink");
    let hash_before = lock_before["entries"]["gen:img.S2.1"]["entry_hash"].clone();
    // 模拟迁移：images.yaml 改 id 与 src；index.yaml 的 sources 与 provenance
    // 行跟着新 src 走（同一内容、同一哈希）。
    let images = std::fs::read_to_string(dir.join("media/images.yaml")).unwrap();
    let images = images
        .replace("\"img:factory\":", "\"img:factory2\":")
        .replace("media/pixabay/factory.jpg", "media/pixabay/factory2.jpg");
    std::fs::write(dir.join("media/images.yaml"), images).unwrap();
    let index = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
    let index = index.replace("media/pixabay/factory.jpg", "media/pixabay/factory2.jpg");
    std::fs::write(dir.join("media/index.yaml"), index).unwrap();

    let out = relink(&dir);
    assert!(
        out.status.success(),
        "relink 应退出 0：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("gen:img.S2.1 relinked"), "{stdout}");
    assert!(stdout.contains("img:factory → img:factory2"), "{stdout}");
    let lock = lock_file(&dir);
    assert_eq!(lock["entries"]["gen:img.S2.1"]["entry_ref"], "img:factory2");
    assert_ne!(
        lock["entries"]["gen:img.S2.1"]["entry_hash"], hash_before,
        "重绑后 entry_hash 应按新 id/src 重算"
    );
    assert_eq!(lock["entries"]["gen:img.S2.1"]["src_hash"], "hash-factory");
    let gens = generators(&dir);
    let entry = gens["generators"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "gen:img.S2.1")
        .unwrap();
    assert_eq!(entry["candidate"], "img:factory2");
    // 幂等：二次 relink 无变化、仍退出 0。
    let out2 = relink(&dir);
    assert!(out2.status.success());
    assert!(
        String::from_utf8_lossy(&out2.stdout).contains("gen:img.S2.1 unchanged"),
        "{}",
        String::from_utf8_lossy(&out2.stdout)
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("img-relink")).ok();
}

#[test]
fn relink_image_content_changed_reports_not_found_and_leaves_lock() {
    // D115：内容变了（sources 哈希不同）→ 找不到，退出 1，锁原样不动。
    let dir = fresh_dir("img-notfound");
    write_library(
        &dir,
        "  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\n",
        "  media/pixabay/factory.jpg: hash-factory\n  media/b.mp4: hash-b\n",
    );
    let lock_before = lock_image(&dir, "img-notfound");
    let images = std::fs::read_to_string(dir.join("media/images.yaml")).unwrap();
    let images = images
        .replace("\"img:factory\":", "\"img:factory2\":")
        .replace("media/pixabay/factory.jpg", "media/pixabay/factory2.jpg");
    std::fs::write(dir.join("media/images.yaml"), images).unwrap();
    // 新文件内容不同：sources 哈希改掉。
    let index = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
    let index = index
        .replace("media/pixabay/factory.jpg", "media/pixabay/factory2.jpg")
        .replace("hash-factory", "hash-other");
    std::fs::write(dir.join("media/index.yaml"), index).unwrap();

    let out = relink(&dir);
    assert!(!out.status.success(), "找不到时 relink 应退出 1");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("gen:img.S2.1 not_found"), "{stdout}");
    assert_eq!(lock_file(&dir), lock_before, "找不到时锁文件须原样不动");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("img-notfound")).ok();
}

#[test]
fn relink_image_two_same_content_reports_ambiguous_and_leaves_lock() {
    // D115：两张图同一内容哈希 → 多命中，退出 1，不静默错锁。
    let dir = fresh_dir("img-ambig");
    write_library(
        &dir,
        "  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\n",
        "  media/pixabay/factory.jpg: hash-factory\n  media/pixabay/factory2.jpg: hash-factory\n  media/pixabay/dup.jpg: hash-factory\n  media/b.mp4: hash-b\n",
    );
    let lock_before = lock_image(&dir, "img-ambig");
    // 迁移后的新图 + 一张内容相同的旧图（img:dup）都在库里。
    let images = std::fs::read_to_string(dir.join("media/images.yaml")).unwrap();
    let images = images
        .replace("\"img:factory\":", "\"img:factory2\":")
        .replace("media/pixabay/factory.jpg", "media/pixabay/factory2.jpg")
        .replace(
            "  \"img:sea\":",
            "  \"img:dup\":\n    src: media/pixabay/dup.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    w: 1920\n    h: 1080\n    authorized: true\n  \"img:sea\":",
        );
    std::fs::write(dir.join("media/images.yaml"), images).unwrap();
    let index = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
    let index = index
        .replace("media/pixabay/factory.jpg", "media/pixabay/factory2.jpg")
        .replace(
            "  media/pixabay/sea.jpg: {source_url: \"https://pixabay.com/photos/sea\"",
            "  media/pixabay/dup.jpg: {source_url: \"https://pixabay.com/photos/dup\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/sea.jpg: {source_url: \"https://pixabay.com/photos/sea\"",
        );
    std::fs::write(dir.join("media/index.yaml"), index).unwrap();

    let out = relink(&dir);
    assert!(!out.status.success(), "多命中时 relink 应退出 1");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("gen:img.S2.1 ambiguous"), "{stdout}");
    assert_eq!(lock_file(&dir), lock_before, "多命中时锁文件须原样不动");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("img-ambig")).ok();
}

#[test]
fn relink_video_window_disambiguates_same_file_shots() {
    // D115：同文件双镜头（B.2 3–5.5s、B.3 12–18s）→ 按窗口消歧，只绑对的那条。
    let dir = fresh_dir("vid-relink");
    write_library(
        &dir,
        "  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\n",
        "  media/b.mp4: hash-b\n",
    );
    let p = propose(
        &dir,
        "vid-relink",
        &[gen_op(
            "video",
            serde_json::json!({"subject": "报表"}),
            "S2.b2.visual[0]",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    let out = execute_ok(&dir);
    assert!(out.contains("gen:vid.S2.2 locked"), "{out}");
    let lock = lock_file(&dir);
    assert_eq!(lock["entries"]["gen:vid.S2.2"]["entry_ref"], "shot:B.3");
    assert_eq!(lock["entries"]["gen:vid.S2.2"]["src_hash"], "hash-b");
    // 模拟迁移：只改 B.3 的 id（B.2 留在库里当诱饵），引用处同步改。
    let index = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
    let index = index.replace("\"shot:B.3\":", "\"shot:B.13\":");
    std::fs::write(dir.join("media/index.yaml"), index).unwrap();
    for name in ["content.yaml", "overrides.yaml"] {
        let text = std::fs::read_to_string(dir.join(name)).unwrap();
        let text = text.replace("shot:B.3", "shot:B.13");
        std::fs::write(dir.join(name), text).unwrap();
    }

    let out = relink(&dir);
    assert!(
        out.status.success(),
        "relink 应退出 0：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("gen:vid.S2.2 relinked"), "{stdout}");
    assert!(stdout.contains("shot:B.3 → shot:B.13"), "{stdout}");
    let lock = lock_file(&dir);
    assert_eq!(lock["entries"]["gen:vid.S2.2"]["entry_ref"], "shot:B.13");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("vid-relink")).ok();
}

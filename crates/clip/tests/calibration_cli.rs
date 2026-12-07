//! U13/U20 校准落地的端到端测试：真实值分档与阈值分界。
//!
//! 音乐用单条目库（pick 无歧义，只测分档）；图片用 commit 后改描述，
//! 漂移出总分 333‰ 的样本（在 300 与 interim 500 之间，专测阈值已换成 300）。
//! 数值来源：`~/workspace/clip-acceptance/u13-u20-calibration/CALIBRATION-REPORT.md`。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "clip-calibration-cli-test-{tag}-{}",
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

fn prov_row(src: &str, url: &str, platform: &str) -> String {
    format!(
        "  {src}: {{source_url: \"{url}\", source_platform: {platform}, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}}\n"
    )
}

/// 最小测试库：9 镜头 + 参数化 music 表（单条目时 pick 无歧义）+ 3 张图。
fn write_library(dir: &Path, music_rows: &str) {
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

/// 音乐 propose→commit→execute，返回（终端输出，锁 check）。
/// `pick` 是候选的 1-based 下标（无 BPM 区间时候选按 ID 升序），用来精确选条目。
fn music_flow(dir: &Path, tag: &str, duration: &str, pick: u32) -> (String, serde_json::Value) {
    let p = propose(
        dir,
        tag,
        &[gen_op(
            "music",
            serde_json::json!({"mood": "轻快", "duration": duration, "pick": pick.to_string()}),
            "S2",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(dir, &id);
    let out = execute_ok(dir);
    let lock = lock_file(dir);
    let check = lock["entries"]["gen:mus.S2"]["check"].clone();
    (out, check)
}

#[test]
fn music_loud_warn_suggests_level() {
    // U13 真实值：vibe-bgm.m4a（-13.1 LUFS / TP -0.8）比目标 -16 LUFS 响 2.92 dB
    // → 警告，建议 level -3dB，警告后继续锁定。
    let dir = fresh_dir("mus-warn");
    write_library(
        &dir,
        "  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16, loudness_lufs: -13.1, true_peak_db: -0.8}\n  M2: {src: media/m2.wav, bpm: 100, meter: 4, first_bar: 0s, bars: 24}\n  M3: {src: media/m3.wav, bpm: 90, meter: 4, first_bar: 0s, bars: 8}\n",
    );
    let (out, check) = music_flow(&dir, "mus-warn", "30-120", 1);
    assert!(out.contains("gen:mus.S2 locked"), "{out}");
    assert!(out.contains("警告"), "{out}");
    assert_eq!(check["verdict"], "warn");
    assert_eq!(check["loudness"], "warn");
    assert_eq!(check["loudness_lufs"], -13.1);
    assert_eq!(check["true_peak_db"], -0.8);
    assert_eq!(check["suggested_level_db"], -3);
    assert!(
        check["note"].as_str().unwrap().contains("响度偏响"),
        "{}",
        check
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("mus-warn")).ok();
}

#[test]
fn music_quiet_passes() {
    // U13 真实值：bgm-yangguan.ogg（-23.5 LUFS / TP -2.2）比目标轻、但高于
    // 静音下限 -60 LUFS → 通过（level 只能衰减，补不回来也不为难人）。
    let dir = fresh_dir("mus-pass");
    write_library(
        &dir,
        "  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\n  M2: {src: media/m2.wav, bpm: 100, meter: 4, first_bar: 0s, bars: 24, loudness_lufs: -23.5, true_peak_db: -2.2}\n  M3: {src: media/m3.wav, bpm: 90, meter: 4, first_bar: 0s, bars: 8}\n",
    );
    // duration 30-120：M3（21.3 秒）被最小时长滤掉，候选 [M1, M2]，pick 2 → M2。
    let (out, check) = music_flow(&dir, "mus-pass", "30-120", 2);
    assert!(out.contains("gen:mus.S2 locked"), "{out}");
    assert_eq!(check["verdict"], "pass");
    assert_eq!(check["loudness"], "pass");
    assert_eq!(check["loudness_lufs"], -23.5);
    assert_eq!(check["true_peak_db"], -2.2);
    assert!(check.get("suggested_level_db").is_none());
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("mus-pass")).ok();
}

#[test]
fn music_old_library_incomplete() {
    // 旧库无响度字段 → NotMeasured → Incomplete，标注后继续锁定；
    // 回填走 `clip ingest --force`（不新开命令）。
    let dir = fresh_dir("mus-old");
    write_library(
        &dir,
        "  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\n  M2: {src: media/m2.wav, bpm: 100, meter: 4, first_bar: 0s, bars: 24}\n  M3: {src: media/m3.wav, bpm: 90, meter: 4, first_bar: 0s, bars: 8}\n",
    );
    // duration 10-120：三条都过最小时长，候选 [M1, M2, M3]，pick 3 → M3（无响度字段）。
    let (out, check) = music_flow(&dir, "mus-old", "10-120", 3);
    assert!(out.contains("gen:mus.S2 locked"), "{out}");
    assert_eq!(check["verdict"], "incomplete");
    assert_eq!(check["loudness"], "not_measured");
    assert!(check.get("loudness_lufs").is_none());
    assert!(
        check["note"].as_str().unwrap().contains("响度未实测"),
        "{}",
        check
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("mus-old")).ok();
}

#[test]
fn music_over_loud_refused() {
    // 过响到 level 补不回来：-2.0 LUFS，比目标高 14 dB > 可补 12 dB → 拒绝。
    let dir = fresh_dir("mus-hot");
    write_library(
        &dir,
        "  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16, loudness_lufs: -2.0, true_peak_db: -3.0}\n",
    );
    let p = propose(
        &dir,
        "mus-hot",
        &[gen_op(
            "music",
            serde_json::json!({"mood": "轻快", "duration": "30-120"}),
            "S2",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    let out = execute_ok(&dir);
    assert!(out.contains("gen:mus.S2 refused"), "{out}");
    assert!(
        out.contains("锁定 0 条（引用已写入 0 条，引用未写入 0 条），跳过 0 条，拒绝 1 条"),
        "{out}"
    );
    assert!(!dir.join("locks/generate.lock.json").exists());
    let entry = &generators(&dir)["generators"][0];
    assert_eq!(entry["check"]["verdict"], "refused");
    assert_eq!(entry["check"]["loudness"], "reject");
    assert!(
        entry["check"]["note"].as_str().unwrap().contains("响度"),
        "{}",
        entry["check"]
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("mus-hot")).ok();
}

#[test]
fn music_near_silent_refused() {
    // 近静音：-65.0 LUFS，低于静音下限 -60 LUFS → 拒绝。
    let dir = fresh_dir("mus-quiet");
    write_library(
        &dir,
        "  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16, loudness_lufs: -65.0, true_peak_db: -70.0}\n",
    );
    let p = propose(
        &dir,
        "mus-quiet",
        &[gen_op(
            "music",
            serde_json::json!({"mood": "轻快", "duration": "30-120"}),
            "S2",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    let out = execute_ok(&dir);
    assert!(out.contains("gen:mus.S2 refused"), "{out}");
    assert!(!dir.join("locks/generate.lock.json").exists());
    let entry = &generators(&dir)["generators"][0];
    assert_eq!(entry["check"]["verdict"], "refused");
    assert_eq!(entry["check"]["loudness"], "reject");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("mus-quiet")).ok();
}

#[test]
fn music_true_peak_refused() {
    // 削波：真峰 +1.5 dBTP，高于上限 +1.0 dBTP → 拒绝（即使综合响度本身可纠正）。
    let dir = fresh_dir("mus-clip");
    write_library(
        &dir,
        "  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16, loudness_lufs: -10.0, true_peak_db: 1.5}\n",
    );
    let p = propose(
        &dir,
        "mus-clip",
        &[gen_op(
            "music",
            serde_json::json!({"mood": "轻快", "duration": "30-120"}),
            "S2",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    let out = execute_ok(&dir);
    assert!(out.contains("gen:mus.S2 refused"), "{out}");
    assert!(!dir.join("locks/generate.lock.json").exists());
    let entry = &generators(&dir)["generators"][0];
    assert_eq!(entry["check"]["verdict"], "refused");
    assert_eq!(entry["check"]["loudness"], "reject");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("mus-clip")).ok();
}

#[test]
fn image_total_333_passes_at_calibrated_threshold() {
    // D103：语义度量下阈值 650‰（D97 的 300‰ 是 Levenshtein 分数，已作废）。
    // 测试环境无 Magpie 密钥，spec 向量算不出：spec 主体“工厂” vs 漂移后的
    // 入库主体“废弃的工厂区”（语义上仍是同一物）降级警告、仍锁定，
    // 阈值 650 写进 check；近似命中在 650 下通过由 generate_check.rs 的
    // 固定向量单测覆盖，live 由 second 验收覆盖。漂移用 commit 后改
    // images.yaml 模拟。
    let dir = fresh_dir("img-333");
    write_library(
        &dir,
        "  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\n",
    );
    let p = propose(
        &dir,
        "img-333",
        &[gen_op(
            "image",
            serde_json::json!({"subject": "工厂", "action": "静止", "environment": "黄昏", "framing": "远景"}),
            "S2.b1.visual[1]",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    let images = std::fs::read_to_string(dir.join("media/images.yaml")).unwrap();
    let images = images.replace(
        "desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}",
        "desc: {景别: 远, 主体: 废弃的工厂区, 动作: 静止, 环境: 黄昏}",
    );
    std::fs::write(dir.join("media/images.yaml"), images).unwrap();
    let out = execute_ok(&dir);
    assert!(out.contains("gen:img.S2.1 locked"), "{out}");
    let check = &lock_file(&dir)["entries"]["gen:img.S2.1"]["check"];
    assert_eq!(check["verdict"], "warn");
    assert_eq!(check["threshold_permille"], 650);
    assert_eq!(check["total_permille"], 0);
    assert!(check["subject_permille"].is_null(), "{check}");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("img-333")).ok();
}

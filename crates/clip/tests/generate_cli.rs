//! `clip propose/commit` 走 Generate 的端到端测试：真跑二进制子进程，
//! 去掉密钥，不调网络。
//!
//! 库是手写的最小测试库（仿 `find_cli.rs`）：夹具 `min_explainer` 复制到
//! 临时目录后，覆写 `media/index.yaml`（9 镜头 + 3 配乐）+ 新写
//! `media/images.yaml`（3 张图，U3：图片走独立图片库，不进 shots 表）+
//! `voices.yaml` 补 narrator_b。`sample_flow_no_handwritten_index` 例外：
//! 视频/配乐走 `clip ingest` 程序生成索引，图片由测试按收集器口径落盘
//! （见该测试的注记）。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "clip-generate-cli-test-{tag}-{}",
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

/// 复制夹具到临时目录（不改黄金夹具本身）。
fn fresh_dir(tag: &str) -> PathBuf {
    let dir = tmp_dir(tag);
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&fixture_dir(), &dir);
    dir
}

/// 最小测试库：9 镜头（A.1/A.2/B.2/B.3 夹具原样 + C.1/C.2/C.3/D.1/D.2）+
/// 3 配乐（M1 32 秒、M2 57.6 秒、M3 21.3 秒）+ 3 张图（images.yaml，
/// provenance 行 risk 均为 clean）+ voices.yaml 补 narrator_b。
/// provenance 表覆盖全部素材（镜头/配乐/图片均为 clean）：Generate 的
/// 库查找默认只进干净库召回（D32/D55），缺行 = unknown 会被滤掉——
/// 测试库要验命中，就得先有干净档的来源记录。
fn write_test_library(dir: &Path) {
    std::fs::write(
        dir.join("media/index.yaml"),
        "shots:\n  \"shot:A.1\": {src: media/a.mp4, in: 0s, out: 20s, desc: {景别: 中, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.9}\n  \"shot:A.2\": {src: media/a.mp4, in: 20s, out: 40s, desc: {景别: 近, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.88}\n  \"shot:B.2\": {src: media/b.mp4, in: 3s, out: 5.5s, desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}, focus: 0.8}\n  \"shot:B.3\": {src: media/b.mp4, in: 12s, out: 18s, desc: {景别: 近, 主体: 报表, 动作: 翻页, 环境: 办公室}, focus: 0.92}\n  \"shot:C.1\": {src: media/c.mp4, in: 0s, out: 5s, desc: {景别: 远, 主体: 废弃工厂, 动作: 静止, 环境: 荒野}}\n  \"shot:C.2\": {src: media/c.mp4, in: 5s, out: 10s, desc: {景别: 全, 主体: 城市, 动作: 俯瞰, 环境: 夜景}}\n  \"shot:C.3\": {src: media/c.mp4, in: 10s, out: 15s, desc: {景别: 近, 主体: 咖啡, 动作: 冒热气, 环境: 桌面}}\n  \"shot:D.1\": {src: media/d.mp4, in: 0s, out: 6s, desc: {景别: 远, 主体: 海浪, 动作: 拍打, 环境: 海岸}}\n  \"shot:D.2\": {src: media/d.mp4, in: 6s, out: 12s, desc: {景别: 全, 主体: 街道, 动作: 车流, 环境: 白天}}\nevents:\n  \"ev:B.2.1\": {shot: \"shot:B.2\", at: 4.48s, kind: action_end}\nmusic:\n  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\n  M2: {src: media/m2.wav, bpm: 100, meter: 4, first_bar: 0s, bars: 24}\n  M3: {src: media/m3.wav, bpm: 90, meter: 4, first_bar: 0s, bars: 8}\nmarks: {}\nprovenance:\n  media/a.mp4: {source_url: \"https://pixabay.com/videos/a\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/b.mp4: {source_url: \"https://pixabay.com/videos/b\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/c.mp4: {source_url: \"https://pixabay.com/videos/c\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/d.mp4: {source_url: \"https://pixabay.com/videos/d\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m1.wav: {source_url: \"https://pixabay.com/music/m1\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m2.wav: {source_url: \"https://pixabay.com/music/m2\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m3.wav: {source_url: \"https://pixabay.com/music/m3\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/factory.jpg: {source_url: \"https://pixabay.com/photos/factory\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/sea.jpg: {source_url: \"https://pixabay.com/photos/sea\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/street.jpg: {source_url: \"https://pixabay.com/photos/street\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("media/images.yaml"),
        "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    w: 1920\n    h: 1080\n    authorized: true\n  \"img:sea\":\n    src: media/pixabay/sea.jpg\n    desc: {景别: 远, 主体: 海浪, 动作: 拍打, 环境: 海岸}\n    w: 1920\n    h: 1080\n    authorized: true\n  \"img:street\":\n    src: media/pixabay/street.jpg\n    desc: {景别: 全, 主体: 街道, 动作: 车流, 环境: 白天}\n    w: 1920\n    h: 1080\n    authorized: true\n",
    )
    .unwrap();
    let mut voices = std::fs::read_to_string(dir.join("voices.yaml")).unwrap();
    voices.push_str("narrator_b: {provider: mimo, voice: 苏打, rate: 1.0}\n");
    std::fs::write(dir.join("voices.yaml"), voices).unwrap();
}

fn run_clip(_dir: &Path, args: &[&str]) -> std::process::Output {
    let bin = env!("CARGO_BIN_EXE_clip");
    std::process::Command::new(bin)
        .args(args)
        .env_remove("MAGPIE_API_KEY")
        .env_remove("MIMO_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .output()
        .unwrap()
}

fn run_clip_env(_dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> std::process::Output {
    let bin = env!("CARGO_BIN_EXE_clip");
    let mut cmd = std::process::Command::new(bin);
    cmd.args(args)
        .env_remove("MAGPIE_API_KEY")
        .env_remove("MIMO_API_KEY")
        .env_remove("OPENROUTER_API_KEY");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn gen_op(kind: &str, spec: serde_json::Value, slot: &str) -> serde_json::Value {
    // Op 是 internally tagged（`#[serde(tag = "op")]`）：{"op": "generate", ...}。
    serde_json::json!({"op": "generate", "kind": kind, "spec": spec, "slot": slot})
}

/// 写 ops 文件（放在工程外）并跑 `clip propose --json`，返回 CLI 打印的提案 JSON。
fn propose(dir: &Path, tag: &str, ops: &[serde_json::Value]) -> serde_json::Value {
    let ops_file = tmp_dir(tag).join("ops.json");
    std::fs::create_dir_all(tmp_dir(tag)).unwrap();
    std::fs::write(&ops_file, serde_json::to_string(ops).unwrap()).unwrap();
    let out = run_clip(
        dir,
        &[
            "propose",
            dir.to_str().unwrap(),
            "--ops",
            ops_file.to_str().unwrap(),
            "--json",
        ],
    );
    assert!(
        out.status.success(),
        "propose 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap()
}

/// 从 `history/proposed/` 读回完整提案（含 gen_estimate；CLI --json 不印它）。
fn stored_proposal(dir: &Path, id: &str) -> serde_json::Value {
    let stem = id.replace(':', "_");
    let text =
        std::fs::read_to_string(dir.join("history/proposed").join(format!("{stem}.json"))).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn commit(dir: &Path, id: &str) -> serde_json::Value {
    let out = run_clip(dir, &["commit", dir.to_str().unwrap(), id, "--json"]);
    assert!(
        out.status.success(),
        "commit 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap()
}

fn items_of(prop: &serde_json::Value) -> Vec<serde_json::Value> {
    prop["gen_estimate"]["items"].as_array().unwrap().clone()
}

#[test]
fn generate_four_kinds_no_missing_pipeline() {
    let dir = fresh_dir("four-kinds");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "four-kinds",
        &[
            gen_op("tts", serde_json::json!({"voice": "narrator_b"}), "S1"),
            gen_op(
                "image",
                serde_json::json!({"subject": "工厂"}),
                "S2.b1.visual[1]",
            ),
            gen_op(
                "video",
                serde_json::json!({"subject": "海浪"}),
                "S2.b2.visual[0]",
            ),
            gen_op(
                "music",
                serde_json::json!({"mood": "轻快", "duration": "30-120"}),
                "S2",
            ),
        ],
    );
    assert_eq!(p["status"], "proposed");
    let files = p["files"].as_array().unwrap();
    assert!(files.iter().any(|f| f == "generators.yaml"), "{p}");
    assert!(files.iter().any(|f| f == "narration.yaml"), "{p}");
    let stdout = serde_json::to_string(&p).unwrap();
    for needle in ["没有图片生成管线", "没有视频生成管线", "没有配乐生成管线"]
    {
        assert!(!stdout.contains(needle), "{stdout}");
    }
    // 存档的完整提案里有四项成本预估：tts + image + video + music。
    let id = p["id"].as_str().unwrap().to_string();
    let stored = stored_proposal(&dir, &id);
    let items = items_of(&stored);
    assert_eq!(items.len(), 4, "{stored}");
    assert_eq!(items[0]["kind"], "tts");
    assert_eq!(items[1]["kind"], "image");
    assert_eq!(items[1]["status"], "library_hit");
    assert!(
        items[1]["detail"]
            .as_str()
            .unwrap()
            .contains("命中 img:factory"),
        "{}",
        items[1]
    );
    assert_eq!(items[2]["kind"], "video");
    assert_eq!(items[2]["status"], "library_hit");
    assert!(
        items[2]["detail"]
            .as_str()
            .unwrap()
            .contains("命中 shot:D.1"),
        "{}",
        items[2]
    );
    assert_eq!(items[3]["kind"], "music");
    assert_eq!(items[3]["status"], "library_hit");
    assert!(
        items[3]["detail"].as_str().unwrap().contains("命中 M1"),
        "{}",
        items[3]
    );
    // 提交：generators.yaml 落盘，三条 gen id + 三张占位卡。
    let c = commit(&dir, &id);
    assert_eq!(c["status"], "applied", "{c}");
    let gens = std::fs::read_to_string(dir.join("generators.yaml")).unwrap();
    for needle in ["gen:img.S2.1", "gen:vid.S2.2", "gen:mus.S2"] {
        assert!(gens.contains(needle), "{gens}");
    }
    let v: serde_json::Value = serde_yaml_ng::from_str(&gens).unwrap();
    assert_eq!(v["placeholders"].as_array().unwrap().len(), 3, "{gens}");
    // U4：content.yaml 的槽位仍是旧 shot，不写 {gen: …} 引用。
    let content = std::fs::read_to_string(dir.join("content.yaml")).unwrap();
    assert!(content.contains("shot:A.2"), "{content}");
    assert!(!content.contains("gen:img"), "{content}");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("four-kinds")).ok();
}

#[test]
fn generate_library_miss_end_to_end() {
    // image miss：已搜 3 条（图片库 3 张图）。
    let dir = fresh_dir("miss-image");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "miss-image",
        &[gen_op(
            "image",
            serde_json::json!({"subject": "火星表面行走"}),
            "S2.b1.visual[1]",
        )],
    );
    assert_eq!(p["status"], "proposed");
    let id = p["id"].as_str().unwrap().to_string();
    let items = items_of(&stored_proposal(&dir, &id));
    assert_eq!(items[0]["status"], "library_miss");
    let detail = items[0]["detail"].as_str().unwrap();
    assert!(detail.contains("库里没有匹配的图片"), "{detail}");
    assert!(detail.contains("火星表面行走"), "{detail}");
    assert!(detail.contains("已搜 3 条"), "{detail}");
    let c = commit(&dir, &id);
    assert_eq!(c["status"], "applied");
    let gens = std::fs::read_to_string(dir.join("generators.yaml")).unwrap();
    let v: serde_json::Value = serde_yaml_ng::from_str(&gens).unwrap();
    let phs = v["placeholders"].as_array().unwrap();
    assert_eq!(phs.len(), 1);
    assert_eq!(phs[0]["state"], "library_miss");
    assert_eq!(phs[0]["id"], "gen:img.S2.1");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("miss-image")).ok();

    // video miss：已搜 9 条（镜头库 9 个镜头）。
    let dir = fresh_dir("miss-video");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "miss-video",
        &[gen_op(
            "video",
            serde_json::json!({"subject": "火星表面行走"}),
            "S2.b2.visual[0]",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    let items = items_of(&stored_proposal(&dir, &id));
    assert_eq!(items[0]["status"], "library_miss");
    let detail = items[0]["detail"].as_str().unwrap();
    assert!(detail.contains("库里没有匹配的视频"), "{detail}");
    assert!(detail.contains("已搜 9 条"), "{detail}");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("miss-video")).ok();

    // music miss：M1 32 秒、M2 57.6 秒、M3 21.3 秒，没有 ≥60 秒的。
    let dir = fresh_dir("miss-music");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "miss-music",
        &[gen_op(
            "music",
            serde_json::json!({"mood": "悲伤", "duration": "60-120"}),
            "S2",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    let items = items_of(&stored_proposal(&dir, &id));
    assert_eq!(items[0]["status"], "library_miss");
    let detail = items[0]["detail"].as_str().unwrap();
    assert!(detail.contains("库里没有匹配的配乐"), "{detail}");
    assert!(detail.contains("已搜 3 条"), "{detail}");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("miss-music")).ok();
}

#[test]
fn generate_dry_run_library_zero_end_to_end() {
    let dir = fresh_dir("dry-run-zero");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "dry-run-zero",
        &[
            gen_op(
                "image",
                serde_json::json!({"subject": "工厂"}),
                "S2.b1.visual[1]",
            ),
            gen_op(
                "video",
                serde_json::json!({"subject": "火星表面行走"}),
                "S2.b2.visual[0]",
            ),
            gen_op(
                "music",
                serde_json::json!({"mood": "轻快", "duration": "30-120"}),
                "S2",
            ),
        ],
    );
    let id = p["id"].as_str().unwrap().to_string();
    let stored = stored_proposal(&dir, &id);
    let est = &stored["gen_estimate"];
    let items = items_of(&stored);
    assert_eq!(items.len(), 4, "{est}");
    // image 命中：库内零 token、零费用。
    assert_eq!(items[0]["kind"], "image");
    assert_eq!(items[0]["status"], "library_hit");
    assert_eq!(items[0]["cost"]["amount_micro_usd"], 0);
    assert_eq!(items[0]["cost"]["formula"], "库内命中零 token、零费用");
    // video 未命中：成本 0，另附 Wan 3.0 预留预估 0.72（不计入可执行总价）。
    assert_eq!(items[1]["kind"], "video");
    assert_eq!(items[1]["status"], "library_miss");
    assert_eq!(items[1]["cost"]["amount_micro_usd"], 0);
    assert_eq!(items[2]["status"], "reserved");
    assert_eq!(items[2]["cost"]["amount_micro_usd"], 720000);
    assert_eq!(items[2]["cost"]["confidence"], "estimate_only");
    assert_eq!(items[2]["cost"]["executable"], false);
    // music 命中：同样零费用。
    assert_eq!(items[3]["kind"], "music");
    assert_eq!(items[3]["status"], "library_hit");
    assert_eq!(items[3]["cost"]["amount_micro_usd"], 0);
    assert_eq!(est["total_executable_cost"]["amount_micro_usd"], 0);
    assert_eq!(est["total_reserved_estimate"]["amount_micro_usd"], 720000);
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("dry-run-zero")).ok();
}

#[test]
fn generate_locked_asset_survives_provider_change_cli() {
    let dir = fresh_dir("locked-asset");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "locked-asset",
        &[gen_op(
            "image",
            serde_json::json!({"subject": "工厂"}),
            "S2.b1.visual[1]",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    let c = commit(&dir, &id);
    assert_eq!(c["status"], "applied");
    let gens_before = std::fs::read_to_string(dir.join("generators.yaml")).unwrap();
    let lock_before = std::fs::read(dir.join("locks/tts.lock.json")).unwrap();
    // 换服务商配置：改 narrator 的预设音色、加一个声音包。
    let mut voices = std::fs::read_to_string(dir.join("voices.yaml")).unwrap();
    voices = voices.replace("voice: 茉莉", "voice: 青柠");
    voices.push_str("narrator_c: {provider: mimo, voice: 茉莉, rate: 1.0}\n");
    std::fs::write(dir.join("voices.yaml"), voices).unwrap();
    // 第二次 Generate：video 命中 shot:B.3（报表）。
    let p2 = propose(
        &dir,
        "locked-asset",
        &[gen_op(
            "video",
            serde_json::json!({"subject": "报表"}),
            "S2.b2.visual[0]",
        )],
    );
    let id2 = p2["id"].as_str().unwrap().to_string();
    let c2 = commit(&dir, &id2);
    assert_eq!(c2["status"], "applied");
    let gens_after = std::fs::read_to_string(dir.join("generators.yaml")).unwrap();
    let v_before: serde_json::Value = serde_yaml_ng::from_str(&gens_before).unwrap();
    let v_after: serde_json::Value = serde_yaml_ng::from_str(&gens_after).unwrap();
    assert_eq!(v_after["generators"][0], v_before["generators"][0]);
    assert_eq!(v_after["generators"].as_array().unwrap().len(), 2);
    assert_eq!(
        std::fs::read(dir.join("locks/tts.lock.json")).unwrap(),
        lock_before
    );
    // 编译仍过。
    let out = run_clip(&dir, &["compile", dir.to_str().unwrap(), "--json"]);
    assert!(
        out.status.success(),
        "compile 应成功：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("locked-asset")).ok();
}

/// 用 ffmpeg 生成一段 2 秒测试视频（testsrc2 + libx264）。
/// 两段视频须不同（尺寸不同），否则 ingest 按内容哈希去重、只入库一段。
fn make_test_video(path: &Path, size: &str) {
    let src = format!("testsrc2=size={size}:rate=25:duration=2");
    let out = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            &src,
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success() && path.exists(),
        "ffmpeg 生成视频失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// 用 ffmpeg 生成一帧静帧（testsrc2）。
fn make_still(path: &Path) {
    let out = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=1",
            "-frames:v",
            "1",
            path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success() && path.exists(),
        "ffmpeg 生成静帧失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// 用 ffmpeg 生成 8 秒咔哒节拍 wav（120 BPM，`scripts/music_beats.py` 可读出
/// bpm=120；正弦波会过不了配乐置信度门，咔哒声才是正路）。
fn make_click_track(path: &Path, freq: u32) {
    let src = format!("aevalsrc=0.9*sin(2*PI*{freq}*t)*exp(-30*mod(t\\,0.5)):duration=8");
    let out = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            &src,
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

/// python3 的绝对路径。不能传裸名字 `python3` 给 MUSIC_PYTHON：
/// `analyze` 用 `Path::exists` 查路径，裸名字查不到，音乐分析会
/// 静默失败（此前传裸名字，click 音乐其实从未真入库）。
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

#[test]
fn sample_flow_no_handwritten_index() {
    let dir = fresh_dir("sample-flow");
    let tag = "sample-flow";
    let stage = tmp_dir(tag).join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    // 2 段视频 + 2 段音乐：走 `clip ingest` 程序入库（--no-vlm --no-emb，
    // 描述由 --desc 文件给，不手写 media/index.yaml）。
    let wave = stage.join("wave.mp4");
    let city = stage.join("city.mp4");
    make_test_video(&wave, "320x180");
    make_test_video(&city, "640x360");
    let click1 = stage.join("click1.wav");
    let click2 = stage.join("click2.wav");
    make_click_track(&click1, 1000);
    make_click_track(&click2, 1200);
    let desc_file = stage.join("desc.json");
    std::fs::write(
        &desc_file,
        r#"{"shot:wave.1": {"景别": "远", "主体": "海浪", "动作": "拍打", "环境": "海岸"}, "shot:city.1": {"景别": "全", "主体": "城市", "动作": "车流", "环境": "夜景"}}"#,
    )
    .unwrap();
    let out = run_clip_env(
        &dir,
        &[
            "ingest",
            dir.to_str().unwrap(),
            wave.to_str().unwrap(),
            city.to_str().unwrap(),
            click1.to_str().unwrap(),
            click2.to_str().unwrap(),
            "--no-vlm",
            "--no-emb",
            "--desc",
            desc_file.to_str().unwrap(),
            "--json",
        ],
        &[("MUSIC_PYTHON", &python3_path())],
    );
    assert!(
        out.status.success(),
        "ingest 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let idx = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
    assert!(
        idx.contains("media/user_upload/wave.mp4"),
        "索引应由程序写进新视频：{idx}"
    );
    assert!(
        idx.contains("media/user_upload/click1.wav"),
        "索引应由程序写进新配乐：{idx}"
    );
    // ingest 会给 user_upload 的文件写 provenance 行（risk clean，见下）；
    // 图片的 provenance 行要并进已有的 provenance 表，不能另起一个同名键。
    let mut idx = idx;
    let rows = [
        "  media/pixabay/factory.jpg: {source_url: \"https://pixabay.com/photos/factory\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n",
        "  media/pixabay/sea.jpg: {source_url: \"https://pixabay.com/photos/sea\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n",
        "  media/pixabay/street.jpg: {source_url: \"https://pixabay.com/photos/street\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n",
    ];
    if idx.contains("provenance:\n") {
        let pos = idx.find("provenance:\n").unwrap() + "provenance:\n".len();
        let mut ins = String::new();
        for r in rows {
            ins.push_str(r);
        }
        idx.insert_str(pos, &ins);
    } else {
        idx.push_str("provenance:\n");
        for r in rows {
            idx.push_str(r);
        }
    }
    std::fs::write(dir.join("media/index.yaml"), idx).unwrap();
    // 3 张图：jpg 入库会被 probe 拒绝（无时长），所以静帧不走 ingest——
    // 测试按收集器口径落盘：文件进 `media/pixabay/`、`media/images.yaml`
    // 写条目、provenance 行进索引、sidecar JSON 随文件保存。收集器本身
    // （B 路 `clip collect` 写 images.yaml）尚未落地，这里是它的形状。
    let pix = dir.join("media/pixabay");
    std::fs::create_dir_all(&pix).unwrap();
    for name in ["factory.jpg", "sea.jpg", "street.jpg"] {
        let jpg = pix.join(name);
        make_still(&jpg);
        let sidecar = format!(
            "{{\"source_url\": \"https://pixabay.com/photos/{}\", \"source_platform\": \"pixabay\", \"author\": \"Someone\", \"license\": \"pixabay\", \"license_url\": \"https://pixabay.com/service/license/\", \"attribution\": \"\", \"risk\": \"clean\", \"fetched_at\": \"2026-12-02T00:00:00+08:00\"}}",
            name.strip_suffix(".jpg").unwrap()
        );
        std::fs::write(
            format!("{}.provenance.json", jpg.to_str().unwrap()),
            sidecar,
        )
        .unwrap();
    }
    std::fs::write(
        dir.join("media/images.yaml"),
        "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    w: 320\n    h: 180\n    authorized: true\n  \"img:sea\":\n    src: media/pixabay/sea.jpg\n    desc: {景别: 远, 主体: 海浪, 动作: 拍打, 环境: 海岸}\n    w: 320\n    h: 180\n    authorized: true\n  \"img:street\":\n    src: media/pixabay/street.jpg\n    desc: {景别: 全, 主体: 街道, 动作: 车流, 环境: 白天}\n    w: 320\n    h: 180\n    authorized: true\n",
    )
    .unwrap();
    // 图片 Generate 命中程序外落盘的 img:factory；再编译、导出，全通。
    let p = propose(
        &dir,
        tag,
        &[gen_op(
            "image",
            serde_json::json!({"subject": "工厂"}),
            "S2.b1.visual[1]",
        )],
    );
    assert_eq!(p["status"], "proposed");
    let id = p["id"].as_str().unwrap().to_string();
    let items = items_of(&stored_proposal(&dir, &id));
    assert_eq!(items[0]["status"], "library_hit");
    assert!(
        items[0]["detail"]
            .as_str()
            .unwrap()
            .contains("命中 img:factory"),
        "{}",
        items[0]
    );
    let out = run_clip(&dir, &["compile", dir.to_str().unwrap(), "--json"]);
    assert!(
        out.status.success(),
        "compile 应成功：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run_clip(&dir, &["export", dir.to_str().unwrap(), "--json"]);
    assert!(
        out.status.success(),
        "export 应成功：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.join("build/export.otio").exists(), "应产出 OTIO");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir(tag)).ok();
}

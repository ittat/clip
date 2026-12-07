//! `clip execute` 的端到端测试：真跑二进制子进程，去掉密钥，不调网络。
//!
//! 测试库复用 `generate_cli.rs` 的 `write_test_library` 同款最小库
//! （9 镜头 + 3 配乐 + 3 张图，provenance 全 clean）。
//! 漂移类测试（景别冲突、条目删除、缺 provenance）在 commit 后改库文件，
//! 模拟 commit 之后库变了的真实漂移——propose 时的硬过滤会把明确冲突的
//! 景别提前拦下，所以这类拒绝只能在 commit 后漂移出来，不走 propose 造。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "clip-execute-cli-test-{tag}-{}",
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
        "shots:\n  \"shot:A.1\": {src: media/a.mp4, in: 0s, out: 20s, desc: {景别: 中, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.9}\n  \"shot:A.2\": {src: media/a.mp4, in: 20s, out: 40s, desc: {景别: 近, 主体: 主持人, 动作: 讲述, 环境: 演播室}, focus: 0.88}\n  \"shot:B.2\": {src: media/b.mp4, in: 3s, out: 5.5s, desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}, focus: 0.8}\n  \"shot:B.3\": {src: media/b.mp4, in: 12s, out: 18s, desc: {景别: 近, 主体: 报表, 动作: 翻页, 环境: 办公室}, focus: 0.92}\n  \"shot:C.1\": {src: media/c.mp4, in: 0s, out: 5s, desc: {景别: 远, 主体: 废弃工厂, 动作: 静止, 环境: 荒野}}\n  \"shot:C.2\": {src: media/c.mp4, in: 5s, out: 10s, desc: {景别: 全, 主体: 城市, 动作: 俯瞰, 环境: 夜景}}\n  \"shot:C.3\": {src: media/c.mp4, in: 10s, out: 15s, desc: {景别: 近, 主体: 咖啡, 动作: 冒热气, 环境: 桌面}}\n  \"shot:D.1\": {src: media/d.mp4, in: 0s, out: 6s, desc: {景别: 远, 主体: 海浪, 动作: 拍打, 环境: 海岸}}\n  \"shot:D.2\": {src: media/d.mp4, in: 6s, out: 12s, desc: {景别: 全, 主体: 街道, 动作: 车流, 环境: 白天}}\nevents:\n  \"ev:B.2.1\": {shot: \"shot:B.2\", at: 4.48s, kind: action_end}\nmusic:\n  M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}\n  M2: {src: media/m2.wav, bpm: 100, meter: 4, first_bar: 0s, bars: 24}\n  M3: {src: media/m3.wav, bpm: 90, meter: 4, first_bar: 0s, bars: 8}\nmarks: {}\nprovenance:\n  media/a.mp4: {source_url: \"https://pixabay.com/videos/a\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/b.mp4: {source_url: \"https://pixabay.com/videos/b\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/c.mp4: {source_url: \"https://pixabay.com/videos/c\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/d.mp4: {source_url: \"https://pixabay.com/videos/d\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m1.wav: {source_url: \"https://pixabay.com/music/m1\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m2.wav: {source_url: \"https://pixabay.com/music/m2\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/m3.wav: {source_url: \"https://pixabay.com/music/m3\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/factory.jpg: {source_url: \"https://pixabay.com/photos/factory\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/sea.jpg: {source_url: \"https://pixabay.com/photos/sea\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n  media/pixabay/street.jpg: {source_url: \"https://pixabay.com/photos/street\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("media/images.yaml"),
        "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    w: 1920\n    h: 1080\n    authorized: true\n  \"img:sea\":\n    src: media/pixabay/sea.jpg\n    desc: {景别: 远, 主体: 海浪, 动作: 拍打, 环境: 海岸}\n    w: 1920\n    h: 1080\n    authorized: true\n  \"img:street\":\n    src: media/pixabay/street.jpg\n    desc: {景别: 全, 主体: 街道, 动作: 车流, 环境: 白天}\n    w: 1920\n    h: 1080\n    authorized: true\n",
    )
    .unwrap();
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

fn gen_op(kind: &str, spec: serde_json::Value, slot: &str) -> serde_json::Value {
    serde_json::json!({"op": "generate", "kind": kind, "spec": spec, "slot": slot})
}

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

fn execute(dir: &Path, extra: &[&str]) -> std::process::Output {
    let mut args = vec!["execute", dir.to_str().unwrap()];
    args.extend_from_slice(extra);
    run_clip(dir, &args)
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

fn lock_file(dir: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(dir.join("locks/generate.lock.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn execute_library_hit_end_to_end() {
    let dir = fresh_dir("hit-e2e");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "hit-e2e",
        &[
            gen_op(
                "image",
                serde_json::json!({"subject": "工厂", "action": "静止", "environment": "黄昏", "framing": "远景"}),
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
    let id = p["id"].as_str().unwrap().to_string();
    let c = commit(&dir, &id);
    assert_eq!(c["status"], "applied");
    let out = execute_ok(&dir, &[]);
    // 三条都锁定。
    assert!(out.contains("gen:img.S2.1 locked"), "{out}");
    assert!(out.contains("gen:vid.S2.2 locked"), "{out}");
    assert!(out.contains("gen:mus.S2 locked"), "{out}");
    assert!(
        out.contains("锁定 3 条（引用已写入 3 条，引用未写入 0 条），跳过 0 条，拒绝 0 条"),
        "{out}"
    );
    // 锁落盘：{entries, format} + 末尾换行；三条记录齐全。
    let lock_text = std::fs::read_to_string(dir.join("locks/generate.lock.json")).unwrap();
    assert!(lock_text.ends_with('\n'), "锁文件须以换行结尾");
    let lock = serde_json::from_str::<serde_json::Value>(&lock_text).unwrap();
    assert_eq!(lock["format"], 1);
    let entries = lock["entries"].as_object().unwrap();
    assert_eq!(entries.len(), 3, "{lock}");
    // image 锁记录字段齐全（U22 的字段表）。
    let img = &entries["gen:img.S2.1"];
    assert_eq!(img["provider"], "lib-image");
    assert_eq!(
        img["model"], "lib-image",
        "model 取 fingerprint 的 model 段（包 id）"
    );
    assert_eq!(img["kind"], "image");
    assert_eq!(img["slot"], "S2.b1.visual[1]");
    assert_eq!(img["entry_ref"], "img:factory");
    assert_eq!(img["created_by"], "human");
    assert_eq!(img["pick"], 1);
    let entry_hash = img["entry_hash"].as_str().unwrap();
    assert_eq!(
        entry_hash.len(),
        16,
        "entry_hash 是 FNV-1a 16 位 hex：{entry_hash}"
    );
    assert!(entry_hash.chars().all(|c| c.is_ascii_hexdigit()));
    let lib_version = img["library_version"].as_str().unwrap();
    assert_eq!(lib_version.len(), 16, "library_version 是 FNV-1a 16 位 hex");
    // 来源快照 8 字段全量（content_id 缺省时不带）。
    let prov = &img["provenance"];
    assert_eq!(prov["source_url"], "https://pixabay.com/photos/factory");
    assert_eq!(prov["source_platform"], "pixabay");
    assert_eq!(prov["author"], "Someone");
    assert_eq!(prov["license"], "pixabay");
    assert_eq!(prov["risk"], "clean");
    assert_eq!(prov["fetched_at"], "2026-12-02T00:00:00+08:00");
    assert!(
        prov.get("content_id").is_none(),
        "无 content_id 时不带该字段"
    );
    // check 记录：D103——测试环境无 Magpie 密钥，spec 向量算不出，
    // 语义比对降级警告（verdict "warn"、各字段 null、总分 0），仍锁定；
    // 阈值 650 写进去了（D103 已校准）。语义 Pass 路径由 generate_check.rs
    // 的固定向量单测与 second live 覆盖。
    let check = &img["check"];
    assert_eq!(check["kind"], "image");
    assert_eq!(check["verdict"], "warn");
    assert_eq!(check["threshold_permille"], 650);
    assert_eq!(check["total_permille"], 0);
    assert!(check["subject_permille"].is_null(), "{check}");
    assert!(
        check["note"].as_str().unwrap().contains("无语义向量"),
        "{check}"
    );
    assert_eq!(
        check["spec_fields"],
        serde_json::json!(["subject", "action", "environment", "framing"])
    );
    // video 锁记录：D70，入库结果即检查结果。
    let vid = &entries["gen:vid.S2.2"];
    assert_eq!(vid["entry_ref"], "shot:D.1");
    assert_eq!(vid["check"]["verdict"], "pass");
    assert_eq!(vid["check"]["note"], "入库结果即检查结果（D70）");
    // music 锁记录：节拍通过 + 响度 Incomplete（不阻塞锁定）。
    let mus = &entries["gen:mus.S2"];
    assert_eq!(mus["entry_ref"], "M1");
    assert_eq!(mus["check"]["verdict"], "incomplete");
    assert_eq!(mus["check"]["required_bars"], 15);
    assert_eq!(mus["check"]["actual_bars"], 16);
    assert_eq!(mus["check"]["loudness"], "not_measured");
    assert!(
        mus["check"]["note"]
            .as_str()
            .unwrap()
            .contains("响度未实测"),
        "{}",
        mus["check"]
    );
    // 同一库版本：三条的 library_version 相同（同一份 index + images 字节）。
    assert_eq!(img["library_version"], vid["library_version"]);
    assert_eq!(img["library_version"], mus["library_version"]);
    // generators.yaml：三条 lock_ref 都是指针，不再为 null；占位卡全删。
    let gens = generators(&dir);
    for (gid, want) in [
        ("gen:img.S2.1", "locks/generate.lock.json#gen:img.S2.1"),
        ("gen:vid.S2.2", "locks/generate.lock.json#gen:vid.S2.2"),
        ("gen:mus.S2", "locks/generate.lock.json#gen:mus.S2"),
    ] {
        assert_eq!(gen_entry(&gens, gid)["lock_ref"], want, "{gens}");
    }
    assert_eq!(
        gens["placeholders"].as_array().unwrap().len(),
        0,
        "锁定的占位卡已删：{gens}"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("hit-e2e")).ok();
}

#[test]
fn execute_one_sentence_spec_passes_when_subject_matches() {
    let dir = fresh_dir("one-sentence");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "one-sentence",
        &[gen_op(
            "image",
            serde_json::json!({"subject": "工厂"}),
            "S2.b1.visual[1]",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    let out = execute_ok(&dir, &[]);
    // D100：一句话 spec 只比写了的字段——未指定字段记 null，不编 0 分。
    // D103：测试环境无 Magpie 密钥，spec 向量算不出，语义比对降级警告、
    // 仍锁定（verdict "warn"、总分 0）；语义 Pass 路径由 generate_check.rs
    // 的固定向量单测与 second live 覆盖。
    assert!(out.contains("gen:img.S2.1 locked"), "{out}");
    assert!(out.contains("警告"), "{out}");
    let lock = lock_file(&dir);
    let check = &lock["entries"]["gen:img.S2.1"]["check"];
    assert_eq!(check["verdict"], "warn");
    assert_eq!(check["threshold_permille"], 650);
    assert_eq!(check["total_permille"], 0);
    assert!(check["subject_permille"].is_null(), "{check}");
    assert!(check["action_permille"].is_null(), "{check}");
    assert!(check["environment_permille"].is_null(), "{check}");
    // spec 只提供了 subject：check 里记明，供人分辨“未指定”与“不匹配”。
    assert_eq!(check["spec_fields"], serde_json::json!(["subject"]));
    // 占位卡已删（锁定即解决）。
    assert!(placeholder(&generators(&dir), "gen:img.S2.1").is_none());
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("one-sentence")).ok();
}

#[test]
fn execute_image_framing_conflict_refused() {
    let dir = fresh_dir("framing-conflict");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "framing-conflict",
        &[gen_op(
            "image",
            serde_json::json!({"subject": "工厂", "framing": "远景"}),
            "S2.b1.visual[1]",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    // commit 后漂移：重跑入库把 img:factory 的景别改成特写（VLM 重写描述）。
    let images = std::fs::read_to_string(dir.join("media/images.yaml")).unwrap();
    let images = images.replace(
        "desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}",
        "desc: {景别: 特写, 主体: 工厂, 动作: 静止, 环境: 黄昏}",
    );
    std::fs::write(dir.join("media/images.yaml"), images).unwrap();
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:img.S2.1 refused"), "{out}");
    assert!(out.contains("景别冲突"), "{out}");
    assert!(
        out.contains("锁定 0 条（引用已写入 0 条，引用未写入 0 条），跳过 0 条，拒绝 1 条"),
        "{out}"
    );
    // 不写锁、不删占位卡；占位卡 reason 更新、state 保持 generating。
    assert!(!dir.join("locks/generate.lock.json").exists());
    let gens = generators(&dir);
    let entry = gen_entry(&gens, "gen:img.S2.1");
    assert!(entry["lock_ref"].is_null(), "{gens}");
    assert_eq!(entry["check"]["verdict"], "refused");
    assert_eq!(entry["check"]["framing"], "conflict");
    assert_eq!(entry["check"]["threshold_permille"], 650);
    let ph = placeholder(&gens, "gen:img.S2.1").expect("占位卡应还在");
    assert_eq!(
        ph["state"], "generating",
        "拒绝锁定不改 state，仍是未解决的占位卡"
    );
    assert!(
        ph["reason"].as_str().unwrap().contains("景别冲突"),
        "{}",
        ph["reason"]
    );
    // 再次执行得同一结果、文件不再重复写（确定性）。
    let before = std::fs::read_to_string(dir.join("generators.yaml")).unwrap();
    let out2 = execute_ok(&dir, &[]);
    assert!(out2.contains("gen:img.S2.1 refused"), "{out2}");
    assert_eq!(
        std::fs::read_to_string(dir.join("generators.yaml")).unwrap(),
        before,
        "拒绝重跑不再写文件"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("framing-conflict")).ok();
}

#[test]
fn execute_music_first_bar_counts_toward_duration() {
    let dir = fresh_dir("first-bar-counts");
    write_test_library(&dir);
    // M1 的 first_bar 改成 2s：总长 16×2+2=34 秒，propose 按总长命中（≥33 秒）；
    // execute 与 propose 同一口径（2026-12-02，原则⑤⑦）：所需小节数先减 first_bar
    // 再 ceil，33 秒需 ceil((33-2)/2)=16 小节，实有 16 小节 → 锁定，不再拒绝。
    let idx = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
    let idx = idx.replace(
        "M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 0s, bars: 16}",
        "M1: {src: media/m1.wav, bpm: 120, meter: 4, first_bar: 2s, bars: 16}",
    );
    std::fs::write(dir.join("media/index.yaml"), idx).unwrap();
    let p = propose(
        &dir,
        "first-bar-counts",
        &[gen_op(
            "music",
            serde_json::json!({"mood": "轻快", "duration": "33-120"}),
            "S2",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:mus.S2 locked"), "{out}");
    assert!(out.contains("16 小节 ≥ 需 16 小节"), "{out}");
    assert!(
        out.contains("锁定 1 条（引用已写入 1 条，引用未写入 0 条），跳过 0 条，拒绝 0 条"),
        "{out}"
    );
    // 锁落盘：lock_ref 写成指针、占位卡已删。
    let lock = lock_file(&dir);
    let mus = &lock["entries"]["gen:mus.S2"];
    assert_eq!(mus["entry_ref"], "M1");
    // 响度未实测（U13）故 verdict 是 incomplete，不阻塞锁定。
    assert_eq!(mus["check"]["verdict"], "incomplete");
    assert_eq!(mus["check"]["required_bars"], 16);
    assert_eq!(mus["check"]["actual_bars"], 16);
    let gens = generators(&dir);
    assert_eq!(
        gen_entry(&gens, "gen:mus.S2")["lock_ref"],
        "locks/generate.lock.json#gen:mus.S2",
        "{gens}"
    );
    assert!(
        placeholder(&gens, "gen:mus.S2").is_none(),
        "锁定的占位卡已删：{gens}"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("first-bar-counts")).ok();
}

#[test]
fn execute_library_miss_skipped_and_file_untouched() {
    let dir = fresh_dir("miss-skip");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "miss-skip",
        &[gen_op(
            "image",
            serde_json::json!({"subject": "火星表面行走"}),
            "S2.b1.visual[1]",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    let before = std::fs::read(dir.join("generators.yaml")).unwrap();
    // --json 输出同款 JSON。
    let out = execute_ok(&dir, &["--json"]);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["status"], "ok");
    assert_eq!(v["results"][0]["id"], "gen:img.S2.1");
    assert_eq!(v["results"][0]["result"], "skipped");
    assert!(v["results"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("library_miss"));
    assert_eq!(v["skipped"], 1);
    assert_eq!(v["locked"], 0);
    assert_eq!(v["refused"], 0);
    // miss 项跳过：lock_ref 保持 null、文件一字节不动、不建锁文件。
    assert_eq!(std::fs::read(dir.join("generators.yaml")).unwrap(), before);
    assert!(!dir.join("locks/generate.lock.json").exists());
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("miss-skip")).ok();
}

#[test]
fn execute_only_id_and_second_run_idempotent() {
    let dir = fresh_dir("idempotent");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "idempotent",
        &[
            gen_op(
                "image",
                serde_json::json!({"subject": "工厂", "action": "静止", "environment": "黄昏", "framing": "远景"}),
                "S2.b1.visual[1]",
            ),
            gen_op(
                "video",
                serde_json::json!({"subject": "海浪"}),
                "S2.b2.visual[0]",
            ),
        ],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    // --id 只执行指定的一条。
    let out = execute_ok(&dir, &["--id", "gen:img.S2.1"]);
    assert!(out.contains("gen:img.S2.1 locked"), "{out}");
    assert!(!out.contains("gen:vid.S2.2"), "{out}");
    let gens = generators(&dir);
    assert!(
        gen_entry(&gens, "gen:img.S2.1")["lock_ref"].is_string(),
        "{gens}"
    );
    assert!(
        gen_entry(&gens, "gen:vid.S2.2")["lock_ref"].is_null(),
        "{gens}"
    );
    assert!(
        placeholder(&gens, "gen:vid.S2.2").is_some(),
        "未执行的占位卡还在"
    );
    // 全部执行，再跑一次：两次跑完 generators.yaml 与锁文件字节完全一致。
    execute_ok(&dir, &[]);
    let gens_after_first = std::fs::read(dir.join("generators.yaml")).unwrap();
    let lock_after_first = std::fs::read(dir.join("locks/generate.lock.json")).unwrap();
    let out2 = execute_ok(&dir, &[]);
    assert!(out2.contains("gen:img.S2.1 skipped"), "{out2}");
    assert!(out2.contains("gen:vid.S2.2 skipped"), "{out2}");
    assert_eq!(
        std::fs::read(dir.join("generators.yaml")).unwrap(),
        gens_after_first,
        "二次执行不写 generators.yaml"
    );
    assert_eq!(
        std::fs::read(dir.join("locks/generate.lock.json")).unwrap(),
        lock_after_first,
        "二次执行不写锁文件"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("idempotent")).ok();
}

#[test]
fn execute_video_entry_deleted_is_stale_ref() {
    let dir = fresh_dir("stale-ref");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "stale-ref",
        &[gen_op(
            "video",
            serde_json::json!({"subject": "海浪"}),
            "S2.b2.visual[0]",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    // commit 后库条目被删（模拟 drop_src）。
    let idx = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
    let line = "  \"shot:D.1\": {src: media/d.mp4, in: 0s, out: 6s, desc: {景别: 远, 主体: 海浪, 动作: 拍打, 环境: 海岸}}\n";
    assert!(idx.contains(line), "夹具应含 shot:D.1 行");
    let idx = idx.replace(line, "");
    std::fs::write(dir.join("media/index.yaml"), idx).unwrap();
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:vid.S2.2 refused"), "{out}");
    assert!(out.contains("库条目已删"), "{out}");
    assert!(!dir.join("locks/generate.lock.json").exists());
    let gens = generators(&dir);
    let entry = gen_entry(&gens, "gen:vid.S2.2");
    assert!(entry["lock_ref"].is_null(), "{gens}");
    assert_eq!(entry["check"]["verdict"], "refused");
    let ph = placeholder(&gens, "gen:vid.S2.2").expect("占位卡应还在");
    assert_eq!(ph["state"], "stale_ref", "库条目已删 → 占位卡改 stale_ref");
    assert_eq!(ph["reason"], "库条目已删");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("stale-ref")).ok();
}

#[test]
fn execute_missing_provenance_refused() {
    let dir = fresh_dir("missing-prov");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "missing-prov",
        &[gen_op(
            "image",
            serde_json::json!({"subject": "工厂"}),
            "S2.b1.visual[1]",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    // commit 后 provenance 行丢了（数据损坏）：拒绝锁定，不编造快照。
    let idx = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
    let line = "  media/pixabay/factory.jpg: {source_url: \"https://pixabay.com/photos/factory\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"https://pixabay.com/service/license/\", attribution: \"\", risk: clean, fetched_at: \"2026-12-02T00:00:00+08:00\"}\n";
    assert!(idx.contains(line), "夹具应含 factory.jpg 的 provenance 行");
    let idx = idx.replace(line, "");
    std::fs::write(dir.join("media/index.yaml"), idx).unwrap();
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:img.S2.1 refused"), "{out}");
    assert!(out.contains("缺 provenance 行"), "{out}");
    assert!(!dir.join("locks/generate.lock.json").exists());
    let gens = generators(&dir);
    assert!(gen_entry(&gens, "gen:img.S2.1")["lock_ref"].is_null());
    let ph = placeholder(&gens, "gen:img.S2.1").expect("占位卡应还在");
    assert_eq!(
        ph["state"], "generating",
        "缺 provenance 是数据损坏，state 不改 stale_ref"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("missing-prov")).ok();
}

#[test]
fn execute_no_generators_yaml_exits_zero() {
    let dir = fresh_dir("no-gens");
    write_test_library(&dir);
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("没有待执行的 generate 条目"), "{out}");
    assert!(!dir.join("locks/generate.lock.json").exists());
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("no-gens")).ok();
}

#[test]
fn execute_backfills_deleted_ref_for_locked_entry() {
    // D104：已锁定条目再次 execute 时，content.yaml 里被手删的引用要补写；
    // 补写后再次 execute 仍跳过幂等（引用已在）。
    let dir = fresh_dir("backfill");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "backfill",
        &[gen_op(
            "image",
            serde_json::json!({"subject": "工厂", "action": "静止", "environment": "黄昏", "framing": "远景"}),
            "S2.b1.visual[1]",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:img.S2.1 locked"), "{out}");
    let content = std::fs::read_to_string(dir.join("content.yaml")).unwrap();
    assert!(content.contains("{gen: \"gen:img.S2.1\""), "{content}");
    // 手删引用、恢复成原图片 id（模拟用户改回去了）。
    let content = content.replace("{gen: \"gen:img.S2.1\"", "{image: img:factory");
    std::fs::write(dir.join("content.yaml"), &content).unwrap();
    let out2 = execute_ok(&dir, &[]);
    assert!(out2.contains("gen:img.S2.1 backfilled"), "{out2}");
    assert!(out2.contains("补写引用 1 条"), "{out2}");
    let content = std::fs::read_to_string(dir.join("content.yaml")).unwrap();
    assert!(content.contains("{gen: \"gen:img.S2.1\""), "{content}");
    // 旧值照记进条目 replaced（D88 同款）。
    let gens = generators(&dir);
    let entry = gen_entry(&gens, "gen:img.S2.1");
    assert_eq!(
        entry["replaced"]["S2.b1.visual[1]"], "img:factory",
        "{entry}"
    );
    // 第三次 execute：引用已在，仍跳过、不再补写。
    let out3 = execute_ok(&dir, &[]);
    assert!(out3.contains("gen:img.S2.1 skipped"), "{out3}");
    assert!(out3.contains("引用已在"), "{out3}");
    assert!(!out3.contains("补写引用"), "{out3}");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("backfill")).ok();
}

#[test]
fn execute_does_not_overwrite_ref_pointing_at_other_entry() {
    // D104：引用已在、但指向另一条目时跳过不覆盖（原则⑤：槽位只有一个主人）。
    let dir = fresh_dir("backfill-other");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "backfill-other",
        &[gen_op(
            "image",
            serde_json::json!({"subject": "工厂", "action": "静止", "environment": "黄昏", "framing": "远景"}),
            "S2.b1.visual[1]",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:img.S2.1 locked"), "{out}");
    let content = std::fs::read_to_string(dir.join("content.yaml")).unwrap();
    let content = content.replace("gen: \"gen:img.S2.1\"", "gen: \"gen:vid.S9.9\"");
    std::fs::write(dir.join("content.yaml"), &content).unwrap();
    let out2 = execute_ok(&dir, &[]);
    assert!(out2.contains("gen:img.S2.1 skipped"), "{out2}");
    assert!(out2.contains("引用已指向 gen:vid.S9.9，不覆盖"), "{out2}");
    assert!(!out2.contains("补写引用"), "{out2}");
    let content = std::fs::read_to_string(dir.join("content.yaml")).unwrap();
    assert!(content.contains("gen: \"gen:vid.S9.9\""), "{content}");
    assert!(!content.contains("gen: \"gen:img.S2.1\""), "{content}");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("backfill-other")).ok();
}

#[test]
fn execute_music_without_music_slot_locks_but_reports_next_step() {
    // D121：段落节拍原本就没有 music 键时，music 条目照常锁定（锁是真的），
    // 但引用无处写、content.yaml 一字不动；输出必须报清下一步，而不是
    // 让“锁定 1 条”看起来像配乐已进片。按指引补上 music 槽位再跑一次，
    // D104 补写把引用写进去，闭环。
    let dir = fresh_dir("d121-no-slot");
    write_test_library(&dir);
    let content = std::fs::read_to_string(dir.join("content.yaml")).unwrap();
    let content = content.replace("    music: {cue: M1, fit: bars}\n", "");
    assert!(!content.contains("music:"), "{content}");
    std::fs::write(dir.join("content.yaml"), &content).unwrap();
    let p = propose(
        &dir,
        "d121-no-slot",
        &[gen_op(
            "music",
            serde_json::json!({"mood": "轻快", "duration": "30-120"}),
            "S2",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:mus.S2 locked"), "{out}");
    assert!(out.contains("引用未写入"), "{out}");
    assert!(out.contains("没有 music 槽位"), "{out}");
    assert!(out.contains("music: {cue: 配乐 id, fit: bars}"), "{out}");
    assert!(out.contains("再跑 clip execute 补写引用"), "{out}");
    // 锁落了，引用没写：content.yaml 与锁的状态一致（无 gen:mus）。
    let after = std::fs::read_to_string(dir.join("content.yaml")).unwrap();
    assert_eq!(after, content, "引用无处写时 content.yaml 应一字不动");
    assert!(!after.contains("gen:mus"), "{after}");
    assert_eq!(
        lock_file(&dir)["entries"]["gen:mus.S2"]["entry_ref"],
        "M1",
        "锁本身是真的"
    );
    // 第二次 execute：D104 读不到槽位，跳过不补写，但同样报清下一步。
    let out2 = execute_ok(&dir, &[]);
    assert!(out2.contains("gen:mus.S2 skipped"), "{out2}");
    assert!(out2.contains("没有 music 槽位"), "{out2}");
    assert!(out2.contains("再跑 clip execute 补写引用"), "{out2}");
    // 按指引走：在 S2.b1 补上 music 槽位（cue 写锁定的配乐 M1），再跑一次。
    let content = after.replacen(
        "  S2.b1:\n    voice: {narration: \"n:S2.1\", fit: rigid}\n",
        "  S2.b1:\n    voice: {narration: \"n:S2.1\", fit: rigid}\n    music: {cue: M1, fit: bars}\n",
        1,
    );
    assert!(content.contains("music: {cue: M1, fit: bars}"), "{content}");
    std::fs::write(dir.join("content.yaml"), &content).unwrap();
    let out3 = execute_ok(&dir, &[]);
    assert!(out3.contains("gen:mus.S2 backfilled"), "{out3}");
    assert!(out3.contains("补写引用 1 条"), "{out3}");
    let after = std::fs::read_to_string(dir.join("content.yaml")).unwrap();
    assert!(
        after.contains("music: {gen: \"gen:mus.S2\", fit: bars}"),
        "{after}"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("d121-no-slot")).ok();
}

#[test]
fn validate_gen_ref_before_execute_points_to_execute() {
    // D121 顺序陷阱的另一半：content.yaml 里先写了 `{gen:}` 引用、
    // 还没跑 execute 时，validate 不报含糊的格式错误，而是点名
    // “还没锁定”并指去跑 clip execute；跑完 execute 后 validate 通过。
    let dir = fresh_dir("d121-order");
    write_test_library(&dir);
    let p = propose(
        &dir,
        "d121-order",
        &[gen_op(
            "music",
            serde_json::json!({"mood": "轻快", "duration": "30-120"}),
            "S2",
        )],
    );
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    // 手写引用进 S2.b1（模拟 execute 之前就改了 content.yaml）。
    let content = std::fs::read_to_string(dir.join("content.yaml")).unwrap();
    let content = content.replacen(
        "music: {cue: M1, fit: bars}",
        "music: {gen: \"gen:mus.S2\", fit: bars}",
        1,
    );
    std::fs::write(dir.join("content.yaml"), &content).unwrap();
    let out = run_clip(&dir, &["validate", dir.to_str().unwrap()]);
    assert!(
        !out.status.success(),
        "引用未锁定，validate 应失败：{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(stderr.contains("gen:mus.S2"), "{stderr}");
    assert!(stderr.contains("还没锁定"), "{stderr}");
    assert!(stderr.contains("clip execute"), "{stderr}");
    // 跑 execute：锁定 + 引用已在（同 id 重写），再 validate 就通过。
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:mus.S2 locked"), "{out}");
    let out = run_clip(&dir, &["validate", dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "锁定后 validate 应通过：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("d121-order")).ok();
}

/// D127 搭档：一条 video（槽位在，引用写进去）+ 一条 music（段落节拍原本就
/// 没有 music 键，引用无处写）——同一份 content.yaml、同一批 propose/commit。
fn setup_d127(tag: &str) -> PathBuf {
    let dir = fresh_dir(tag);
    write_test_library(&dir);
    // D121 同款前置：删掉 content.yaml 里全部 music 槽位（两处）。
    let content = std::fs::read_to_string(dir.join("content.yaml")).unwrap();
    let content = content.replace("    music: {cue: M1, fit: bars}\n", "");
    assert!(!content.contains("music:"), "{content}");
    std::fs::write(dir.join("content.yaml"), &content).unwrap();
    let p = propose(
        &dir,
        tag,
        &[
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
    let id = p["id"].as_str().unwrap().to_string();
    commit(&dir, &id);
    dir
}

fn result_by_id<'a>(v: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    v["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .unwrap_or_else(|| panic!("results 里找不到 {id}：{v}"))
}

#[test]
fn execute_summary_splits_locked_by_ref_written() {
    // D127(a)：汇总把“锁定”按引用是否写进去拆开，文本与 --json 同款；
    // 引用未写入的条目 id 在汇总行里点名，不藏进“锁定 N 条”里。
    let dir = setup_d127("d127-summary");
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:vid.S2.2 locked"), "{out}");
    assert!(out.contains("gen:mus.S2 locked"), "{out}");
    assert!(out.contains("引用已写入 S2.b2.visual[0]"), "{out}");
    assert!(out.contains("引用未写入"), "{out}");
    assert!(
        out.contains("锁定 2 条（引用已写入 1 条，引用未写入 1 条），跳过 0 条，拒绝 0 条"),
        "{out}"
    );
    assert!(out.contains("引用未写入 1 条：gen:mus.S2"), "{out}");

    // --json：同一批条目在另一份新工程里跑（已锁定再跑会跳过，不再是 locked）。
    let dir2 = setup_d127("d127-summary-json");
    let out = execute_ok(&dir2, &["--json"]);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["status"], "ok");
    assert_eq!(v["locked"], 2);
    assert_eq!(v["locked_ref_written"], 1);
    assert_eq!(v["locked_ref_missing"], 1);
    assert_eq!(
        v["locked_ref_missing_ids"],
        serde_json::json!(["gen:mus.S2"])
    );
    assert_eq!(result_by_id(&v, "gen:vid.S2.2")["ref_written"], true);
    assert_eq!(result_by_id(&v, "gen:mus.S2")["ref_written"], false);
    assert_eq!(v["skipped"], 0);
    assert_eq!(v["refused"], 0);
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("d127-summary")).ok();
    std::fs::remove_dir_all(&dir2).ok();
    std::fs::remove_dir_all(tmp_dir("d127-summary-json")).ok();
}

#[test]
fn validate_warns_orphan_lock_after_execute() {
    // D127(c)：music 锁已建、但 content.yaml 里没有任何槽位引用它——
    // validate 通过（退出 0、不阻塞），但报孤儿警告（文本与 --json 同款）。
    let dir = setup_d127("d127-orphan");
    let out = execute_ok(&dir, &[]);
    assert!(out.contains("gen:mus.S2 locked"), "{out}");
    let vout = run_clip(&dir, &["validate", dir.to_str().unwrap()]);
    assert!(
        vout.status.success(),
        "孤儿条目只告警、不阻塞 validate：stdout={} stderr={}",
        String::from_utf8_lossy(&vout.stdout),
        String::from_utf8_lossy(&vout.stderr)
    );
    let stdout = String::from_utf8_lossy(&vout.stdout).into_owned();
    assert!(stdout.contains("工程有效"), "{stdout}");
    assert!(stdout.contains("警告"), "{stdout}");
    assert!(stdout.contains("gen:mus.S2"), "{stdout}");
    assert!(stdout.contains("孤儿条目"), "{stdout}");
    assert!(stdout.contains("clip execute"), "{stdout}");
    // visual 条目被引用了，不应出现在孤儿警告里。
    assert!(!stdout.contains("gen:vid.S2.2"), "{stdout}");
    let vout = run_clip(&dir, &["validate", dir.to_str().unwrap(), "--json"]);
    assert!(vout.status.success());
    let v: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&vout.stdout)).unwrap();
    assert_eq!(v["status"], "ok");
    let warnings = v["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{v}");
    assert_eq!(warnings[0]["code"], "gen_orphan_lock");
    assert_eq!(warnings[0]["file"], "locks/generate.lock.json");
    assert!(
        warnings[0]["message"]
            .as_str()
            .unwrap()
            .contains("gen:mus.S2"),
        "{v}"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(tmp_dir("d127-orphan")).ok();
}

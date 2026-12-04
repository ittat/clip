//! `clip provenance set / backfill` 的端到端测试：真跑二进制子进程，不调网络。
//! 夹具手写 `media/index.yaml`（无向量库，走实体路）。

use std::path::PathBuf;
use std::process::ExitStatus;

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("clip-prov-cmd-test-{tag}-{}", std::process::id()))
}

fn bin() -> String {
    env!("CARGO_BIN_EXE_clip").to_string()
}

fn run(args: &[&str]) -> std::process::Output {
    std::process::Command::new(bin())
        .args(args)
        .env_remove("MAGPIE_API_KEY")
        .output()
        .unwrap()
}

fn run_provenance(args: &[&str]) -> std::process::Output {
    let mut full = vec!["provenance"];
    full.extend_from_slice(args);
    run(&full)
}

fn run_find(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    let mut full = vec!["find", dir.to_str().unwrap()];
    full.extend_from_slice(args);
    run(&full)
}

fn assert_success(status: ExitStatus, stderr: &str) {
    assert!(status.success(), "应成功：{stderr}");
}

/// 四 src 旧库：a 缺行（user_upload 下）、b 缺行（pixabay 下）、c 旧行
///（license unknown + user_upload）、d 已有 pixabay 行；每 src 一个镜头。
fn old_lib_dir(tag: &str) -> PathBuf {
    let dir = tmp_dir(tag);
    std::fs::create_dir_all(dir.join("media")).unwrap();
    let text = "shots:\n  \"shot:A.1\": {src: media/user_upload/a.mp4, in: 0s, out: 4s, desc: {景别: 近, 主体: 主持人, 动作: 说话, 环境: 演播室}}\n  \"shot:B.1\": {src: media/pixabay/b.mp4, in: 0s, out: 4s, desc: {景别: 近, 主体: 主持人, 动作: 说话, 环境: 演播室}}\n  \"shot:C.1\": {src: media/user_upload/c.mp4, in: 0s, out: 4s, desc: {景别: 近, 主体: 主持人, 动作: 说话, 环境: 演播室}}\n  \"shot:D.1\": {src: media/x/d.mp4, in: 0s, out: 4s, desc: {景别: 近, 主体: 主持人, 动作: 说话, 环境: 演播室}}\nevents: {}\nmusic: {}\nmarks: {}\nsources:\n  media/user_upload/a.mp4: aaaaaaaa\n  media/pixabay/b.mp4: bbbbbbbb\n  media/user_upload/c.mp4: cccccccc\n  media/x/d.mp4: dddddddd\nprovenance:\n  media/user_upload/c.mp4: {source_url: \"\", source_platform: user_upload, author: \"\", license: unknown, license_url: \"\", attribution: \"\", risk: clean, fetched_at: \"2026-12-01T00:00:00+08:00\"}\n  media/x/d.mp4: {source_url: \"\", source_platform: pixabay, author: Someone, license: pixabay, license_url: \"\", attribution: \"\", risk: clean, fetched_at: \"2026-12-01T00:00:00+08:00\"}\n";
    std::fs::write(dir.join("media/index.yaml"), text).unwrap();
    dir
}

fn read_index(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("media/index.yaml")).unwrap()
}

#[test]
fn backfill_fills_upload_missing_migrates_old_and_skips_unknown() {
    // D108：a 补 own/clean 行、c 迁为 own、d 复用、b 跳过不编造。
    let dir = old_lib_dir("backfill");
    let out = run_provenance(&["backfill", dir.to_str().unwrap(), "--json"]);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_success(out.status, &stderr);
    let v: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert_eq!(v["backfilled"], 1, "{v}");
    assert_eq!(v["migrated"], 1, "{v}");
    assert_eq!(v["reused"], 1, "{v}");
    assert_eq!(v["skipped"], 1, "{v}");
    assert_eq!(v["skipped_srcs"][0], "media/pixabay/b.mp4", "{v}");
    let idx = read_index(&dir);
    assert!(idx.contains("media/user_upload/a.mp4: {source_url: \"\", source_platform: user_upload, author: \"\", license: own, license_url: \"\", attribution: \"\", risk: clean, fetched_at: \"\"}"), "{idx}");
    assert!(idx.contains("license: own"), "{idx}");
    assert!(
        !idx.contains("license: unknown"),
        "旧 unknown 行应已迁移：{idx}"
    );
    // 回填后 find：a、c、d 出现（clean），b 仍隐藏（缺行 → unknown）。
    let out = run_find(&dir, &["近景说话"]);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(stdout.contains("shot:A.1"), "{stdout}");
    assert!(stdout.contains("shot:C.1"), "{stdout}");
    assert!(stdout.contains("shot:D.1"), "{stdout}");
    assert!(
        !stdout.contains("shot:B.1"),
        "b 缺来源记录仍须隐藏：{stdout}"
    );
    // 再跑一次：幂等，全复用。
    let out = run_provenance(&["backfill", dir.to_str().unwrap(), "--json"]);
    let v: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert_eq!(v["backfilled"], 0, "{v}");
    assert_eq!(v["migrated"], 0, "{v}");
    assert_eq!(v["reused"], 3, "{v}");
    assert_eq!(v["skipped"], 1, "{v}");
    std::fs::remove_dir_all(&dir).ok();
}

fn copy_dir(src: &std::path::Path, dst: &std::path::Path) {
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

#[test]
fn backfill_on_min_explainer_keeps_d46() {
    // D108/D46：手写夹具无 sources、无 provenance——镜头在 media/ 根下，
    // 全跳过；默认 find 仍返回空 + warning 有数。
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../golden/fixtures/min_explainer");
    let dir = tmp_dir("minexpl");
    copy_dir(&fixture, &dir);
    let out = run_provenance(&["backfill", dir.to_str().unwrap(), "--json"]);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_success(out.status, &stderr);
    let v: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert_eq!(v["backfilled"], 0, "{v}");
    assert_eq!(v["migrated"], 0, "{v}");
    assert_eq!(v["skipped"], 3, "{v}"); // media/a.mp4、media/b.mp4、media/m1.wav
    let out = run_find(&dir, &["主持人"]);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(stdout.contains("没有找到候选镜头或图片"), "{stdout}");
    assert!(stdout.contains("隐藏了 4 个镜头"), "{stdout}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn set_rewrites_risk_and_keeps_other_tables_byte_stable() {
    // D107：改 license + attribution 后 risk 重算为 attribution；
    // shots 表逐字节不变；fetched_at 保留。
    let dir = old_lib_dir("set");
    let before = read_index(&dir);
    let shots_before = before.split("events:").next().unwrap().to_string();
    let out = run_provenance(&[
        "set",
        dir.to_str().unwrap(),
        "media/user_upload/c.mp4",
        "--license",
        "cc-by",
        "--attribution",
        "Someone",
        "--json",
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_success(out.status, &stderr);
    let v: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert_eq!(v["src"], "media/user_upload/c.mp4", "{v}");
    assert_eq!(v["risk"], "attribution", "{v}");
    assert_eq!(
        v["changed"],
        serde_json::json!(["license", "attribution"]),
        "{v}"
    );
    let after = read_index(&dir);
    assert!(after.contains("license: cc-by"), "{after}");
    assert!(after.contains("attribution: Someone"), "{after}");
    assert!(after.contains("risk: attribution"), "{after}");
    assert!(
        after.contains("fetched_at: \"2026-12-01T00:00:00+08:00\""),
        "{after}"
    );
    let shots_after = after.split("events:").next().unwrap();
    assert_eq!(shots_before, shots_after, "shots 表须逐字节不变");
    // 该镜头仍可召回（attribution 档默认出现），署名进理由。
    let out = run_find(&dir, &["近景说话"]);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(stdout.contains("shot:C.1"), "{stdout}");
    assert!(stdout.contains("attribution（须署名）"), "{stdout}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn set_creates_row_for_image_src_without_reanalysis() {
    // D107：images.yaml 的 src 无 provenance 行时，set 建新行并填 fetched_at；
    // images.yaml 本身不动（不重算描述/向量）。
    let dir = tmp_dir("setimg");
    std::fs::create_dir_all(dir.join("media")).unwrap();
    std::fs::write(
        dir.join("media/index.yaml"),
        "shots: {}\nevents: {}\nmusic: {}\nmarks: {}\nsources:\n  media/user_upload/sea.jpg: eeeeeeee\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("media/images.yaml"),
        "images:\n  img:sea: {src: media/user_upload/sea.jpg, desc: {景别: 远, 主体: 大海, 动作: 静止, 环境: 海边}, w: 720, h: 1280}\n",
    )
    .unwrap();
    let images_before = std::fs::read_to_string(dir.join("media/images.yaml")).unwrap();
    let out = run_provenance(&[
        "set",
        dir.to_str().unwrap(),
        "media/user_upload/sea.jpg",
        "--author",
        "Someone",
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_success(out.status, &stderr);
    let idx = read_index(&dir);
    assert!(idx.contains("author: Someone"), "{idx}");
    assert!(
        idx.contains("license: unknown"),
        "未给 license 时缺省 unknown：{idx}"
    );
    assert!(
        idx.contains("risk: unknown"),
        "license unknown → risk unknown：{idx}"
    );
    assert!(
        !idx.contains("fetched_at: \"\""),
        "新行 fetched_at 须填时间：{idx}"
    );
    let images_after = std::fs::read_to_string(dir.join("media/images.yaml")).unwrap();
    assert_eq!(images_before, images_after, "images.yaml 须不动");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn set_rejects_unknown_src_empty_changes_and_bad_enum() {
    // D107：src 不在索引里、一个字段都不给、非法 license —— 都是输入错误退出 2。
    let dir = old_lib_dir("seterr");
    let out = run_provenance(&[
        "set",
        dir.to_str().unwrap(),
        "media/nope.mp4",
        "--license",
        "cc0",
    ]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run_provenance(&["set", dir.to_str().unwrap(), "media/user_upload/c.mp4"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run_provenance(&[
        "set",
        dir.to_str().unwrap(),
        "media/user_upload/c.mp4",
        "--license",
        "mit",
    ]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn find_warns_on_hand_edited_risk_without_blocking() {
    // D109：存盘 risk 被手改（license cc-by + 有署名 → 应为 attribution，
    // 存盘写 clean）：find 成功、候选照常出现（存盘值胜出）、warning 带两边的值。
    let dir = tmp_dir("riskwarn");
    std::fs::create_dir_all(dir.join("media")).unwrap();
    std::fs::write(
        dir.join("media/index.yaml"),
        "shots:\n  \"shot:N.1\": {src: media/a.mp4, in: 0s, out: 4s, desc: {景别: 近, 主体: 主持人, 动作: 说话, 环境: 演播室}}\nevents: {}\nmusic: {}\nmarks: {}\nsources:\n  media/a.mp4: aaaaaaaa\nprovenance:\n  media/a.mp4: {source_url: \"\", source_platform: incompetech, author: \"Kevin MacLeod\", license: cc-by, license_url: \"\", attribution: \"Kevin MacLeod\", risk: clean, fetched_at: \"\"}\n",
    )
    .unwrap();
    let out = run_find(&dir, &["近景说话"]);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "find 不应阻塞：{stdout}");
    assert!(
        stdout.contains("shot:N.1"),
        "存盘 risk=clean 的候选照常出现：{stdout}"
    );
    assert!(stdout.contains("media/a.mp4"), "{stdout}");
    assert!(stdout.contains("存盘 risk `clean`"), "{stdout}");
    assert!(stdout.contains("推导的 `attribution`"), "{stdout}");
    assert!(stdout.contains("clip provenance set"), "{stdout}");
    std::fs::remove_dir_all(&dir).ok();
}

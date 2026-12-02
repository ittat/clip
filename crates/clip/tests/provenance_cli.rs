//! `clip find --include-unknown` 与 D46 回归的端到端测试：真跑二进制子进程，
//! 去掉密钥，不调网络。夹具手写 `media/index.yaml`（无向量库，走实体路）。

use std::path::PathBuf;

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("clip-prov-cli-test-{tag}-{}", std::process::id()))
}

/// 三镜头索引：同一描述、不同授权档（clean / attribution / unknown），各在不同 src。
fn risk_dir(tag: &str, with_provenance: bool) -> PathBuf {
    let dir = tmp_dir(tag);
    std::fs::create_dir_all(dir.join("media")).unwrap();
    let mut text = "shots:\n  \"shot:N.1\": {src: media/a.mp4, in: 0s, out: 4s, desc: {景别: 近, 主体: 主持人, 动作: 说话, 环境: 演播室}}\n  \"shot:N.2\": {src: media/b.mp4, in: 0s, out: 4s, desc: {景别: 近, 主体: 主持人, 动作: 说话, 环境: 演播室}}\n  \"shot:N.3\": {src: media/c.mp4, in: 0s, out: 4s, desc: {景别: 近, 主体: 主持人, 动作: 说话, 环境: 演播室}}\nevents: {}\nmusic: {}\nmarks: {}\n".to_string();
    if with_provenance {
        text.push_str("provenance:\n  media/a.mp4: {source_url: \"\", source_platform: pixabay, author: \"\", license: pixabay, license_url: \"\", attribution: \"\", risk: clean, fetched_at: \"\"}\n  media/b.mp4: {source_url: \"\", source_platform: incompetech, author: \"Kevin MacLeod\", license: cc-by, license_url: \"\", attribution: \"Kevin MacLeod\", risk: attribution, fetched_at: \"\"}\n  media/c.mp4: {source_url: \"\", source_platform: x, author: \"\", license: unknown, license_url: \"\", attribution: \"\", risk: unknown, fetched_at: \"\"}\n");
    }
    std::fs::write(dir.join("media/index.yaml"), text).unwrap();
    dir
}

fn run_find(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    let bin = env!("CARGO_BIN_EXE_clip");
    std::process::Command::new(bin)
        .arg("find")
        .arg(dir.to_str().unwrap())
        .args(args)
        .env_remove("MAGPIE_API_KEY")
        .output()
        .unwrap()
}

#[test]
fn find_default_hides_unknown_and_flags_attribution() {
    let dir = risk_dir("risk", true);
    let out = run_find(&dir, &["近景说话"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("shot:N.1"), "{stdout}");
    assert!(stdout.contains("shot:N.2"), "{stdout}");
    assert!(!stdout.contains("shot:N.3"), "unknown 默认须隐藏：{stdout}");
    // clean 档候选卡写来源，attribution 档注明须署名（D33）。
    assert!(stdout.contains("来源：pixabay · clean"), "{stdout}");
    assert!(stdout.contains("attribution（须署名）"), "{stdout}");
    // --json：候选带 risk / source_platform / attribution 字段。
    let out = run_find(&dir, &["近景说话", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let cands = v["candidates"].as_array().unwrap();
    assert_eq!(cands.len(), 2);
    assert_eq!(cands[0]["risk"], "clean");
    assert_eq!(cands[1]["risk"], "attribution");
    assert_eq!(cands[1]["source_platform"], "incompetech");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn find_include_unknown_shows_unknown_with_flag() {
    let dir = risk_dir("include", true);
    let out = run_find(&dir, &["近景说话", "--include-unknown"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("shot:N.3"), "{stdout}");
    assert!(
        stdout.contains("risk=unknown"),
        "unknown 候选须注明风险（D34）：{stdout}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn find_no_provenance_fixture_returns_empty_with_counted_warning() {
    // D46 回归：无 provenance 夹具 + 默认 find → 返回空 + warning 有数；
    // --include-unknown 后镜头回来（不是错误，退出码 0）。
    let dir = risk_dir("d46", false);
    let out = run_find(&dir, &["近景说话"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("没有找到候选镜头"), "{stdout}");
    assert!(stdout.contains("隐藏了 3 个镜头"), "{stdout}");
    let out = run_find(&dir, &["近景说话", "--include-unknown"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("shot:N.1"), "{stdout}");
    assert!(
        !stdout.contains("隐藏了"),
        "显式包含时不应再报隐藏：{stdout}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

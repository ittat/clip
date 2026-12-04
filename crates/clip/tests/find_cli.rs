//! `clip find` 的端到端测试：真跑二进制子进程，去掉密钥，不调网络。
//!
//! 集成测试才能拿到 `CARGO_BIN_EXE_clip`（bin 自身的单测里没有这个变量）。
//! 临时目录手写 `media/index.yaml` + 按 `vectors.rs` 的二进制格式手写
//! `media/vectors.bin`（canned 向量，同模型同维度），不依赖 bin 内部的
//! 任何辅助函数。

use std::path::PathBuf;

const EMB_MODEL_ID: &str = "openrouter/qwen/qwen3-embedding-8b";
const EMB_DIM: usize = 4096;

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("clip-find-cli-test-{tag}-{}", std::process::id()))
}

/// 两镜头索引 + canned 向量库：近景说话 / 远景城市。
fn two_shot_dir(tag: &str) -> PathBuf {
    let dir = tmp_dir(tag);
    std::fs::create_dir_all(dir.join("media")).unwrap();
    std::fs::write(
        dir.join("media/index.yaml"),
        "shots:\n  \"shot:N.1\": {src: media/a.mp4, in: 0s, out: 4s, desc: {景别: 近, 主体: 主持人, 动作: 说话, 环境: 演播室}}\n  \"shot:F.1\": {src: media/b.mp4, in: 0s, out: 6s, desc: {景别: 远, 主体: 城市, 动作: 车流, 环境: 夜景}}\nevents: {}\nmusic: {}\nmarks: {}\nprovenance:\n  media/a.mp4: {source_url: \"\", source_platform: pixabay, author: \"\", license: pixabay, license_url: \"\", attribution: \"\", risk: clean, fetched_at: \"\"}\n  media/b.mp4: {source_url: \"\", source_platform: pixabay, author: \"\", license: pixabay, license_url: \"\", attribution: \"\", risk: clean, fetched_at: \"\"}\n",
    )
    .unwrap();
    // vectors.bin：magic + u32 model_len + model + u32 dim + u32 count +
    // 条目 [u32 id_len + id + 16 字节 desc_hash + dim×f32 小端]。
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"CLIPVEC1\n");
    out.extend_from_slice(&(EMB_MODEL_ID.len() as u32).to_le_bytes());
    out.extend_from_slice(EMB_MODEL_ID.as_bytes());
    out.extend_from_slice(&(EMB_DIM as u32).to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    for (id, fill) in [("shot:F.1", 0.25f32), ("shot:N.1", 0.5f32)] {
        out.extend_from_slice(&(id.len() as u32).to_le_bytes());
        out.extend_from_slice(id.as_bytes());
        out.extend_from_slice(b"0123456789abcdef");
        for _ in 0..EMB_DIM {
            out.extend_from_slice(&fill.to_le_bytes());
        }
    }
    std::fs::write(dir.join("media/vectors.bin"), &out).unwrap();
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
fn find_cli_no_key_end_to_end() {
    let dir = two_shot_dir("cli");
    let out = run_find(&dir, &["近景说话"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("shot:N.1"), "{stdout}");
    assert!(
        stdout.contains("语义向量不可用（缺 MAGPIE_API_KEY），只用实体/时间/规则召回"),
        "{stdout}"
    );
    assert!(stdout.contains("匹配"), "{stdout}");
    assert!(stdout.contains("4.0s"), "{stdout}");
    // --json：同一查询应出结构化候选，warnings 里同样有缺密钥说明。
    let out = run_find(&dir, &["近景说话", "--json"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(v["candidates"][0]["shot"], "shot:N.1");
    assert_eq!(v["candidates"][0]["routes"], serde_json::json!(["entity"]));
    assert!(
        v["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("缺 MAGPIE_API_KEY")),
        "{stdout}"
    );
    // 查不到的词：不是错误，退出码 0，打印没有找到候选镜头或图片。
    let out = run_find(&dir, &["不存在的词xyz"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("没有找到候选镜头或图片"), "{stdout}");
    std::fs::remove_dir_all(&dir).ok();
}

/// 两镜头 + 两图片：工厂图 clean、街道图缺 provenance 行。
/// vectors.bin 含 `img:factory` 整描述向量（`img:` 键进 image_vecs）。
fn image_dir(tag: &str) -> PathBuf {
    let dir = two_shot_dir(tag);
    std::fs::write(
        dir.join("media/images.yaml"),
        "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    w: 1920\n    h: 1080\n  \"img:mystery\":\n    src: media/pixabay/mystery.jpg\n    desc: {景别: 远, 主体: 街道, 动作: 车流, 环境: 白天}\n    w: 1920\n    h: 1080\n",
    )
    .unwrap();
    // provenance：只给工厂图 clean 行；街道图缺行 → 默认隐藏（D46 同款）。
    let index = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
    let index = index.replace(
        "  media/b.mp4: {source_url: \"\", source_platform: pixabay, author: \"\", license: pixabay, license_url: \"\", attribution: \"\", risk: clean, fetched_at: \"\"}",
        "  media/b.mp4: {source_url: \"\", source_platform: pixabay, author: \"\", license: pixabay, license_url: \"\", attribution: \"\", risk: clean, fetched_at: \"\"}\n  media/pixabay/factory.jpg: {source_url: \"\", source_platform: pixabay, author: \"\", license: pixabay, license_url: \"\", attribution: \"\", risk: clean, fetched_at: \"\"}",
    );
    std::fs::write(dir.join("media/index.yaml"), index).unwrap();
    // vectors.bin 追加 img:factory 条目（重写整个文件：3 条目）。
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"CLIPVEC1\n");
    out.extend_from_slice(&(EMB_MODEL_ID.len() as u32).to_le_bytes());
    out.extend_from_slice(EMB_MODEL_ID.as_bytes());
    out.extend_from_slice(&(EMB_DIM as u32).to_le_bytes());
    out.extend_from_slice(&3u32.to_le_bytes());
    for (id, fill) in [
        ("shot:F.1", 0.25f32),
        ("shot:N.1", 0.5f32),
        ("img:factory", 0.5f32),
    ] {
        out.extend_from_slice(&(id.len() as u32).to_le_bytes());
        out.extend_from_slice(id.as_bytes());
        out.extend_from_slice(b"0123456789abcdef");
        for _ in 0..EMB_DIM {
            out.extend_from_slice(&fill.to_le_bytes());
        }
    }
    std::fs::write(dir.join("media/vectors.bin"), &out).unwrap();
    dir
}

#[test]
fn find_cli_returns_image_via_entity_route() {
    // D105：无密钥时实体路召回图片；人类文本以 [图片] 标记；
    // JSON 候选 kind=image、duration_s 为 null、带 src。
    let dir = image_dir("cli-img");
    let out = run_find(&dir, &["工厂"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("[图片] img:factory"), "{stdout}");
    assert!(stdout.contains("工厂/静止/黄昏"), "{stdout}");
    let out = run_find(&dir, &["工厂", "--json"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let cands = v["candidates"].as_array().unwrap();
    assert_eq!(cands.len(), 1);
    assert_eq!(cands[0]["kind"], "image");
    assert_eq!(cands[0]["image"], "img:factory");
    assert!(cands[0]["duration_s"].is_null(), "{stdout}");
    assert_eq!(cands[0]["desc"]["主体"], "工厂");
    assert_eq!(cands[0]["src"], "media/pixabay/factory.jpg");
    assert_eq!(cands[0]["risk"], "clean");
    assert_eq!(cands[0]["routes"], serde_json::json!(["entity"]));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn find_cli_image_unknown_filtered_by_default() {
    // D105/D46：缺 provenance 行的图片默认不返回；--include-unknown 放行。
    let dir = image_dir("cli-img-unknown");
    let out = run_find(&dir, &["街道"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("没有找到候选镜头或图片"), "{stdout}");
    assert!(stdout.contains("隐藏了 1 张图片"), "{stdout}");
    let out = run_find(&dir, &["街道", "--include-unknown"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("[图片] img:mystery"), "{stdout}");
    std::fs::remove_dir_all(&dir).ok();
}

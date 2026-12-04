//! D102 `clip embed` 与 `clip ingest-image` 的向量端到端测试：
//!
//! 真跑二进制子进程，不调网络（无密钥）。`vectors.bin` 用测试内手写的
//! 二进制格式（magic + 条目），`desc_hash` 用 FNV-1a 64 复算
//! （与 `ingest::fnv_hash_hex` 同款）。

use std::path::{Path, PathBuf};

const EMB_MODEL_ID: &str = "openrouter/qwen/qwen3-embedding-8b";
const EMB_DIM: usize = 4096;

/// 1x1 白 JPEG（JFIF，base64），ffprobe 可读出 1x1（与 ingest_image_cli.rs 同款）。
const TINY_JPEG_B64: &str = "/9j/4AAQSkZJRgABAQEASABIAAD/2wBDAP//////////////////////////////////////////////////////////////////////////////////////2wBDAf//////////////////////////////////////////////////////////////////////////////////////wAARCAABAAEDASIAAhEBAxEB/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/xAAUAQEAAAAAAAAAAAAAAAAAAAAA/8QAFBEBAAAAAAAAAAAAAAAAAAAAAP/aAAwDAQACEQMRAD8AvwH/2Q==";

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("clip-embed-cli-test-{tag}-{}", std::process::id()))
}

fn fnv_hash_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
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

fn b64_decode(s: &str) -> Vec<u8> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut nbits = 0;
    for c in s.bytes() {
        if c == b'=' {
            break;
        }
        let v = TABLE.iter().position(|&t| t == c).unwrap() as u32;
        acc = (acc << 6) | v;
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            out.push((acc >> nbits) as u8);
        }
    }
    out
}

/// 最小工程：1 镜头 + 1 图片（四字段描述齐全）。
fn minimal_dir(tag: &str) -> PathBuf {
    let dir = tmp_dir(tag);
    std::fs::create_dir_all(dir.join("media")).unwrap();
    std::fs::write(
        dir.join("media/index.yaml"),
        "shots:\n  \"shot:N.1\": {src: media/a.mp4, in: 0s, out: 4s, desc: {景别: 近, 主体: 主持人, 动作: 说话, 环境: 演播室}}\nevents: {}\nmusic: {}\nmarks: {}\nprovenance: {}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("media/images.yaml"),
        "images:\n  \"img:factory\":\n    src: media/pixabay/factory.jpg\n    desc: {景别: 远, 主体: 工厂, 动作: 静止, 环境: 黄昏}\n    w: 1920\n    h: 1080\n",
    )
    .unwrap();
    dir
}

/// 手写 vectors.bin：条目 (id, desc_text, fill)。
fn write_store(dir: &Path, entries: &[(&str, &str, f32)]) {
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"CLIPVEC1\n");
    out.extend_from_slice(&(EMB_MODEL_ID.len() as u32).to_le_bytes());
    out.extend_from_slice(EMB_MODEL_ID.as_bytes());
    out.extend_from_slice(&(EMB_DIM as u32).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for (id, text, fill) in entries {
        out.extend_from_slice(&(id.len() as u32).to_le_bytes());
        out.extend_from_slice(id.as_bytes());
        out.extend_from_slice(fnv_hash_hex(text.as_bytes()).as_bytes());
        for _ in 0..EMB_DIM {
            out.extend_from_slice(&fill.to_le_bytes());
        }
    }
    std::fs::write(dir.join("media/vectors.bin"), &out).unwrap();
}

/// 读回 vectors.bin 里的条目 id 列表（只解析 id，不校验向量）。
fn read_store_ids(dir: &Path) -> Vec<String> {
    let b = std::fs::read(dir.join("media/vectors.bin")).unwrap();
    let mut pos = 9; // magic "CLIPVEC1\n"
    let model_len = u32::from_le_bytes(b[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4 + model_len + 4; // model_len + model + dim
    let count = u32::from_le_bytes(b[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;
    let mut ids = Vec::new();
    for _ in 0..count {
        let id_len = u32::from_le_bytes(b[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        ids.push(String::from_utf8(b[pos..pos + id_len].to_vec()).unwrap());
        pos += id_len + 16 + EMB_DIM * 4; // id + desc_hash + vec
    }
    ids
}

#[test]
fn embed_keeps_image_keys_and_prunes_stale() {
    // D102：`clip embed` 不清图片键（整描述 + #field 派生键都保留），
    // 只清主人已不在的 stale 键（镜头与图片同款）。
    let dir = minimal_dir("keep-img");
    write_store(
        &dir,
        &[
            ("shot:N.1", "近，主持人，说话，演播室", 0.5),
            ("img:factory", "远，工厂，静止，黄昏", 0.5),
            ("img:factory#subject", "工厂", 0.5),
            ("img:factory#action", "静止", 0.5),
            ("img:factory#environment", "黄昏", 0.5),
            ("shot:gone", "远，城市，车流，夜景", 0.25),
            ("img:gone", "远，街道，车流，白天", 0.25),
            ("img:gone#subject", "街道", 0.25),
        ],
    );
    // 全部复用 → 不调网络、不要求密钥。
    let out = run_clip(&["embed", dir.to_str().unwrap(), "--json"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["embedded"], 0);
    assert_eq!(v["reused"], 5, "{stdout}");
    let ids = read_store_ids(&dir);
    assert_eq!(
        ids,
        vec![
            "img:factory",
            "img:factory#action",
            "img:factory#environment",
            "img:factory#subject",
            "shot:N.1"
        ],
        "图片键保留、stale 键清掉：{ids:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ingest_image_without_key_writes_yaml_but_no_vectors() {
    // D102：无密钥时 ingest-image 照常写 images.yaml，向量留空（不中断入库）；
    // --no-vlm 时描述为空、没有可 embed 的文本，故不建 vectors.bin。
    // 有描述文本但无密钥时的 "embedding 跳过" warning 路径需 live VLM 才可达，
    // 由 second live 覆盖。
    let dir = minimal_dir("ingest-no-key");
    let jpg = dir.join("sea.jpg");
    std::fs::write(&jpg, b64_decode(TINY_JPEG_B64)).unwrap();
    let out = run_clip(&[
        "ingest-image",
        dir.to_str().unwrap(),
        jpg.to_str().unwrap(),
        "--no-vlm",
    ]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("图片入库完成：1 张"), "{stdout}");
    let images = std::fs::read_to_string(dir.join("media/images.yaml")).unwrap();
    assert!(images.contains("\"img:sea\""), "{images}");
    assert!(
        !dir.join("media/vectors.bin").exists(),
        "无密钥时不建 vectors.bin"
    );
    std::fs::remove_dir_all(&dir).ok();
}

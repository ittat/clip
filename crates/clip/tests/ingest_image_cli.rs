//! D98 `clip ingest-image` 的端到端测试：
//!
//! 真跑二进制子进程，不调网络（`--no-vlm`，描述留空；VLM 真调用只在
//! live 验收里跑）。图片用内嵌的 1x1 白 JPEG（base64），不依赖外部文件。

use std::path::{Path, PathBuf};

/// 1x1 白 JPEG（JFIF，base64），ffprobe 可读出 1x1。
const TINY_JPEG_B64: &str = "/9j/4AAQSkZJRgABAQEASABIAAD/2wBDAP//////////////////////////////////////////////////////////////////////////////////////2wBDAf//////////////////////////////////////////////////////////////////////////////////////wAARCAABAAEDASIAAhEBAxEB/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/xAAUAQEAAAAAAAAAAAAAAAAAAAAA/8QAFBEBAAAAAAAAAAAAAAAAAAAAAP/aAAwDAQACEQMRAD8AvwH/2Q==";

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "clip-ingest-image-cli-test-{tag}-{}",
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
    // 测试内小 base64 解码（与 vlm.rs 的 b64_encode 对称的最小实现）。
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

fn write_jpg(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, b64_decode(TINY_JPEG_B64)).unwrap();
    p
}

fn ingest_image(dir: &Path, files: &[&Path], extra: &[&str]) -> std::process::Output {
    let mut args: Vec<String> = vec![
        "ingest-image".to_string(),
        dir.to_str().unwrap().to_string(),
    ];
    for f in files {
        args.push(f.to_str().unwrap().to_string());
    }
    args.extend(extra.iter().map(|s| s.to_string()));
    let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run_clip(&args_ref)
}

fn cleanup(dir: &Path, tag: &str) {
    std::fs::remove_dir_all(dir).ok();
    std::fs::remove_dir_all(tmp_dir(tag)).ok();
}

#[test]
fn ingest_image_writes_row_and_provenance() {
    let dir = fresh_dir("basic");
    let jpg = write_jpg(&tmp_dir("basic"), "sea.jpg");
    let out = ingest_image(&dir, &[&jpg], &["--no-vlm", "--json"]);
    assert!(out.status.success(), "{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["images"][0]["id"], "img:sea");
    assert_eq!(v["images"][0]["reused"], false);
    assert_eq!(v["images"][0]["vlm"], false);
    // images.yaml：行在位，src 指向 media/user_upload/，尺寸 1x1，desc 为空。
    let images = std::fs::read_to_string(dir.join("media/images.yaml")).unwrap();
    assert!(images.contains("\"img:sea\":"), "{images}");
    assert!(
        images.contains("src: media/user_upload/sea.jpg"),
        "{images}"
    );
    assert!(images.contains("desc: {}"), "{images}");
    assert!(images.contains("w: 1"), "{images}");
    assert!(images.contains("h: 1"), "{images}");
    // index.yaml：sources 有哈希、provenance 行是 user_upload/clean。
    let index = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
    assert!(index.contains("media/user_upload/sea.jpg:"), "{index}");
    assert!(index.contains("source_platform: user_upload"), "{index}");
    assert!(index.contains("risk: clean"), "{index}");
    // 同一文件再跑一次：复用，不重复建行、不调 VLM。
    let out = ingest_image(&dir, &[&jpg], &["--no-vlm", "--json"]);
    assert!(out.status.success(), "{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["images"][0]["reused"], true);
    let images2 = std::fs::read_to_string(dir.join("media/images.yaml")).unwrap();
    assert_eq!(images, images2, "复用时 images.yaml 逐字节不变");
    cleanup(&dir, "basic");
}

#[test]
fn ingest_image_rejects_non_image() {
    let dir = fresh_dir("non-image");
    let txt = tmp_dir("non-image").join("note.txt");
    std::fs::create_dir_all(tmp_dir("non-image")).unwrap();
    std::fs::write(&txt, "hello").unwrap();
    let out = ingest_image(&dir, &[&txt], &["--no-vlm"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("不是图片文件"), "{stderr}");
    cleanup(&dir, "non-image");
}

#[test]
fn ingest_image_same_name_different_content_renames() {
    let dir = fresh_dir("rename");
    let jpg1 = write_jpg(&tmp_dir("rename"), "sea.jpg");
    let out = ingest_image(&dir, &[&jpg1], &["--no-vlm", "--json"]);
    assert!(out.status.success(), "{out:?}");
    // 另一张不同内容的同名图：改名入库，id 带 hash 后缀。
    let mut other = b64_decode(TINY_JPEG_B64);
    other.push(0);
    let jpg2 = tmp_dir("rename").join("sea.jpg");
    std::fs::write(&jpg2, &other).unwrap();
    let out = ingest_image(&dir, &[&jpg2], &["--no-vlm", "--json"]);
    assert!(out.status.success(), "{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = v["images"][0]["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("img:sea_"), "{id}");
    let images = std::fs::read_to_string(dir.join("media/images.yaml")).unwrap();
    assert!(images.contains("\"img:sea\":"), "{images}");
    let needle = format!("\"{id}\":");
    assert!(images.contains(&needle), "{images}");
    cleanup(&dir, "rename");
}

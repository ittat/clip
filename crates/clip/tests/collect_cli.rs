//! `clip collect` 的端到端测试：真跑二进制子进程，不跑真实网络。
//! Pixabay/Openverse 的 live 调用不测（无 key、无网）；测参数校验、缺 key
//! 报错、直链下载失败，以及 `file://` 本地图片的完整收集链路。

use std::path::PathBuf;

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "clip-collect-cli-test-{tag}-{}",
        std::process::id()
    ))
}

fn run_collect(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    let bin = env!("CARGO_BIN_EXE_clip");
    std::process::Command::new(bin)
        .arg("collect")
        .arg(dir.to_str().unwrap())
        .args(args)
        .env_remove("MAGPIE_API_KEY")
        .env_remove("PIXABAY_API_KEY")
        .env_remove("PIXABAY_MUSIC_API_KEY")
        .output()
        .unwrap()
}

#[test]
fn collect_pixabay_without_key_fails_clearly() {
    let dir = tmp_dir("nokey");
    std::fs::create_dir_all(&dir).unwrap();
    let out = run_collect(
        &dir,
        &["--from", "pixabay", "--query", "sea", "--kind", "image"],
    );
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("PIXABAY_API_KEY"), "{stderr}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn collect_bad_source_is_format_error() {
    let dir = tmp_dir("badfrom");
    std::fs::create_dir_all(&dir).unwrap();
    let out = run_collect(&dir, &["--from", "nowhere"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("不合法"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn collect_direct_unreachable_url_fails_and_keeps_staging() {
    // 直链指向本地未监听端口：curl 立即失败，不跑真实网络。
    // D111：失败时暂存保留、路径写进 stderr。
    let dir = tmp_dir("unreachable");
    std::fs::create_dir_all(&dir).unwrap();
    let out = run_collect(
        &dir,
        &[
            "--from",
            "direct",
            "--url",
            "http://127.0.0.1:9/x.mp4",
            "--platform",
            "x",
        ],
    );
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("下载"), "{stderr}");
    let marker = "暂存保留在 ";
    let pos = stderr.find(marker).expect("失败输出应带暂存路径");
    let rest = &stderr[pos + marker.len()..];
    let path = rest.split('，').next().unwrap().trim();
    assert!(
        std::path::Path::new(path).is_dir(),
        "失败时暂存应保留：{path}"
    );
    std::fs::remove_dir_all(path).ok();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn collect_direct_local_image_lands_with_provenance() {
    // file:// 本地图片走完整链路：下载 → 魔数校验 → 落 media/<平台>/ →
    // provenance 行进索引（U3 过渡口径）。不跑真实网络、不调模型。
    let dir = tmp_dir("localimg");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("sea.png");
    // 最小 PNG：只要魔数正确即可（收集侧只做魔数校验，不解码图片）。
    let mut bytes = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    bytes.extend_from_slice(b"fake-png-body");
    std::fs::write(&src, &bytes).unwrap();
    let url = format!("file://{}", src.display());
    let out = run_collect(
        &dir,
        &[
            "--from",
            "direct",
            "--url",
            &url,
            "--platform",
            "pixabay",
            "--page-url",
            "https://pixabay.com/photos/sea-1/",
        ],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("入库 1 个文件"), "{stdout}");
    assert!(
        dir.join("media/pixabay/sea.png").exists(),
        "文件应落到 media/pixabay/"
    );
    let index = std::fs::read_to_string(dir.join("media/index.yaml")).unwrap();
    assert!(index.contains("media/pixabay/sea.png"), "{index}");
    assert!(index.contains("source_platform: pixabay"), "{index}");
    // 直链下载授权判不了 → risk=unknown（D50）。
    assert!(index.contains("risk: unknown"), "{index}");
    assert!(
        index.contains("source_url: \"https://pixabay.com/photos/sea-1/\""),
        "{index}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

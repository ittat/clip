//! D119 `clip init` 骨架 + `clip resynth` 自动补 stub 的端到端测试：
//!
//! 真跑二进制子进程，不调网络。init 应一次写齐 §3.2 的源文件与骨架目录
//! （含 generators.yaml、media/images.yaml、AGENTS.md、frozen/、gen/、
//! history/、media/user_upload/），不写 build/ 与 solver/generate 锁；
//! 新加旁白句后 `clip resynth` 自动补估算 stub，compile 随即通过，
//! 不再要求人手写 stub JSON。

use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("clip-init-cli-test-{tag}-{}", std::process::id()))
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

fn cleanup(dir: &Path) {
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn init_writes_skeleton_files_and_dirs_and_compiles() {
    let dir = tmp_dir("skeleton");
    cleanup(&dir);
    let out = run_clip(&["init", dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // §3.2 的源文件都在
    for name in [
        "project.yaml",
        "AGENTS.md",
        "intent.yaml",
        "structure.yaml",
        "content.yaml",
        "narration.yaml",
        "voices.yaml",
        "generators.yaml",
        "overrides.yaml",
        "rules.yaml",
        "queue.yaml",
        "media/index.yaml",
        "media/images.yaml",
        "locks/tts.lock.json",
    ] {
        assert!(dir.join(name).is_file(), "缺 {name}");
    }
    // 骨架目录都在
    for name in [
        "frozen",
        "gen",
        "history",
        "media/user_upload",
        "locks",
        "media",
    ] {
        assert!(dir.join(name).is_dir(), "缺目录 {name}");
    }
    // 不写编译产物与别人的锁
    assert!(!dir.join("build").exists(), "init 不应建 build/");
    assert!(!dir.join("locks/solver.lock.json").exists());
    assert!(!dir.join("locks/generate.lock.json").exists());
    // 骨架能直接编译
    let out = run_clip(&["compile", dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // 第二次 init 拒绝覆盖
    let out = run_clip(&["init", dir.to_str().unwrap()]);
    assert!(!out.status.success());
    cleanup(&dir);
}

#[test]
fn new_narration_gets_stub_from_resynth_then_compiles() {
    // D119 端到端：init 的 voices.yaml 是空映射（没有声音包），新加一句
    // 旁白后 compile 本来会报“没有可用的 TTS 锁记录”；跑一遍 resynth
    // 应自动补估算 stub，之后 compile 通过，全程不手写 JSON、不调 API。
    let dir = tmp_dir("stub");
    cleanup(&dir);
    let out = run_clip(&["init", dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::write(
        dir.join("narration.yaml"),
        "\"n:S1.1\": {text: \"你好世界。\", voice: narrator}\n",
    )
    .unwrap();
    let before = run_clip(&["compile", dir.to_str().unwrap()]);
    assert!(!before.status.success(), "缺锁记录时 compile 本应失败");
    let out = run_clip(&["resynth", dir.to_str().unwrap(), "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let outcomes = v["outcomes"].as_array().unwrap();
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0]["status"], "stub", "{v}");
    // 4 字 × 0.24s = 0.96s = 96cs
    assert_eq!(outcomes[0]["dur_cs"], 96);
    let lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("locks/tts.lock.json")).unwrap())
            .unwrap();
    let e = &lock["entries"]["n:S1.1"];
    assert_eq!(e["hash"], "stub-unverified");
    assert_eq!(e["audio"], "gen/n_S1.1.wav");
    assert_eq!(e["words_estimated"], true);
    let out = run_clip(&["compile", dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    cleanup(&dir);
}

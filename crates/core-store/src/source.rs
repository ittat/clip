use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

/// 编译器会读取的全部源文件（相对工程根目录）。`build/` 永远不在其中。
pub const SOURCE_FILES: &[&str] = &[
    "project.yaml",
    "intent.yaml",
    "structure.yaml",
    "content.yaml",
    "narration.yaml",
    "voices.yaml",
    "overrides.yaml",
    "rules.yaml",
    "queue.yaml",
    "media/index.yaml",
    // C-M3：静帧图片库（`media/images.yaml`，U3 定夺后落地）。与镜头表
    // 完全独立：图片不进 `media/index.yaml` 的 shots 表；文件缺省时
    // load 给空表，旧工程不受影响。
    "media/images.yaml",
    "locks/tts.lock.json",
    "locks/solver.lock.json",
    // C-M3 U4：`{gen:}` 引用的锁文件（`locks/generate.lock.json`，设计 §5.2、U22）。
    // 编译器只读它（`load` 解析 `{gen:}` 时按 `lock_ref` 指针找锁记录），
    // 从不写它——写锁文件是 `clip execute` 的事（见 `write_generate_lock` 的守卫）。
    // 无此文件的工程照常加载（只有 content.yaml 里真有 `{gen:}` 引用时才读它）。
    "locks/generate.lock.json",
    // C-M3：Generate 的意图记录（`generators.yaml`，设计 §4.4、D22）。
    // 编译器不读它（`load` 只解析已知文件），但 propose/commit 必须能
    // 读回它——否则同一工程第二次 Generate 认不出已有条目、占位卡也查不到。
    "generators.yaml",
];

pub const SOLVER_LOCK: &str = "locks/solver.lock.json";

/// `frozen/<段落>.json`
pub fn is_frozen_file(name: &str) -> bool {
    name.strip_prefix("frozen/")
        .and_then(|n| n.strip_suffix(".json"))
        .is_some_and(|stem| {
            !stem.is_empty() && !stem.contains('/') && !stem.contains('\\') && !stem.contains("..")
        })
}

pub fn is_source_file(name: &str) -> bool {
    SOURCE_FILES.contains(&name) || is_frozen_file(name)
}

/// 工程源文件的内存快照。编译只依赖它，不碰文件系统。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceSet {
    files: BTreeMap<String, String>,
}

impl SourceSet {
    pub fn read_dir(root: &Path) -> io::Result<SourceSet> {
        let mut files = BTreeMap::new();
        for name in SOURCE_FILES {
            match fs::read_to_string(root.join(name)) {
                Ok(text) => {
                    files.insert((*name).to_string(), text);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        let frozen = root.join("frozen");
        match fs::read_dir(&frozen) {
            Ok(entries) => {
                let mut names = Vec::new();
                for e in entries {
                    let name = e?.file_name().to_string_lossy().into_owned();
                    if is_frozen_file(&format!("frozen/{name}")) {
                        names.push(name);
                    }
                }
                names.sort();
                for name in names {
                    let text = fs::read_to_string(frozen.join(&name))?;
                    files.insert(format!("frozen/{name}"), text);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(SourceSet { files })
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.files.get(name).map(String::as_str)
    }

    pub fn insert(&mut self, name: &str, text: String) {
        self.files.insert(name.to_string(), text);
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.files.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }
}

/// 写入编译产物。只允许写 `build/` 下的文件。
pub fn write_build(root: &Path, files: &BTreeMap<String, Vec<u8>>) -> io::Result<()> {
    for (name, bytes) in files {
        if !name.starts_with("build/") || name.contains("..") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("拒绝写入 build/ 之外的路径：{name}"),
            ));
        }
        let path = root.join(name);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(path, bytes)?;
    }
    Ok(())
}

fn check_writable_source(name: &str) -> io::Result<()> {
    if is_frozen_file(name) || name == SOLVER_LOCK {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("只能由命令写入 frozen/*.json 和 {SOLVER_LOCK}：{name}"),
        ))
    }
}

/// 由 `clip freeze` / `clip lock accept` 写入的源文件。编译器本身不调用它。
pub fn write_source(root: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    check_writable_source(name)?;
    let path = root.join(name);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, bytes)
}

pub fn remove_source(root: &Path, name: &str) -> io::Result<()> {
    check_writable_source(name)?;
    fs::remove_file(root.join(name))
}

/// 变更集生效时写回的源文件。冻结段和锁文件只能由各自的命令写，这里不允许。
pub fn write_edited(root: &Path, name: &str, text: &str) -> io::Result<()> {
    if !SOURCE_FILES.contains(&name) || name.starts_with("locks/") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("变更集不能写入 {name}"),
        ));
    }
    let path = root.join(name);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, text)
}

/// 写 `locks/tts.lock.json`：只有 TTS 重合成管线（`clip resynth`）可以调用。
/// 变更集仍然不能写锁文件（见 `write_edited` 的守卫），重合成也不走变更集。
pub fn write_tts_lock(root: &Path, bytes: &[u8]) -> io::Result<()> {
    let path = root.join("locks/tts.lock.json");
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, bytes)
}

/// 写 `locks/generate.lock.json`：只有执行命令（`clip execute`）可以调用。
/// 与 `write_tts_lock` 同款守卫——变更集不能写锁文件（见 `write_edited` 的守卫，
/// D22：锁定由执行命令做，变更集绝不能写锁）。
pub fn write_generate_lock(root: &Path, bytes: &[u8]) -> io::Result<()> {
    let path = root.join("locks/generate.lock.json");
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, bytes)
}

/// `history/` 下的文件（变更集记录、待审阅的提案）。不属于源文件，不影响编译。
fn history_path(root: &Path, name: &str) -> io::Result<std::path::PathBuf> {
    let ok = name.starts_with("history/")
        && !name.contains("..")
        && !name.contains('\\')
        && (name.ends_with(".json") || name.ends_with(".jsonl"));
    if ok {
        Ok(root.join(name))
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("只能写 history/*.json 或 *.jsonl：{name}"),
        ))
    }
}

pub fn write_history(root: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let path = history_path(root, name)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, bytes)
}

/// 往 `history/*.jsonl` 追加一行（MCP 调用记录用）。
pub fn append_history(root: &Path, name: &str, line: &str) -> io::Result<()> {
    use std::io::Write;
    let path = history_path(root, name)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{line}")
}

pub fn read_history(root: &Path, name: &str) -> io::Result<Option<String>> {
    match fs::read_to_string(history_path(root, name)?) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn remove_history(root: &Path, name: &str) -> io::Result<()> {
    match fs::remove_file(history_path(root, name)?) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// `history/<dir>/` 下的文件名（不含 `.json`），排好序。
pub fn list_history(root: &Path, dir: &str) -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    match fs::read_dir(root.join("history").join(dir)) {
        Ok(entries) => {
            for e in entries {
                let e = e?;
                if !e.file_type()?.is_file() {
                    continue;
                }
                let name = e.file_name().to_string_lossy().into_owned();
                if let Some(stem) = name.strip_suffix(".json") {
                    out.push(stem.to_string());
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    out.sort();
    Ok(out)
}

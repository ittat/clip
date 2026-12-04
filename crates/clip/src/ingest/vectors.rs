//! 语义向量 sidecar（阶段 6 C-M2，设计 §4）：`media/vectors.bin`。
//!
//! 向量不进 `media/index.yaml`：4096 维 f32 写成 YAML 内嵌 base64 会让索引
//! 文件膨胀上千倍、diff 没法看、人没法改；二进制 sidecar 只存向量，
//! 描述仍是 index 里的唯一主人（原则⑤），sidecar 只按条目 id 挂上去。
//!
//! 条目键（D102）：键是条目 id，不限于镜头——
//! - `shot:…`：镜头整描述向量（C-M2）
//! - `img:…`：图片整描述向量（D102，`lookup_images` 的向量召回与 `clip find` 用）
//! - `img:…#subject|#action|#environment`：图片单字段向量（D103，生图反向检查
//!   的字段余弦用；`#` 后是字段名，`#` 前是图片 id）。
//!
//! `VectorEntry.shot` 字段名保留（文件格式不变），存的就是条目键。
//! 清理口径（D102）：sidecar 只挂 index 里存在的镜头或 images.yaml 里存在
//! 的图片；`#field` 派生键的主人是图片行，图片删了派生键一并清掉。
//!
//! 二进制格式（确定性，原则⑦：同一输入逐字节相同）：
//!
//! ```text
//! magic "CLIPVEC1\n" + u32 model_len + model 字节 + u32 dim + u32 count
//! + 条目按 shot id 排序，每条 [u32 id_len + id 字节 + 16 字节 ASCII desc_hash + dim×f32 小端]
//! ```
//!
//! 损坏文件报 Err，绝不静默当空库（原则⑦：可预测比最优重要）。
//!
//! 复用判定（原则③）：`desc_hash` 绑定描述文本，模型 id 一致且哈希一致
//! 才复用；描述改了、模型换了就重算，不靠时间戳猜。

use std::collections::BTreeMap;
use std::path::Path;

/// 向量库文件（工程目录下的相对路径）。
pub const VECTORS_FILE: &str = "media/vectors.bin";
/// 文件头 magic（含换行，便于 `head` 肉眼识别）。
const MAGIC: &[u8] = b"CLIPVEC1\n";

/// 一个镜头的向量条目（`vec` 与 `desc_hash` 一一对应）。
#[derive(Clone, Debug)]
pub struct VectorEntry {
    pub shot: String,
    /// 描述文本的哈希（16 位 hex，见 `desc_hash`）。
    pub desc_hash: String,
    pub vec: Vec<f32>,
}

/// 向量库：模型 id + 维度 + 按 shot id 排序的条目。
#[derive(Clone, Debug, Default)]
pub struct VectorStore {
    pub model: String,
    pub dim: usize,
    pub entries: BTreeMap<String, VectorEntry>,
}

/// 描述拼成 embedding 输入文本：四字段按 景别/主体/动作/环境 顺序，
/// 用中文逗号“，”连接，跳过空字段；desc 全空返回空串。
/// 只取这四个字段，其余键不进向量（与入库描述格式固定四字段同口径）。
pub fn desc_text(desc: &BTreeMap<String, String>) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for k in ["景别", "主体", "动作", "环境"] {
        if let Some(v) = desc.get(k) {
            let v = v.trim();
            if !v.is_empty() {
                parts.push(v);
            }
        }
    }
    parts.join("，")
}

/// 描述文本的哈希：复用判定用（`super::fnv_hash_hex`，与文件哈希同款
/// FNV-1a 64 位，16 位 hex）。只做变更检测，不做安全用途。
pub fn desc_hash(text: &str) -> String {
    super::fnv_hash_hex(text.as_bytes())
}

/// 读向量库：文件缺失 = 空库（model 为空串）；损坏文件报 Err，
/// 绝不静默当空库。
pub fn read_store(dir: &Path) -> Result<VectorStore, String> {
    let path = dir.join(VECTORS_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(VectorStore::default()),
        Err(e) => return Err(format!("读 {} 失败：{e}", path.display())),
    };
    parse_store(&bytes).map_err(|e| format!("{} 损坏：{e}，先修好或删掉它再入库", path.display()))
}

/// 写向量库：条目按 shot id 排序（BTreeMap 顺序），同一输入逐字节相同。
pub fn write_store(dir: &Path, store: &VectorStore) -> Result<(), String> {
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(store.model.len() as u32).to_le_bytes());
    out.extend_from_slice(store.model.as_bytes());
    out.extend_from_slice(&(store.dim as u32).to_le_bytes());
    out.extend_from_slice(&(store.entries.len() as u32).to_le_bytes());
    for entry in store.entries.values() {
        if entry.desc_hash.len() != 16 {
            return Err(format!(
                "向量条目 {} 的 desc_hash 应为 16 位 hex，实际 {} 位",
                entry.shot,
                entry.desc_hash.len()
            ));
        }
        if entry.vec.len() != store.dim {
            return Err(format!(
                "向量条目 {} 的维度为 {}，与库维度 {} 不一致",
                entry.shot,
                entry.vec.len(),
                store.dim
            ));
        }
        out.extend_from_slice(&(entry.shot.len() as u32).to_le_bytes());
        out.extend_from_slice(entry.shot.as_bytes());
        out.extend_from_slice(entry.desc_hash.as_bytes());
        for v in &entry.vec {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    let media = dir.join("media");
    std::fs::create_dir_all(&media).map_err(|e| format!("创建 {} 失败：{e}", media.display()))?;
    let path = media.join("vectors.bin");
    std::fs::write(&path, &out).map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
    Ok(())
}

fn parse_store(bytes: &[u8]) -> Result<VectorStore, String> {
    let mut cur = Cursor { bytes, pos: 0 };
    let magic = cur
        .take(MAGIC.len())
        .ok_or_else(|| "文件太短，缺文件头".to_string())?;
    if magic != MAGIC {
        return Err("文件头不是 CLIPVEC1".to_string());
    }
    let model_len = cur.u32()? as usize;
    let model = cur
        .take(model_len)
        .ok_or_else(|| "model 字段截断".to_string())?;
    let model =
        String::from_utf8(model.to_vec()).map_err(|_| "model 不是合法 UTF-8".to_string())?;
    let dim = cur.u32()? as usize;
    let count = cur.u32()? as usize;
    if count > 0 && dim == 0 {
        return Err("维度为 0 但条目数不为 0".to_string());
    }
    let mut entries = BTreeMap::new();
    for _ in 0..count {
        let id_len = cur.u32()? as usize;
        let id = cur
            .take(id_len)
            .ok_or_else(|| "镜头 ID 字段截断".to_string())?;
        let id =
            String::from_utf8(id.to_vec()).map_err(|_| "镜头 ID 不是合法 UTF-8".to_string())?;
        let hash = cur
            .take(16)
            .ok_or_else(|| "desc_hash 字段截断".to_string())?;
        let hash =
            String::from_utf8(hash.to_vec()).map_err(|_| "desc_hash 不是合法 ASCII".to_string())?;
        if !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("镜头 {id} 的 desc_hash `{hash}` 不是 16 位 hex"));
        }
        let mut v: Vec<f32> = Vec::with_capacity(dim);
        for _ in 0..dim {
            let b = cur.take(4).ok_or_else(|| format!("镜头 {id} 的向量截断"))?;
            v.push(f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        }
        if entries
            .insert(
                id.clone(),
                VectorEntry {
                    shot: id,
                    desc_hash: hash,
                    vec: v,
                },
            )
            .is_some()
        {
            return Err("镜头 ID 重复".to_string());
        }
    }
    if cur.pos != bytes.len() {
        return Err("文件尾有多余字节".to_string());
    }
    Ok(VectorStore {
        model,
        dim,
        entries,
    })
}

/// 只做边界检查的游标读数：越界返回 None，不 panic、不超量分配。
struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        if end > self.bytes.len() {
            return None;
        }
        let out = &self.bytes[self.pos..end];
        self.pos = end;
        Some(out)
    }

    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4).ok_or_else(|| "u32 字段截断".to_string())?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::emb::{EMB_DIM, EMB_MODEL_ID};

    fn sample_store() -> VectorStore {
        let mut entries = BTreeMap::new();
        entries.insert(
            "shot:demo.2".to_string(),
            VectorEntry {
                shot: "shot:demo.2".to_string(),
                desc_hash: desc_hash("远，城市，车流，夜晚"),
                vec: vec![0.5; EMB_DIM],
            },
        );
        entries.insert(
            "shot:demo.1".to_string(),
            VectorEntry {
                shot: "shot:demo.1".to_string(),
                desc_hash: desc_hash("近，男子，说话，室内"),
                vec: vec![0.25; EMB_DIM],
            },
        );
        VectorStore {
            model: EMB_MODEL_ID.to_string(),
            dim: EMB_DIM,
            entries,
        }
    }

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("clip-vectors-test-{tag}-{}", std::process::id()))
    }

    #[test]
    fn write_then_read_round_trips() {
        let dir = tmp_dir("a");
        write_store(&dir, &sample_store()).unwrap();
        let back = read_store(&dir).unwrap();
        assert_eq!(back.model, EMB_MODEL_ID);
        assert_eq!(back.dim, EMB_DIM);
        assert_eq!(back.entries.len(), 2);
        assert_eq!(back.entries["shot:demo.1"].vec.len(), EMB_DIM);
        assert_eq!(
            back.entries["shot:demo.1"].vec[0].to_bits(),
            0.25f32.to_bits()
        );
        assert_eq!(
            back.entries["shot:demo.1"].desc_hash,
            desc_hash("近，男子，说话，室内")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn write_is_byte_deterministic() {
        let a = tmp_dir("b");
        let b = tmp_dir("c");
        write_store(&a, &sample_store()).unwrap();
        write_store(&b, &sample_store()).unwrap();
        let ta = std::fs::read(a.join(VECTORS_FILE)).unwrap();
        let tb = std::fs::read(b.join(VECTORS_FILE)).unwrap();
        assert_eq!(ta, tb, "同一输入必须逐字节相同");
        // 条目按 shot id 排序：demo.1 的 ID 先出现。
        let pos1 = ta.windows(11).position(|w| w == b"shot:demo.1").unwrap();
        let pos2 = ta.windows(11).position(|w| w == b"shot:demo.2").unwrap();
        assert!(pos1 < pos2);
        std::fs::remove_dir_all(&a).ok();
        std::fs::remove_dir_all(&b).ok();
    }

    #[test]
    fn missing_file_is_empty_store() {
        let dir = tmp_dir("d");
        std::fs::create_dir_all(&dir).unwrap();
        let back = read_store(&dir).unwrap();
        assert_eq!(back.model, "");
        assert!(back.entries.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn corrupt_file_errors_never_silent_empty() {
        let dir = tmp_dir("e");
        std::fs::create_dir_all(dir.join("media")).unwrap();
        // 坏 magic。
        std::fs::write(dir.join(VECTORS_FILE), b"NOTAVECTORFILE........").unwrap();
        assert!(read_store(&dir).is_err());
        // 截断：合法文件砍掉一半。
        write_store(&dir, &sample_store()).unwrap();
        let mut bytes = std::fs::read(dir.join(VECTORS_FILE)).unwrap();
        bytes.truncate(bytes.len() / 2);
        std::fs::write(dir.join(VECTORS_FILE), &bytes).unwrap();
        let err = read_store(&dir).unwrap_err();
        assert!(err.contains("损坏"), "{err}");
        // 尾部多余字节。
        let mut bytes = std::fs::read(dir.join(VECTORS_FILE)).unwrap();
        bytes.truncate(bytes.len() / 2);
        // 用完整文件加尾巴才是“多余字节”：重写完整再追加。
        write_store(&dir, &sample_store()).unwrap();
        let mut full = std::fs::read(dir.join(VECTORS_FILE)).unwrap();
        full.push(0x00);
        std::fs::write(dir.join(VECTORS_FILE), &full).unwrap();
        assert!(read_store(&dir).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn desc_text_joins_four_fields_in_order_skipping_empty() {
        let desc: BTreeMap<String, String> = [
            ("环境".to_string(), "夜晚".to_string()),
            ("主体".to_string(), "城市".to_string()),
            ("景别".to_string(), "远".to_string()),
            ("动作".to_string(), "车流".to_string()),
        ]
        .into_iter()
        .collect();
        assert_eq!(desc_text(&desc), "远，城市，车流，夜晚");
        // 缺字段、空字段跳过。
        let desc: BTreeMap<String, String> = [
            ("景别".to_string(), "近".to_string()),
            ("主体".to_string(), "".to_string()),
            ("动作".to_string(), "说话".to_string()),
        ]
        .into_iter()
        .collect();
        assert_eq!(desc_text(&desc), "近，说话");
        // 全空返回空串。
        assert_eq!(desc_text(&BTreeMap::new()), "");
        let desc: BTreeMap<String, String> = [("景别".to_string(), "  ".to_string())]
            .into_iter()
            .collect();
        assert_eq!(desc_text(&desc), "");
    }

    #[test]
    fn desc_hash_is_stable_16_hex() {
        let h = desc_hash("近，男子，说话，室内");
        assert_eq!(h.len(), 16);
        assert!(h.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(h, desc_hash("近，男子，说话，室内"));
        assert_ne!(h, desc_hash("近，男子，说话，室外"));
    }
}

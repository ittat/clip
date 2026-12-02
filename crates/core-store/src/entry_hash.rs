//! 库条目内容哈希（U22 的 `entry_hash`，漂移判定的唯一依据）。
//!
//! 本模块是规范化文本 + 哈希的唯一主人（原则⑤）：`clip execute` 锁定时算它，
//! `load` 解析 `{gen:}` 引用时重算它比对——两处调同一个函数，不各写一份
//! （2026-12-02 执行命令 lane 的实现原样搬过来，只换了两处：哈希核改用
//! `canon::fnv1a64`——与 `generate::fnv_mix` 同一算法同一输出；`entry_hash`
//! 的入参由 `&Project` 改为 `&Media`——它只读 `media.sources`，不读整工程）。

use core_model::{Image, Media, Music, Shot};

fn opt_bool_str(v: Option<bool>) -> &'static str {
    match v {
        None => "none",
        Some(true) => "true",
        Some(false) => "false",
    }
}

/// FNV-1a 64 hex（与指纹同款确定性哈希，不依赖 Rust 版本）。
fn fnv_hex(bytes: &[u8]) -> String {
    format!("{:016x}", crate::canon::fnv1a64(bytes))
}

/// 条目索引记录的规范化文本（video）：字段按固定顺序、desc 按键排序
/// （BTreeMap 已排序），末尾附 `media.sources` 表里的 src 内容哈希。
/// 同一条目同一文本 → 同一哈希（原则⑦）；任一字段变 → 文本变 → 哈希变。
fn canonical_shot(id: &str, shot: &Shot, src_hash: &str) -> String {
    let mut s = String::from("kind=video\n");
    s.push_str(&format!("id={id}\n"));
    s.push_str(&format!("src={}\n", shot.src));
    s.push_str(&format!("src_in={}\n", shot.src_in.0));
    s.push_str(&format!("src_out={}\n", shot.src_out.0));
    s.push_str("cut_points=");
    for (i, cp) in shot.cut_points.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&cp.0.to_string());
    }
    s.push('\n');
    s.push_str(&format!("authorized={}\n", opt_bool_str(shot.authorized)));
    for (k, v) in &shot.desc {
        s.push_str(&format!("desc.{k}={v}\n"));
    }
    if let Some(f) = shot.focus {
        s.push_str(&format!("focus={f}\n"));
    }
    if let Some(q) = &shot.quality {
        s.push_str(&format!(
            "quality.blur={}\nquality.shake={}\nquality.luma={}\nquality.clipped={}\n",
            q.blur, q.shake, q.luma, q.clipped
        ));
    }
    s.push_str(&format!("src_hash={src_hash}\n"));
    s
}

/// 条目索引记录的规范化文本（image）：同 `canonical_shot` 的口径。
fn canonical_image(id: &str, img: &Image, src_hash: &str) -> String {
    let mut s = String::from("kind=image\n");
    s.push_str(&format!("id={id}\n"));
    s.push_str(&format!("src={}\n", img.src));
    for (k, v) in &img.desc {
        s.push_str(&format!("desc.{k}={v}\n"));
    }
    if let Some(w) = img.w {
        s.push_str(&format!("w={w}\n"));
    }
    if let Some(h) = img.h {
        s.push_str(&format!("h={h}\n"));
    }
    s.push_str(&format!("authorized={}\n", opt_bool_str(img.authorized)));
    s.push_str(&format!("src_hash={src_hash}\n"));
    s
}

/// 条目索引记录的规范化文本（music）：同 `canonical_shot` 的口径。
fn canonical_music(id: &str, m: &Music, src_hash: &str) -> String {
    let mut s = String::from("kind=music\n");
    s.push_str(&format!("id={id}\n"));
    s.push_str(&format!("src={}\n", m.src));
    s.push_str(&format!("bpm={}\n", m.bpm));
    s.push_str(&format!("meter={}\n", m.meter));
    s.push_str(&format!("first_bar={}\n", m.first_bar.0));
    s.push_str(&format!("bars={}\n", m.bars));
    s.push_str(&format!("beat={}\n", m.beat.0));
    s.push_str(&format!("src_hash={src_hash}\n"));
    s
}

/// 库里解出的条目（candidate 已按 kind 解析成对应 ID 并查到表里）。
#[derive(Clone, Copy, Debug)]
pub enum LibraryEntry<'a> {
    Image(&'a Image),
    Video(&'a Shot),
    Music(&'a Music),
}

impl<'a> LibraryEntry<'a> {
    pub fn src(&self) -> &'a str {
        match self {
            LibraryEntry::Image(img) => &img.src,
            LibraryEntry::Video(shot) => &shot.src,
            LibraryEntry::Music(m) => &m.src,
        }
    }
}

/// 条目内容哈希（U22）：FNV-1a hex，对条目索引记录的规范化文本做哈希。
/// `id` 是库条目 id（如 `shot:B.2`），`media` 只用来取 `sources` 表里的
/// src 内容哈希（无行时当空串——与锁定时同一口径）。
pub fn entry_hash(entry: &LibraryEntry<'_>, id: &str, media: &Media) -> String {
    let text = match entry {
        LibraryEntry::Image(img) => {
            let src_hash = media
                .sources
                .get(&img.src)
                .map(String::as_str)
                .unwrap_or("");
            canonical_image(id, img, src_hash)
        }
        LibraryEntry::Video(shot) => {
            let src_hash = media
                .sources
                .get(&shot.src)
                .map(String::as_str)
                .unwrap_or("");
            canonical_shot(id, shot, src_hash)
        }
        LibraryEntry::Music(m) => {
            let src_hash = media.sources.get(&m.src).map(String::as_str).unwrap_or("");
            canonical_music(id, m, src_hash)
        }
    };
    fnv_hex(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_model::tick::Tick;
    use core_model::{Quality, ShotWord};

    fn shot_fixture() -> Shot {
        Shot {
            src: "media/b.mp4".to_string(),
            src_in: Tick(0),
            src_out: Tick(20 * 705_600_000),
            cut_points: vec![Tick(5 * 705_600_000)],
            focus: Some(0.8),
            authorized: Some(true),
            desc: [
                ("景别".to_string(), "远".to_string()),
                ("主体".to_string(), "工厂".to_string()),
                ("动作".to_string(), "静止".to_string()),
                ("环境".to_string(), "黄昏".to_string()),
            ]
            .into_iter()
            .collect(),
            quality: Some(Quality {
                blur: 12.5,
                shake: 0.3,
                luma: 120.0,
                clipped: 0.01,
            }),
            words: vec![ShotWord {
                at: Tick(0),
                text: "工厂".to_string(),
            }],
        }
    }

    #[test]
    fn entry_hash_is_deterministic_and_sensitive() {
        let shot = shot_fixture();
        let a = fnv_hex(canonical_shot("shot:B.2", &shot, "aaaa0000").as_bytes());
        let b = fnv_hex(canonical_shot("shot:B.2", &shot, "aaaa0000").as_bytes());
        assert_eq!(a, b, "同一输入两次 entry_hash 相同");
        assert_eq!(a.len(), 16);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        // 换一个条目描述则 entry_hash 变。
        let mut shot2 = shot.clone();
        shot2.desc.insert("主体".to_string(), "夜市".to_string());
        let c = fnv_hex(canonical_shot("shot:B.2", &shot2, "aaaa0000").as_bytes());
        assert_ne!(a, c, "描述变了 entry_hash 必须变");
        // src 内容哈希变了也变（sources 表是哈希输入的一部分）。
        let d = fnv_hex(canonical_shot("shot:B.2", &shot, "bbbb1111").as_bytes());
        assert_ne!(a, d, "src 内容哈希变了 entry_hash 必须变");
        // 换一个条目 id 也变（id 是规范化文本的一部分）。
        let e = fnv_hex(canonical_shot("shot:B.3", &shot, "aaaa0000").as_bytes());
        assert_ne!(a, e, "条目 id 变了 entry_hash 必须变");
    }
}

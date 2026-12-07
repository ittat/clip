//! `{gen:}` 引用写进 `content.yaml`（D88 写侧）：纯函数，只做行编辑。
//!
//! 入口 `write_gen_ref(content_text, kind, slot, gen_id, section_beats)`：
//! - visual：slot `S2.b1.visual[0]` → 该槽位行内映射里 `shot:` 原位换成 `gen:`。
//! - image（U24，D95）：同款行编辑，槽位行内映射里 `image:` 原位换成 `gen:`。
//!   两种 visual 臂的旧键都以槽位现有的键为准：槽位现写 `shot:` 还是 `image:`，
//!   都原位换成 `gen:`（kind 只决定 gen 指向镜头还是图片，不决定旧键；
//!   换掉的是槽位当前内容，见 D89 的取代口径）。
//! - music：slot `S2` → 该段落（`section_beats` 给出的节拍顺序）全部带 music 的
//!   节拍，各自 `cue:` 原位换成 `gen:`。
//!
//! 返回 `(新文本, replaced)`：replaced 是地址 → 旧 id（visual 一个地址；music 按节拍记）。
//! 行内注释与未改动的键原样保留（yedit 行编辑）；写完后函数内自验——重读改后文本确认
//! 目标槽位确为该 gen id，否则报错、不写盘（调用方收到 Err 就不写盘）。
//!
//! 调用方约束（D88）：冻结检查不在这里——调用方（`clip execute`）在锁定决策时查
//! `Project.frozen`，music 不冻结、visual 冻结段整条跳过。

use std::collections::BTreeMap;

use super::visual_target;
use super::yedit::{format_map, parse_map, q, unquote, Doc};

/// 只读：读 content.yaml 里某槽位现有的 `{gen:}` 引用（D104 补写判定用）。
///
/// - video/image：slot 形如 `S2.b1.visual[0]`。槽位写了 `gen:` → `Some(gen-id)`；
///   只写了 `shot:`/`image:`（无引用）→ `None`；槽位缺失/不是行内写法 → `Err`。
///   槽位同时写了 `shot:` 与 `gen:`（混写）时以 gen 为准：引用在，调用方按
///   “已在”处理，不猜、不改。
/// - music：slot 是段落 id，`section_beats` 给出该段落的节拍顺序。全部带 music 的
///   节拍都写了同一个 gen → `Some(gen-id)`；一个都没写 → `None`；
///   部分写了、或两个节拍写了不同的 gen（引用不一致）→ `Err`（不猜，调用方跳过报清）。
/// - 其余 kind → `Err`。
///
/// 不改任何文本（纯读）。
pub fn read_slot_ref(
    content_text: &str,
    kind: &str,
    slot: &str,
    section_beats: &[String],
) -> Result<Option<String>, String> {
    let d = Doc::parse(content_text);
    match kind {
        "video" | "image" => {
            let (beat, idx) = visual_target(slot).ok_or_else(|| {
                format!("slot `{slot}` 不是节拍 visual 槽位（应形如 S2.b1.visual[0]）")
            })?;
            let vi = d
                .find(&["beats", beat, "visual"])
                .ok_or_else(|| {
                    // D127：节拍原本就没有 visual 键时，引用无处读——照 D121
                    // music 口径报清下一步（先加槽位、再跑 execute 补写），
                    // 不让调用方把“读不到”等同于“没有引用”。
                    format!("content.yaml 里找不到 {beat} 的 visual，引用无处读：先在 content.yaml 里给该节拍加上 visual 槽位（visual: [{{shot: 镜头 id, role: a-roll}}]），再跑 clip execute 补写引用")
                })?;
            let j = *d
                .items(vi)
                .get(idx)
                .ok_or_else(|| {
                    // D127：visual 项数不够时同款报清下一步（补第几项）。
                    format!("{beat} 没有 visual[{idx}]，引用无处读：先在 content.yaml 里给该节拍的 visual 补上第 {} 项（- {{shot: 镜头 id, role: a-roll}}），再跑 clip execute 补写引用", idx + 1)
                })?;
            let m = parse_map(&d.item_value(j))
                .ok_or_else(|| "槽位不是行内写法 {a: b}，请手动修改".to_string())?;
            let has = |k: &str| m.iter().any(|(key, _)| unquote(key) == k);
            if has("shot") && has("image") {
                return Err("槽位同时写了 shot: 与 image:，只能写一个".to_string());
            }
            if let Some((_, v)) = m.iter().find(|(k, _)| unquote(k) == "gen") {
                return Ok(Some(unquote(v)));
            }
            if has("shot") || has("image") {
                return Ok(None);
            }
            Err("槽位须写 shot:、image: 或 gen: 之一".to_string())
        }
        "music" => {
            let mut found: Option<String> = None;
            let mut seen_none = false;
            let mut any_music = false;
            for beat in section_beats {
                let Some(mi) = d.find(&["beats", beat.as_str(), "music"]) else {
                    continue;
                };
                any_music = true;
                let m = parse_map(&d.inline_value(mi).unwrap_or_default())
                    .ok_or_else(|| format!("{beat} 的 music 不是行内写法 {{a: b}}，请手动修改"))?;
                let gen = m
                    .iter()
                    .find(|(k, _)| unquote(k) == "gen")
                    .map(|(_, v)| unquote(v));
                match (&found, &gen) {
                    (None, None) => seen_none = true,
                    (None, Some(g)) => found = Some(g.clone()),
                    (Some(_), None) => seen_none = true,
                    (Some(f), Some(g)) if f == g => {}
                    (Some(f), Some(g)) => {
                        return Err(format!(
                            "段落 {slot} 的 music 引用不一致：已有 {f} 与 {g} 两个 gen，请手动处理"
                        ));
                    }
                }
            }
            if !any_music {
                // D121：节拍原本就没有 music 键时，引用无处读——报清下一步，
                // 不让调用方把“读不到”等同于“没有引用”（execute 的 D104 补写
                // 靠这条错误决定跳过还是补写）。
                return Err(format!(
                    "段落 {slot} 里没有 music 槽位，引用无处读：先在 content.yaml 里给该段落的节拍加上 music 槽位（music: {{cue: 配乐 id, fit: bars}}），再跑 clip execute 补写引用"
                ));
            }
            if let Some(f) = &found {
                if seen_none {
                    return Err(format!(
                        "段落 {slot} 的 music 引用不一致：部分节拍没写 gen、已有 {f}，请手动处理"
                    ));
                }
            }
            Ok(found)
        }
        _ => Err(format!("kind `{kind}` 没有 content.yaml 槽位可读引用")),
    }
}

/// 把 `{gen: <gen-id>}` 引用写进 `content.yaml` 文本的对应槽位。
///
/// `section_beats` 只在 music 时用：该段落的节拍 id 列表（structure 顺序）；
/// visual 时忽略，可传空。
pub fn write_gen_ref(
    content_text: &str,
    kind: &str,
    slot: &str,
    gen_id: &str,
    section_beats: &[String],
) -> Result<(String, BTreeMap<String, String>), String> {
    let mut d = Doc::parse(content_text);
    let mut replaced: BTreeMap<String, String> = BTreeMap::new();
    match kind {
        // U24，D95：visual/image 两臂同款行编辑——旧键以槽位现有的为准
        // （`shot:` 或 `image:`，见 `write_visual_ref`）。
        "video" | "image" => {
            let (beat, idx) = visual_target(slot).ok_or_else(|| {
                format!("slot `{slot}` 不是节拍 visual 槽位（应形如 S2.b1.visual[0]）")
            })?;
            write_visual_ref(&mut d, beat, idx, slot, gen_id, &mut replaced)?;
        }
        "music" => {
            write_music_refs(&mut d, slot, gen_id, section_beats, &mut replaced)?;
        }
        _ => {
            return Err(format!("kind `{kind}` 没有 content.yaml 槽位可写引用"));
        }
    }
    // 自验：重读改后文本，确认目标槽位确为该 gen id，否则报错不写盘。
    let after = d.text();
    verify_gen_ref(&after, kind, slot, gen_id, section_beats)?;
    Ok((after, replaced))
}

/// 行内映射里把 `shot:`（或已有的 `gen:`）原位换成 `gen:`，返回旧 id。
/// 两者都有 = 混写，拒绝不猜；两者都没有 = 槽位无效，拒绝。
fn replace_key_in_map(
    inline: &str,
    old_key: &str,
    gen_id: &str,
) -> Result<(String, String), String> {
    let mut m =
        parse_map(inline).ok_or_else(|| "槽位不是行内写法 {a: b}，请手动修改".to_string())?;
    let has_old = m.iter().any(|(k, _)| unquote(k) == old_key);
    let has_gen = m.iter().any(|(k, _)| unquote(k) == "gen");
    if has_old && has_gen {
        return Err(format!("槽位同时写了 {old_key}: 与 gen:，只能写一个"));
    }
    let pos = m
        .iter()
        .position(|(k, _)| unquote(k) == old_key || unquote(k) == "gen")
        .ok_or_else(|| format!("槽位须写 {old_key}: 或 gen: 之一"))?;
    let old = unquote(&m[pos].1);
    m[pos] = ("gen".to_string(), q(gen_id));
    Ok((format_map(&m), old))
}

/// visual 槽位行内映射里把现有的 `shot:` 或 `image:`（或已有的 `gen:`）
/// 原位换成 `gen:`，返回旧 id。旧键以槽位现有的为准：有 `shot:` 用 `shot:`，
/// 只有 `image:` 用 `image:`，只有 `gen:` 时换 gen 本身（重写引用）；
/// `shot:` 与 `image:` 混写、或三者都没有时拒绝，不猜。
fn write_visual_ref(
    d: &mut Doc,
    beat: &str,
    idx: usize,
    slot: &str,
    gen_id: &str,
    replaced: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let vi = d
        .find(&["beats", beat, "visual"])
        .ok_or_else(|| {
            // D127：节拍原本就没有 visual 键时，引用无处写——照 D121 music
            // 口径报清下一步（先加槽位、再跑 execute 补写），execute 不替
            // L2 新建 visual 键。
            format!("content.yaml 里找不到 {beat} 的 visual，引用无处写：先在 content.yaml 里给该节拍加上 visual 槽位（visual: [{{shot: 镜头 id, role: a-roll}}]），再跑 clip execute 补写引用")
        })?;
    let items = d.items(vi);
    let j = *items
        .get(idx)
        .ok_or_else(|| {
            // D127：visual 项数不够时同款报清下一步（补第几项）。
            format!("{beat} 没有 visual[{idx}]，引用无处写：先在 content.yaml 里给该节拍的 visual 补上第 {} 项（- {{shot: 镜头 id, role: a-roll}}），再跑 clip execute 补写引用", idx + 1)
        })?;
    let inline = d.item_value(j);
    let m = parse_map(&inline).ok_or_else(|| "槽位不是行内写法 {a: b}，请手动修改".to_string())?;
    let has = |k: &str| m.iter().any(|(key, _)| unquote(key) == k);
    let (has_shot, has_image, has_gen) = (has("shot"), has("image"), has("gen"));
    if has_shot && has_image {
        return Err("槽位同时写了 shot: 与 image:，只能写一个".to_string());
    }
    // 只有 gen 时传 "shot"：replace_key_in_map 里 has_old 为假、has_gen 为真，
    // 定位到 gen 键原位替换（重写引用）。
    let old_key = if has_shot {
        "shot"
    } else if has_image {
        "image"
    } else if has_gen {
        "shot"
    } else {
        return Err("槽位须写 shot:、image: 或 gen: 之一".to_string());
    };
    let (new_inline, old) = replace_key_in_map(&inline, old_key, gen_id)?;
    d.set_item(j, &new_inline);
    replaced.insert(slot.to_string(), old);
    Ok(())
}

fn write_music_refs(
    d: &mut Doc,
    section: &str,
    gen_id: &str,
    section_beats: &[String],
    replaced: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let mut wrote = 0;
    for beat in section_beats {
        let Some(mi) = d.find(&["beats", beat.as_str(), "music"]) else {
            continue;
        };
        let inline = d.inline_value(mi).unwrap_or_default();
        if inline.is_empty() {
            return Err(format!("{beat} 的 music 不是行内写法 {{a: b}}，请手动修改"));
        }
        let (new_inline, old) = replace_key_in_map(&inline, "cue", gen_id)?;
        d.set_inline(mi, &new_inline)
            .map_err(|e| format!("{beat} 的 music 改写失败：{e}"))?;
        replaced.insert(beat.clone(), old);
        wrote += 1;
    }
    if wrote == 0 {
        // D121：节拍原本就没有 music 键时，引用无处写——不是“写失败”，是
        // 槽位不存在。execute 不替 L2 新建 music 键（哪一拍配乐、fit 取
        // 什么，是 L2 的决策，不是执行；见 D121），只报清下一步。
        return Err(format!(
            "段落 {section} 里没有 music 槽位，引用无处写：先在 content.yaml 里给该段落的节拍加上 music 槽位（music: {{cue: 配乐 id, fit: bars}}），再跑 clip execute 补写引用"
        ));
    }
    Ok(())
}

/// 自验：改后文本里目标槽位的 gen 值确为该 gen id。
fn verify_gen_ref(
    text: &str,
    kind: &str,
    slot: &str,
    gen_id: &str,
    section_beats: &[String],
) -> Result<(), String> {
    let d = Doc::parse(text);
    match kind {
        // U24，D95：image 的自验与 video 同款（同一槽位形状）。
        "video" | "image" => {
            let (beat, idx) =
                visual_target(slot).ok_or_else(|| format!("slot `{slot}` 不是节拍 visual 槽位"))?;
            let vi = d
                .find(&["beats", beat, "visual"])
                .ok_or_else(|| "自验失败：改后文本里找不到 visual".to_string())?;
            let j = *d
                .items(vi)
                .get(idx)
                .ok_or_else(|| "自验失败：改后文本里找不到 visual 槽位".to_string())?;
            let m = parse_map(&d.item_value(j))
                .ok_or_else(|| "自验失败：改后槽位不是行内写法".to_string())?;
            let got = m
                .iter()
                .find(|(k, _)| unquote(k) == "gen")
                .map(|(_, v)| unquote(v));
            if got.as_deref() != Some(gen_id) {
                return Err(format!(
                    "自验失败：改后 {slot} 的 gen 不是 {gen_id}（读到 {got:?}），不写盘"
                ));
            }
            Ok(())
        }
        "music" => {
            for beat in section_beats {
                let Some(mi) = d.find(&["beats", beat.as_str(), "music"]) else {
                    continue;
                };
                let m = parse_map(&d.inline_value(mi).unwrap_or_default())
                    .ok_or_else(|| "自验失败：改后 music 槽位不是行内写法".to_string())?;
                let got = m
                    .iter()
                    .find(|(k, _)| unquote(k) == "gen")
                    .map(|(_, v)| unquote(v));
                if got.as_deref() != Some(gen_id) {
                    return Err(format!(
                        "自验失败：改后 {beat} 的 music gen 不是 {gen_id}（读到 {got:?}），不写盘"
                    ));
                }
            }
            Ok(())
        }
        _ => Err(format!("kind `{kind}` 没有 content.yaml 槽位可写引用")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTENT: &str = r#"beats:
  S1.b1:
    voice: {narration: "n:S1.1", fit: rigid}
    visual:
      - {shot: "shot:A.1", role: a-roll}
    pause: {after: 0.4s, flex: 0.2s..0.8s}
  S2.b1:
    voice: {narration: "n:S2.1", fit: rigid}
    visual:
      - {shot: "shot:A.2", role: a-roll}   # 不与 S1 重复使用 a.mp4 的同一段
      - {shot: "shot:B.2", role: b-roll, fit: fill, from: "n:S2.1.w5"}   # 从“一开始”切 B-roll
    music: {cue: M1, fit: bars}
    pause: {after: 0.4s, flex: 0.2s..0.8s}
  S2.b2:
    voice: {narration: "n:S2.2", fit: rigid}
    visual:
      - {shot: "shot:B.3", role: b-roll, fit: fill}
    music: {cue: M1, fit: bars}
    pause: {after: 0.6s, flex: 0.2s..1.0s}
"#;

    #[test]
    fn read_slot_ref_visual_states() {
        // D104：gen 在 → Some；只有 shot: → None；槽位缺失 → Err。
        assert_eq!(
            read_slot_ref(CONTENT, "video", "S2.b1.visual[1]", &[]).unwrap(),
            None
        );
        let (with_gen, _) =
            write_gen_ref(CONTENT, "video", "S2.b1.visual[1]", "gen:vid.S2.2", &[]).unwrap();
        assert_eq!(
            read_slot_ref(&with_gen, "video", "S2.b1.visual[1]", &[]).unwrap(),
            Some("gen:vid.S2.2".to_string())
        );
        assert!(read_slot_ref(CONTENT, "video", "S2.b1.visual[5]", &[]).is_err());
        assert!(read_slot_ref(CONTENT, "audio", "S2.b1.visual[1]", &[]).is_err());
    }

    #[test]
    fn read_slot_ref_music_states() {
        // D104：都没写 → None；都写了同一个 → Some；部分写了 → Err（不猜）。
        let beats = ["S2.b1".to_string(), "S2.b2".to_string()];
        assert_eq!(read_slot_ref(CONTENT, "music", "S2", &beats).unwrap(), None);
        let (with_gen, _) = write_gen_ref(CONTENT, "music", "S2", "gen:mus.S2", &beats).unwrap();
        assert_eq!(
            read_slot_ref(&with_gen, "music", "S2", &beats).unwrap(),
            Some("gen:mus.S2".to_string())
        );
        let partial = CONTENT.replace(
            "  S2.b2:\n    voice: {narration: \"n:S2.2\", fit: rigid}\n    visual:\n      - {shot: \"shot:B.3\", role: b-roll, fit: fill}\n    music: {cue: M1, fit: bars}",
            "  S2.b2:\n    voice: {narration: \"n:S2.2\", fit: rigid}\n    visual:\n      - {shot: \"shot:B.3\", role: b-roll, fit: fill}\n    music: {gen: \"gen:mus.S2\", fit: bars}",
        );
        assert!(read_slot_ref(&partial, "music", "S2", &beats).is_err());
        // 段落里没有任何 music 槽位 → Err。
        assert!(read_slot_ref(CONTENT, "music", "S1", &["S1.b1".to_string()]).is_err());
    }

    #[test]
    fn visual_replaces_shot_in_place_and_keeps_rest() {
        let (text, replaced) =
            write_gen_ref(CONTENT, "video", "S2.b1.visual[1]", "gen:vid.S2.2", &[]).unwrap();
        assert_eq!(
            replaced.get("S2.b1.visual[1]").map(String::as_str),
            Some("shot:B.2")
        );
        assert!(
            text.contains("{gen: \"gen:vid.S2.2\", role: b-roll, fit: fill, from: \"n:S2.1.w5\"}"),
            "{text}"
        );
        // 行尾注释与未改动的槽位原样保留。
        assert!(text.contains("# 从“一开始”切 B-roll"), "{text}");
        assert!(text.contains("# 不与 S1 重复使用 a.mp4 的同一段"), "{text}");
        assert!(
            text.contains("{shot: \"shot:A.2\", role: a-roll}"),
            "{text}"
        );
        assert!(
            text.contains("{shot: \"shot:B.3\", role: b-roll, fit: fill}"),
            "{text}"
        );
    }

    #[test]
    fn visual_writing_same_gen_twice_is_stable() {
        let (once, _) =
            write_gen_ref(CONTENT, "video", "S2.b2.visual[0]", "gen:vid.S2.2", &[]).unwrap();
        let (twice, replaced) =
            write_gen_ref(&once, "video", "S2.b2.visual[0]", "gen:vid.S2.2", &[]).unwrap();
        assert_eq!(once, twice, "同一 gen id 再写一次，文本应逐字节不变");
        assert_eq!(
            replaced.get("S2.b2.visual[0]").map(String::as_str),
            Some("gen:vid.S2.2"),
            "第二次写的 replaced 记的是旧 gen id"
        );
    }

    #[test]
    fn visual_mixed_shot_and_gen_is_rejected() {
        let mixed = CONTENT.replace(
            "{shot: \"shot:B.3\", role: b-roll, fit: fill}",
            "{shot: \"shot:B.3\", gen: \"gen:vid.S2.2\", role: b-roll, fit: fill}",
        );
        let err =
            write_gen_ref(&mixed, "video", "S2.b2.visual[0]", "gen:vid.S2.2", &[]).unwrap_err();
        assert!(err.contains("只能写一个"), "{err}");
    }

    #[test]
    fn visual_slot_without_shot_or_gen_is_rejected() {
        let bare = CONTENT.replace(
            "{shot: \"shot:B.3\", role: b-roll, fit: fill}",
            "{role: b-roll, fit: fill}",
        );
        let err =
            write_gen_ref(&bare, "video", "S2.b2.visual[0]", "gen:vid.S2.2", &[]).unwrap_err();
        assert!(err.contains("须写 shot:"), "{err}");
    }

    #[test]
    fn visual_index_out_of_range_is_rejected() {
        let err =
            write_gen_ref(CONTENT, "video", "S2.b1.visual[5]", "gen:vid.S2.2", &[]).unwrap_err();
        assert!(err.contains("没有 visual[5]"), "{err}");
    }

    #[test]
    fn visual_beat_without_visual_slot_is_rejected_with_next_step() {
        // D127：节拍原本就没有 visual 键时，引用无处写——照 D121 music 口径
        // 报清下一步（先加槽位、再跑 execute 补写）。
        const NO_VISUAL: &str = r#"beats:
  S2.b1:
    voice: {narration: "n:S2.1", fit: rigid}
    music: {cue: M1, fit: bars}
"#;
        let err =
            write_gen_ref(NO_VISUAL, "video", "S2.b1.visual[0]", "gen:vid.S2.1", &[]).unwrap_err();
        assert!(err.contains("找不到 S2.b1 的 visual"), "{err}");
        assert!(err.contains("引用无处写"), "{err}");
        assert!(
            err.contains("先在 content.yaml 里给该节拍加上 visual 槽位"),
            "{err}"
        );
        assert!(err.contains("再跑 clip execute 补写引用"), "{err}");
        // 读路径同款：D104 补写判定读不到槽位时也报清下一步。
        let err = read_slot_ref(NO_VISUAL, "video", "S2.b1.visual[0]", &[]).unwrap_err();
        assert!(err.contains("引用无处读"), "{err}");
        assert!(
            err.contains("先在 content.yaml 里给该节拍加上 visual 槽位"),
            "{err}"
        );
        assert!(err.contains("再跑 clip execute 补写引用"), "{err}");
    }

    #[test]
    fn visual_index_out_of_range_is_rejected_with_next_step() {
        // D127：visual 项数不够时，报清补第几项（0-based 槽位 → 第 idx+1 项）。
        let err =
            write_gen_ref(CONTENT, "video", "S2.b1.visual[5]", "gen:vid.S2.2", &[]).unwrap_err();
        assert!(err.contains("没有 visual[5]"), "{err}");
        assert!(err.contains("引用无处写"), "{err}");
        assert!(err.contains("补上第 6 项"), "{err}");
        assert!(err.contains("再跑 clip execute 补写引用"), "{err}");
        let err = read_slot_ref(CONTENT, "video", "S2.b1.visual[5]", &[]).unwrap_err();
        assert!(err.contains("引用无处读"), "{err}");
        assert!(err.contains("补上第 6 项"), "{err}");
    }

    #[test]
    fn visual_bad_slot_is_rejected() {
        let err = write_gen_ref(CONTENT, "video", "S2", "gen:vid.S2.2", &[]).unwrap_err();
        assert!(err.contains("不是节拍 visual 槽位"), "{err}");
    }

    #[test]
    fn music_writes_every_beat_with_a_music_slot() {
        let beats = ["S2.b1".to_string(), "S2.b2".to_string()];
        let (text, replaced) = write_gen_ref(CONTENT, "music", "S2", "gen:mus.S2", &beats).unwrap();
        assert_eq!(replaced.len(), 2);
        assert_eq!(replaced.get("S2.b1").map(String::as_str), Some("M1"));
        assert_eq!(replaced.get("S2.b2").map(String::as_str), Some("M1"));
        assert_eq!(
            text.matches("music: {gen: \"gen:mus.S2\", fit: bars}")
                .count(),
            2,
            "{text}"
        );
        // S1 没有 music 槽位，不动；visual 槽位也不动。
        assert!(!text.contains("S1.b1:\n    music"), "{text}");
        assert!(
            text.contains("{shot: \"shot:B.3\", role: b-roll, fit: fill}"),
            "{text}"
        );
    }

    #[test]
    fn music_beat_without_music_slot_is_left_alone() {
        // 只传 S2.b1：S2.b2 的 music 不动。
        let beats = ["S2.b1".to_string()];
        let (text, replaced) = write_gen_ref(CONTENT, "music", "S2", "gen:mus.S2", &beats).unwrap();
        assert_eq!(replaced.len(), 1);
        assert_eq!(
            text.matches("music: {gen: \"gen:mus.S2\", fit: bars}")
                .count(),
            1,
            "{text}"
        );
        assert!(
            text.matches("music: {cue: M1, fit: bars}").count() == 1,
            "{text}"
        );
    }

    #[test]
    fn music_section_without_any_music_slot_is_rejected() {
        let beats = ["S1.b1".to_string()];
        let err = write_gen_ref(CONTENT, "music", "S1", "gen:mus.S1", &beats).unwrap_err();
        assert!(err.contains("没有 music 槽位"), "{err}");
    }

    #[test]
    fn unknown_kind_is_rejected() {
        let err =
            write_gen_ref(CONTENT, "audio", "S2.b1.visual[1]", "gen:aud.S2.1", &[]).unwrap_err();
        assert!(err.contains("没有 content.yaml 槽位"), "{err}");
    }

    #[test]
    fn image_replaces_image_in_place() {
        // U24，D95：image 臂与 video 同款行编辑——`image:` 原位换成 `gen:`，
        // replaced 记旧图片 id。
        const IMAGE_CONTENT: &str = r#"beats:
  S2.b1:
    visual:
      - {image: img:factory, role: b-roll, fit: fill}
    pause: {after: 0.4s, flex: 0.2s..0.8s}
"#;
        let (text, replaced) = write_gen_ref(
            IMAGE_CONTENT,
            "image",
            "S2.b1.visual[0]",
            "gen:img.S2.1",
            &[],
        )
        .unwrap();
        assert_eq!(
            replaced.get("S2.b1.visual[0]").map(String::as_str),
            Some("img:factory")
        );
        assert!(
            text.contains("{gen: \"gen:img.S2.1\", role: b-roll, fit: fill}"),
            "{text}"
        );
        // video 臂写图片槽位也照常写（换掉的是槽位当前内容，不论旧键是哪个）。
        let (text, replaced) = write_gen_ref(
            IMAGE_CONTENT,
            "video",
            "S2.b1.visual[0]",
            "gen:vid.S2.1",
            &[],
        )
        .unwrap();
        assert_eq!(
            replaced.get("S2.b1.visual[0]").map(String::as_str),
            Some("img:factory")
        );
        assert!(
            text.contains("{gen: \"gen:vid.S2.1\", role: b-roll, fit: fill}"),
            "{text}"
        );
        // image 臂写镜头槽位也照常写（旧键 shot: 原位换成 gen:）。
        let (text, replaced) =
            write_gen_ref(CONTENT, "image", "S2.b1.visual[1]", "gen:img.S2.1", &[]).unwrap();
        assert_eq!(
            replaced.get("S2.b1.visual[1]").map(String::as_str),
            Some("shot:B.2")
        );
        assert!(
            text.contains("{gen: \"gen:img.S2.1\", role: b-roll, fit: fill, from: \"n:S2.1.w5\"}"),
            "{text}"
        );
    }
}

//! 操作：变更集里的一步。JSON 是标准写法（MCP 和考试都用它）；CLI 另外支持文本写法，
//! 解析成同样的结构。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// `S2.b1.pause` / `S2.b1.pause.flex` / `S2.budget` / `intent.duration` / `intent.duration.tol`
    Set {
        target: String,
        value: Option<String>,
    },
    /// `S2.b2.visual[0]` → `shot:C.08`
    Swap {
        target: String,
        shot: String,
    },
    /// 调段落顺序：`after` 为空表示移到最前
    Move {
        target: String,
        after: Option<String>,
    },
    /// 删节拍（`S2.b2`）或删句子（`n:S2.2`，删掉用它的节拍）
    Remove {
        target: String,
    },
    /// 打标记：`shot:B.12@+2.4s` → `mk:B.12.goal`
    Mark {
        target: String,
        id: String,
    },
    /// 改补丁的主锚点
    Anchor {
        target: String,
        at: String,
        #[serde(default)]
        offset: Option<String>,
    },
    /// 修整画面槽位的入点/出点（阶段 4 M2）：`S2.b1.visual[1]` 的 `in` 边或 `out` 边
    /// 落到 `shot:B.3@+2.5s`。已有同边修整补丁（cut + 镜头内偏移锚点）时改它的
    /// 锚点，否则新建一个 `{cut: in}` / `{cut: out}` 补丁进 overrides.yaml。
    /// 几何校验（修整点在片段内部）由调用方在 propose 前做；编译时出界会报
    /// patch_out_of_range 冲突，补丁不应用（与 Anchor 同款诚实度）。
    Trim {
        target: String,
        edge: String,
        at: String,
    },
    AddRule {
        id: String,
        scope: BTreeMap<String, String>,
        #[serde(rename = "do")]
        action: BTreeMap<String, String>,
        #[serde(default)]
        examples: Vec<String>,
    },
    /// 改旁白文本（M1 脚本视图）：改 narration.yaml 的 text，must 词必须保留，丢了就拒绝。
    /// 锁文件不动；编译时按旧语速估算新时长，报告里标为待重合成。
    Retext {
        target: String,
        text: String,
    },
    /// 以下动词需要生成管线：`Brief` 写画面简述（L2 字段，阶段 5 M1 落地）；
    /// `Generate` 只接 TTS（改声音，阶段 5 M1 落地），其余 kind 按缺的管线明确拒绝
    Brief {
        target: String,
        brief: BTreeMap<String, String>,
    },
    Generate {
        kind: String,
        #[serde(default)]
        spec: BTreeMap<String, String>,
        slot: String,
    },
    /// 新建段落（阶段 5 T3-03 粗剪）：在 structure.yaml 里加一段（空节拍列表），
    /// 并把它放进 sequence。`after` 缺省 = 追加到末尾。
    /// 位置规则写死（原则 7）：显式 after 插在其后，否则追加到末尾，不猜位置。
    /// ID 由调用方给（原则 5：ID 的主人是创建者），系统只校验格式 + 不存在。
    AddSection {
        id: String,
        role: String,
        #[serde(default)]
        after: Option<String>,
    },
    /// 新建节拍（阶段 5 T3-03 粗剪）：在 content.yaml 里加一拍，同时把它挂进
    /// 所属段落的 beats 列表。`after` 缺省 = 追加到该段末尾。
    /// 节拍 ID 必须以所属段落 ID 开头（加载器已有此规则，这里先验同样的规则）。
    /// narration/shot 都缺省时是一拍纯停顿（只有 pause）：求解器按 pause 计时，
    /// 不崩；有没有意义由断言层判断，动词只保证写出的数据合法（原则 7）。
    /// 默认值写死在动词定义里（原则 5：默认值只有一个主人）：
    /// pause after 0.4s / flex 0.2s..0.8s（夹具多数节拍用的就是这个值），
    /// visual role 缺省 a-roll，fit 缺省 fill（与加载器缺 fit 时的默认值同一值）。
    /// 不接受 music 参数（最小范围；粗剪不依赖音乐，后续如需可另加）。
    AddBeat {
        id: String,
        section: String,
        #[serde(default)]
        after: Option<String>,
        #[serde(default)]
        narration: Option<String>,
        #[serde(default)]
        shot: Option<String>,
        #[serde(default)]
        role: Option<String>,
        #[serde(default)]
        fit: Option<String>,
        #[serde(default)]
        len: Option<String>,
        #[serde(default)]
        pause_after: Option<String>,
        #[serde(default)]
        pause_flex: Option<String>,
    },
    Answer {
        target: String,
        option: String,
    },
    /// 重合成旁白音频（D-29）：`target` 是旁白句 `n:S2.2`，缺省 = 全部需要重合成的句子。
    /// 不改任何源文件：propose 只算计划（哪几句要合成、字数、时长），commit 时才真调
    /// TTS、写锁文件与 gen/ 音频。必须单独成一个变更集，不和别的操作混在一起。
    /// 风险按句数定（由 CLI 层算，它知道缓存状态）：1 句低风险，多句中风险。
    Resynth {
        #[serde(default)]
        target: Option<String>,
    },
}

fn tokens(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut inq, mut quoted) = (false, false);
    for c in line.chars() {
        match c {
            '"' => {
                inq = !inq;
                quoted = true;
            }
            c if c.is_whitespace() && !inq => {
                if !cur.is_empty() || quoted {
                    out.push(std::mem::take(&mut cur));
                }
                quoted = false;
            }
            c => cur.push(c),
        }
    }
    if inq {
        return Err("引号没有闭合".to_string());
    }
    if !cur.is_empty() || quoted {
        out.push(cur);
    }
    Ok(out)
}

/// 一行文本写法 → 操作。
pub fn parse_line(line: &str) -> Result<Op, String> {
    let raw = tokens(line)?;
    let t: Vec<&str> = raw
        .iter()
        .map(String::as_str)
        .filter(|x| *x != "→" && *x != "->")
        .collect();
    let need = |n: usize| {
        if t.len() < n {
            Err(format!("`{line}` 参数不够"))
        } else {
            Ok(())
        }
    };
    let s = |i: usize| t[i].to_string();
    match t.first().copied() {
        Some("set") => {
            need(3)?;
            let value = if matches!(t[2], "none" | "null") {
                None
            } else {
                Some(s(2))
            };
            Ok(Op::Set {
                target: s(1),
                value,
            })
        }
        Some("swap") => {
            need(3)?;
            Ok(Op::Swap {
                target: s(1),
                shot: s(2),
            })
        }
        Some("move") => {
            need(3)?;
            let after = if t[2] == "first" {
                None
            } else {
                let a = t[2]
                    .strip_prefix("after:")
                    .ok_or_else(|| format!("`{line}`：应写成 move S3 after:S4 或 move S3 first"))?;
                Some(a.to_string())
            };
            Ok(Op::Move {
                target: s(1),
                after,
            })
        }
        Some("remove") => {
            need(2)?;
            Ok(Op::Remove { target: s(1) })
        }
        Some("mark") => {
            need(3)?;
            Ok(Op::Mark {
                target: s(1),
                id: s(2),
            })
        }
        Some("anchor") => {
            need(3)?;
            Ok(Op::Anchor {
                target: s(1),
                at: s(2),
                offset: t.get(3).map(|x| (*x).to_string()),
            })
        }
        Some("trim") => {
            need(4)?;
            let edge = s(2);
            if edge != "in" && edge != "out" {
                return Err(format!(
                    "`{line}`：边应写 in（入点）或 out（出点），不是 `{edge}`"
                ));
            }
            Ok(Op::Trim {
                target: s(1),
                edge,
                at: s(3),
            })
        }
        Some("retext") => {
            need(3)?;
            Ok(Op::Retext {
                target: s(1),
                text: s(2),
            })
        }
        Some("answer") => {
            need(3)?;
            Ok(Op::Answer {
                target: s(1),
                option: s(2),
            })
        }
        Some("resynth") => Ok(Op::Resynth {
            target: t.get(1).map(|x| (*x).to_string()),
        }),
        Some(v @ ("add_rule" | "brief" | "generate" | "add_section" | "add_beat")) => {
            Err(format!("`{v}` 请用 JSON 写"))
        }
        Some(v) => Err(format!("未知动词 `{v}`")),
        None => Err("空行".to_string()),
    }
}

/// JSON（数组或单个对象）或文本（一行一个操作，`#` 开头是注释）。
pub fn parse_ops(text: &str) -> Result<Vec<Op>, String> {
    let s = text.trim();
    if s.starts_with('[') {
        return serde_json::from_str::<Vec<Op>>(s).map_err(|e| format!("JSON 操作：{e}"));
    }
    if s.starts_with('{') {
        return serde_json::from_str::<Op>(s)
            .map(|o| vec![o])
            .map_err(|e| format!("JSON 操作：{e}"));
    }
    s.lines()
        .enumerate()
        .map(|(i, l)| (i, l.trim()))
        .filter(|(_, l)| !l.is_empty() && !l.starts_with('#'))
        .map(|(i, l)| parse_line(l).map_err(|e| format!("第 {} 行：{e}", i + 1)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_json_agree() {
        let text = "# 注释\nswap S2.b2.visual[0] → shot:C.08\nset S2.budget none\nmove S3 after:S4\nanchor ov2 ev:B.2.1 +2f\ntrim S2.b1.visual[1] in shot:B.3@+2.5s\n";
        let ops = parse_ops(text).unwrap();
        let json = r#"[
            {"op": "swap", "target": "S2.b2.visual[0]", "shot": "shot:C.08"},
            {"op": "set", "target": "S2.budget", "value": null},
            {"op": "move", "target": "S3", "after": "S4"},
            {"op": "anchor", "target": "ov2", "at": "ev:B.2.1", "offset": "+2f"},
            {"op": "trim", "target": "S2.b1.visual[1]", "edge": "in", "at": "shot:B.3@+2.5s"}
        ]"#;
        assert_eq!(ops, parse_ops(json).unwrap());
        assert_eq!(
            parse_line("retext n:S2.1 \"其实 这个计划\"").unwrap(),
            Op::Retext {
                target: "n:S2.1".into(),
                text: "其实 这个计划".into()
            }
        );
    }

    #[test]
    fn bad_input() {
        assert!(parse_ops("frobnicate x").is_err());
        assert!(parse_ops("swap S2.b1.visual[0]").is_err());
        assert!(parse_ops("add_rule r:2").is_err());
        assert!(parse_ops(r#"{"op": "nope"}"#).is_err());
        assert!(parse_ops("trim S2.b1.visual[1] middle shot:B.3@+2.5s").is_err());
        assert!(parse_ops("trim S2.b1.visual[1] in").is_err());
    }

    #[test]
    fn add_section_and_add_beat_are_json_only() {
        assert!(parse_ops("add_section S9 visual").is_err());
        assert!(parse_ops("add_beat S2.b9 S2").is_err());
        let ops = parse_ops(
            r#"[{"op": "add_section", "id": "S9", "role": "visual"},
                {"op": "add_beat", "id": "S2.b9", "section": "S2", "narration": "n:S2.2", "shot": "shot:B.3"}]"#,
        )
        .unwrap();
        assert_eq!(
            ops[0],
            Op::AddSection {
                id: "S9".into(),
                role: "visual".into(),
                after: None,
            }
        );
        assert_eq!(
            ops[1],
            Op::AddBeat {
                id: "S2.b9".into(),
                section: "S2".into(),
                after: None,
                narration: Some("n:S2.2".into()),
                shot: Some("shot:B.3".into()),
                role: None,
                fit: None,
                len: None,
                pause_after: None,
                pause_flex: None,
            }
        );
    }
}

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
    /// 以下动词需要生成管线或待决队列，这一轮只能识别，不能执行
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
    Answer {
        target: String,
        option: String,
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
        Some(v @ ("add_rule" | "brief" | "generate")) => Err(format!("`{v}` 请用 JSON 写")),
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
        let text = "# 注释\nswap S2.b2.visual[0] → shot:C.08\nset S2.budget none\nmove S3 after:S4\nanchor ov2 ev:B.2.1 +2f\n";
        let ops = parse_ops(text).unwrap();
        let json = r#"[
            {"op": "swap", "target": "S2.b2.visual[0]", "shot": "shot:C.08"},
            {"op": "set", "target": "S2.budget", "value": null},
            {"op": "move", "target": "S3", "after": "S4"},
            {"op": "anchor", "target": "ov2", "at": "ev:B.2.1", "offset": "+2f"}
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
    }
}

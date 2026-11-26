//! 待决队列：从求解报告的冲突生成，写进 `queue.yaml`。
//!
//! - 每个冲突是一项，ID 由冲突类型和对象决定（`q:intent_over`、`q:anchor_diverged:ov2`），
//!   重新编译后不变
//! - 系统给每个选项算好具体操作，并试改一次：能不能做、风险多大、能不能消除这个冲突。
//!   回答（`answer`）就是选一个选项，展开成这些操作，再走正常的 propose / commit
//! - `decidable`：只剩一个选项没被规则禁止时是 `rule`（答案由规则决定），否则是 `judgment`
//!   （要人判断）。编译器已经给出的判断原样保留

use core_model::*;
use core_store::{load, SourceSet};
use serde_json::{json, Map, Value};

use crate::{propose, rej, report_of, secs, Op, Reject};

pub const QUEUE: &str = "queue.yaml";

/// 1 毫秒的 flicks 数：放宽时长时向上取整到毫秒，写进 YAML 才好读
const MS: i64 = 705_600;

/// 冲突里表示“对象”的字段，按顺序取第一个
const SUBJECT_KEYS: &[&str] = &["override", "beat", "section", "clip", "rule", "music"];

/// 冲突列表 → 待决项 ID（与冲突一一对应）。
pub fn item_ids(conflicts: &[Value]) -> Vec<String> {
    let mut seen: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    conflicts
        .iter()
        .map(|c| {
            let code = c["code"].as_str().unwrap_or("unknown");
            let subject = SUBJECT_KEYS.iter().find_map(|k| c[*k].as_str());
            let base = match subject {
                Some(s) => format!("q:{code}:{s}"),
                None => format!("q:{code}"),
            };
            let n = seen.entry(base.clone()).or_insert(0);
            *n += 1;
            if *n == 1 {
                base
            } else {
                format!("{base}#{n}")
            }
        })
        .collect()
}

fn ceil_ms(a: i64) -> i64 {
    if a <= 0 {
        return 0;
    }
    let q = a / MS;
    let q = if a % MS == 0 { q } else { q + 1 };
    q * MS
}

fn summary(o: &Value) -> String {
    let amount = o["amount"].as_i64().map(secs).unwrap_or_default();
    let target = o["target"].as_str().unwrap_or("?");
    match o["op"].as_str().unwrap_or("") {
        "relax" => format!("放宽 L4 时长（差 {amount}）"),
        "remove" => format!("删掉 {target}（省 {amount}）"),
        "unlock" => format!("解除 {target} 的人工固定长度（省 {amount}）"),
        "add" => format!("补充内容约 {amount}"),
        "follow" => format!("按 {} 走", o["anchor"].as_str().unwrap_or("?")),
        other => other.to_string(),
    }
}

/// 选项 → 具体操作。`Err` 是“要人手动处理”的原因。
fn option_ops(p: &Project, c: &Value, pos: usize, opt: &Value) -> Result<Vec<Op>, String> {
    let op = opt["op"].as_str().unwrap_or("");
    let target = opt["target"].as_str().unwrap_or("");
    let amount = opt["amount"].as_i64().unwrap_or(0);
    match op {
        "relax" if target == "intent.duration" => {
            let t = p.intent.target;
            let new = if c["code"] == "intent_under" {
                // 下限 = 目标 × (1 − 容差)：目标要多降 amount / (1 − 容差)
                let r = p.intent.tol;
                let den = i128::from(r.den) - i128::from(r.num);
                if den <= 0 {
                    return Err("容差不小于 100%，没法按比例放宽".to_string());
                }
                let x = i128::from(amount) * i128::from(r.den);
                let need = x / den + i128::from(x % den != 0);
                let need = i64::try_from(need).map_err(|_| "数值溢出".to_string())?;
                t - Tick(ceil_ms(need))
            } else {
                // 上限 = 目标 × (1 + 容差)：目标加 amount 一定够
                t + Tick(ceil_ms(amount))
            };
            if new <= Tick::ZERO {
                return Err("放宽后目标时长不为正，请人手动调整".to_string());
            }
            Ok(vec![Op::Set {
                target: "intent.duration".to_string(),
                value: Some(format_duration(new)),
            }])
        }
        "remove" if !target.is_empty() => Ok(vec![Op::Remove {
            target: target.to_string(),
        }]),
        "follow" => {
            let ov = c["override"].as_str().ok_or("冲突里没有补丁 ID")?;
            let oid = OverrideId::parse(ov).map_err(|e| e.to_string())?;
            let model = p
                .overrides
                .get(&oid)
                .ok_or_else(|| format!("补丁 {ov} 不存在"))?;
            let at = opt["anchor"].as_str().ok_or("选项里没有锚点")?;
            // 选项 A 是主锚点，B、C… 依次对应 alt[0]、alt[1]…
            let offset = if pos == 0 {
                model.anchor.offset
            } else {
                Tick(c["alt"][pos - 1]["offset"].as_i64().unwrap_or(0))
            };
            let offset = (offset != Tick::ZERO).then(|| format_duration(offset));
            Ok(vec![Op::Anchor {
                target: ov.to_string(),
                at: at.to_string(),
                offset,
            }])
        }
        "unlock" => Err(format!(
            "解除 {target} 的人工固定长度：请人在 content.yaml 里改 fit"
        )),
        "add" => Err("要补充内容（写新旁白或加镜头），这一轮还要人手动处理".to_string()),
        _ => Err(format!("`{op}` 选项要人手动处理")),
    }
}

/// 一个选项：算出操作，用 AI 的身份试改一次。
fn evaluate(src: &SourceSet, p: &Project, c: &Value, pos: usize, opt: &Value) -> Value {
    let mut o = json!({
        "id": opt["id"],
        "op": opt["op"],
        "target": opt["target"],
        "summary": summary(opt),
    });
    for key in ["term", "protected_role", "amount", "anchor"] {
        if !opt[key].is_null() {
            o[key] = opt[key].clone();
        }
    }
    match option_ops(p, c, pos, opt) {
        Err(why) => {
            o["status"] = json!("manual");
            o["why"] = json!(why);
        }
        Ok(ops) => {
            o["ops"] = serde_json::to_value(&ops).unwrap_or(Value::Null);
            match propose(src, ops, "ai", "") {
                Ok(prop) => {
                    let resolves = prop.impact["conflicts_removed"]
                        .as_array()
                        .is_some_and(|a| a.contains(&c["code"]));
                    o["status"] = json!("ok");
                    o["risk"] = json!(prop.risk);
                    o["resolves"] = json!(resolves);
                    o["delta"] = prop.impact["delta"].clone();
                    o["adds"] = prop.impact["conflicts_added"].clone();
                }
                Err(r) => {
                    o["status"] = json!(r.code);
                    o["why"] = json!(r.message);
                }
            }
        }
    }
    o
}

fn hint(c: &Value) -> Option<String> {
    match c["code"].as_str()? {
        "solver_changed" => {
            Some("确认求解器升级带来的变化后，运行 clip lock accept <工程>".to_string())
        }
        "unanchored" => Some(format!(
            "用 anchor 给补丁 {} 换一个找得到的锚点，或请人删掉这个补丁",
            c["override"].as_str().unwrap_or("?")
        )),
        _ => None,
    }
}

/// 从当前工程算出待决队列（按冲突在报告里的顺序）。
pub fn build(src: &SourceSet) -> Result<Vec<(String, Value)>, Reject> {
    let p = load(src).map_err(|e| {
        Reject::global(
            "invalid",
            format!("工程本身无效：{e}"),
            Some("先运行 clip validate"),
        )
    })?;
    let r = report_of(src)?;
    let conflicts: Vec<Value> = r["conflicts"].as_array().cloned().unwrap_or_default();
    let mut items = Vec::new();
    for (id, c) in item_ids(&conflicts).into_iter().zip(&conflicts) {
        let options: Vec<Value> = c["options"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(pos, opt)| evaluate(src, &p, c, pos, opt))
            .collect();
        let alive: Vec<&Value> = options
            .iter()
            .filter(|o| o["status"] != "forbidden")
            .collect();
        let decidable = match c["decidable"].as_str() {
            Some(d) => d.to_string(),
            None if alive.len() == 1 => "rule".to_string(),
            None => "judgment".to_string(),
        };
        let forced = (decidable == "rule" && alive.len() == 1).then(|| alive[0]["id"].clone());
        let assignee = match c["assignee"].as_str() {
            Some(a) => a.to_string(),
            None if decidable == "rule" => "any".to_string(),
            None => "human".to_string(),
        };
        let mut item = json!({
            "code": c["code"],
            "blocking": c["blocking"] == true,
            "decidable": decidable,
            "assignee": assignee,
            "options": options,
        });
        for key in ["note", "recommend", "over", "under", "override"] {
            if !c[key].is_null() {
                item[key] = c[key].clone();
            }
        }
        if let Some(f) = forced {
            item["forced"] = f;
        }
        if let Some(h) = hint(c) {
            item["hint"] = json!(h);
        }
        items.push((id, item));
    }
    Ok(items)
}

const HEADER: &str = "# 待决队列：clip 根据求解报告自动生成，不要手改（同步时会覆盖）。\n# 查看：clip queue <工程>    回答：clip answer <工程> <ID> <选项> --by <作者>\n";

/// queue.yaml 的内容。非空时写成 JSON（JSON 也是合法的 YAML），保证确定、好解析。
pub fn render(items: &[(String, Value)]) -> String {
    if items.is_empty() {
        return format!("{HEADER}items: {{}}\n");
    }
    let mut m = Map::new();
    for (id, v) in items {
        m.insert(id.clone(), v.clone());
    }
    let body =
        serde_json::to_string_pretty(&json!({ "items": Value::Object(m) })).unwrap_or_default();
    format!("{HEADER}{body}\n")
}

fn queue_is_empty(text: &str) -> bool {
    let Ok(v) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text) else {
        return true;
    };
    match v.get("items") {
        None => true,
        Some(i) => match i.as_mapping() {
            Some(m) => m.is_empty(),
            None => i.is_null(),
        },
    }
}

/// 需要更新时返回 queue.yaml 的新内容；已是最新返回 `None`。
pub fn sync_text(src: &SourceSet) -> Result<Option<String>, Reject> {
    let items = build(src)?;
    let cur = src.get(QUEUE).unwrap_or("");
    if items.is_empty() {
        return Ok(if queue_is_empty(cur) {
            None
        } else {
            Some(render(&items))
        });
    }
    let text = render(&items);
    Ok(if text == cur { None } else { Some(text) })
}

/// 把 `answer` 展开成选项的具体操作。返回（操作, 回答了哪些待决项）。
pub fn expand(src: &SourceSet, ops: Vec<Op>) -> Result<(Vec<Op>, Vec<String>), Reject> {
    if !ops.iter().any(|o| matches!(o, Op::Answer { .. })) {
        return Ok((ops, Vec::new()));
    }
    let items = build(src)?;
    let mut out = Vec::new();
    let mut answered = Vec::new();
    for (k, op) in ops.into_iter().enumerate() {
        let Op::Answer { target, option } = op else {
            out.push(op);
            continue;
        };
        let item = items
            .iter()
            .find(|(id, _)| *id == target)
            .map(|(_, v)| v)
            .ok_or_else(|| {
                rej(
                    k,
                    "invalid",
                    format!("待决项 {target} 不存在，或者已经解决"),
                    Some("用 queue 查看当前的待决项"),
                )
            })?;
        let opt = item["options"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|o| o["id"] == option.as_str())
            .ok_or_else(|| rej(k, "invalid", format!("{target} 没有选项 {option}"), None))?;
        let why = opt["why"].as_str().unwrap_or("");
        match opt["status"].as_str() {
            Some("manual") => {
                return Err(rej(
                    k,
                    "unsupported",
                    format!("{target} 的选项 {option} 要人手动处理：{why}"),
                    None,
                ))
            }
            Some("forbidden") => {
                return Err(rej(
                    k,
                    "forbidden",
                    format!("{target} 的选项 {option} 被规则禁止：{why}"),
                    Some("选别的选项"),
                ))
            }
            _ => {}
        }
        let expanded: Vec<Op> = serde_json::from_value(opt["ops"].clone())
            .map_err(|e| rej(k, "invalid", format!("选项的操作无法读取：{e}"), None))?;
        out.extend(expanded);
        answered.push(target);
    }
    Ok((out, answered))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{commit, test_fixture, Outcome, Risk};

    /// G-05 的变体：S2.b2 的 B-roll 改为人工固定 6s → 超出 L4 上限，ov2 的两种解释分开
    fn fixed6() -> SourceSet {
        let mut src = test_fixture();
        let c = src.get("content.yaml").unwrap().replace(
            r#"- {shot: "shot:B.3", role: b-roll, fit: fill}"#,
            r#"- {shot: "shot:B.3", role: b-roll, fit: fixed, len: 6s}"#,
        );
        assert!(c.contains("len: 6s"));
        src.insert("content.yaml", c);
        src
    }

    fn item<'a>(items: &'a [(String, Value)], id: &str) -> &'a Value {
        &items.iter().find(|(i, _)| i == id).expect(id).1
    }

    fn opt<'a>(it: &'a Value, id: &str) -> &'a Value {
        it["options"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["id"] == id)
            .expect(id)
    }

    #[test]
    fn clean_project_has_empty_queue() {
        let src = test_fixture();
        assert!(build(&src).unwrap().is_empty());
        assert_eq!(sync_text(&src).unwrap(), None, "items: {{}} 已是最新");
    }

    #[test]
    fn conflicts_become_items_with_evaluated_options() {
        let items = build(&fixed6()).unwrap();
        let over = item(&items, "q:intent_over");
        assert_eq!(over["blocking"], true);
        assert_eq!(over["decidable"], "judgment");
        let a = opt(over, "A");
        assert_eq!(a["status"], "ok");
        assert_eq!(a["resolves"], true);
        assert_eq!(a["risk"], "high");
        assert_eq!(opt(over, "B")["status"], "ok", "删整个开场段");
        assert_eq!(opt(over, "B")["risk"], "high");
        assert_eq!(opt(over, "C")["status"], "manual");
        let div = item(&items, "q:anchor_diverged:ov2");
        assert_eq!(div["decidable"], "judgment");
        assert_eq!(opt(div, "B")["status"], "ok");
        // 渲染后的 queue.yaml 必须能被加载器读懂
        let mut src = fixed6();
        src.insert(QUEUE, render(&items));
        assert!(load(&src).is_ok());
        assert_eq!(sync_text(&src).unwrap(), None);
    }

    #[test]
    fn answer_expands_to_ops() {
        let src = fixed6();
        let ans = |t: &str, o: &str| Op::Answer {
            target: t.into(),
            option: o.into(),
        };
        let prop = propose(&src, vec![ans("q:intent_over", "A")], "ai", "").unwrap();
        assert_eq!(
            prop.ops,
            vec![Op::Set {
                target: "intent.duration".into(),
                value: Some("11.056s".into()),
            }]
        );
        assert_eq!(prop.answers, vec!["q:intent_over".to_string()]);
        assert_eq!(prop.risk, Risk::High);
        assert_eq!(
            propose(&src, vec![ans("q:intent_over", "C")], "ai", "")
                .unwrap_err()
                .code,
            "unsupported"
        );
        assert_eq!(
            propose(&src, vec![ans("q:nope", "A")], "ai", "")
                .unwrap_err()
                .code,
            "invalid"
        );
    }

    #[test]
    fn answering_resolves_item_and_commit_syncs_queue() {
        let src = fixed6();
        let ans = Op::Answer {
            target: "q:anchor_diverged:ov2".into(),
            option: "B".into(),
        };
        let prop = propose(&src, vec![ans], "human", "跟着动作走").unwrap();
        let Outcome::Applied { files, .. } = commit(&src, &prop, false).unwrap() else {
            panic!("人的变更直接生效");
        };
        let ov = &files["overrides.yaml"];
        assert!(ov.contains("anchor: {at: \"ev:B.2.1\", offset: 0.08s}"));
        assert!(!ov.contains("alt:"));
        let q = &files[QUEUE];
        assert!(q.contains("q:intent_over"));
        assert!(!q.contains("anchor_diverged"), "回答后冲突消失");
    }
}

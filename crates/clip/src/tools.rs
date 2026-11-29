//! 读取命令：onboard · view · query · queue。都只读源文件；`queue sync` 只写 queue.yaml。

use std::path::Path;
use std::process::ExitCode;

use core_collab::queue::{build, sync_text, QUEUE};
use core_collab::read::{inspect, onboard, query, view};
use core_store::{list_history, write_edited};
use serde_json::{json, Map, Value};

use crate::ask::{close_question, list_questions};
use crate::change::{internal, print_value, reject_exit};
use crate::{read_src, EXIT_FORMAT};

pub fn onboard_cmd(dir: &Path, json_out: bool) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    let pending = match list_history(dir, "pending") {
        Ok(l) => l.len(),
        Err(e) => return internal(e),
    };
    match onboard(&src, pending) {
        Ok(t) => {
            print_value(&json!({ "text": t }), json_out, &t);
            ExitCode::SUCCESS
        }
        Err(r) => reject_exit(&r, json_out),
    }
}

pub fn view_cmd(dir: &Path, section: Option<&str>, max_chars: usize, json_out: bool) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    match view(&src, section, max_chars) {
        Ok(t) => {
            print_value(&json!({ "text": t }), json_out, &t);
            ExitCode::SUCCESS
        }
        Err(r) => reject_exit(&r, json_out),
    }
}

pub fn query_cmd(dir: &Path, slot: &str, n: usize, json_out: bool) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    let q = match query(&src, slot, n) {
        Ok(q) => q,
        Err(r) => return reject_exit(&r, json_out),
    };
    let mut h = format!(
        "{slot} 当前是 {}，候选：\n",
        q["current"].as_str().unwrap_or("?")
    );
    for c in q["candidates"].as_array().into_iter().flatten() {
        let reuse: Vec<&str> = c["reuse"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let reuse = if reuse.is_empty() {
            String::new()
        } else {
            format!("，重复用素材（{}）", reuse.join("；"))
        };
        let role = c["role"]
            .as_str()
            .map(|r| format!("，在工程里用作 {r}"))
            .unwrap_or_default();
        h.push_str(&format!(
            "  {}  {}，描述相同 {} 项{role}{reuse}\n    swap {slot} {}\n",
            c["shot"].as_str().unwrap_or("?"),
            c["fit"].as_str().unwrap_or("?"),
            c["similar"],
            c["shot"].as_str().unwrap_or("?")
        ));
    }
    print_value(&q, json_out, &h);
    ExitCode::SUCCESS
}

fn item_text(id: &str, it: &Value) -> String {
    let blocking = if it["blocking"] == true {
        "（阻塞）"
    } else {
        ""
    };
    let mut h = format!(
        "{id}{blocking}  {}  指派 {}\n",
        it["decidable"].as_str().unwrap_or("?"),
        it["assignee"].as_str().unwrap_or("?")
    );
    if let Some(n) = it["note"].as_str() {
        h.push_str(&format!("  {n}\n"));
    }
    for o in it["options"].as_array().into_iter().flatten() {
        let status = o["status"].as_str().unwrap_or("?");
        let mut tail = match status {
            "ok" => format!("可以做，{}风险", risk_text(o["risk"].as_str())),
            "manual" => "要人手动处理".to_string(),
            other => format!("不能直接做（{other}）"),
        };
        if o["resolves"] == true {
            tail.push_str("，能消除这个冲突");
        }
        let adds: Vec<&str> = o["adds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !adds.is_empty() {
            tail.push_str(&format!("，但会新增冲突 {}", adds.join("、")));
        }
        let rec = if it["recommend"] == o["id"] {
            " ★推荐"
        } else {
            ""
        };
        h.push_str(&format!(
            "  {}. {}{rec}  [{tail}]\n",
            o["id"].as_str().unwrap_or("?"),
            o["summary"].as_str().unwrap_or("")
        ));
        if let Some(w) = o["why"].as_str() {
            h.push_str(&format!("     {w}\n"));
        }
    }
    if let Some(f) = it["forced"].as_str() {
        h.push_str(&format!(
            "  规则可判定：选 {f}（{}）\n",
            it["why"].as_str().unwrap_or("")
        ));
    }
    if let Some(hint) = it["hint"].as_str() {
        h.push_str(&format!("  怎么办：{hint}\n"));
    }
    h
}

fn risk_text(r: Option<&str>) -> &'static str {
    match r {
        Some("low") => "低",
        Some("medium") => "中",
        Some("high") => "高",
        _ => "?",
    }
}

pub fn queue_cmd(dir: &Path, action: Option<&str>, id: Option<&str>, json_out: bool) -> ExitCode {
    if action == Some("close") {
        let Some(id) = id else {
            eprintln!("用法：clip queue <工程> close <提问 ID>");
            return ExitCode::from(EXIT_FORMAT);
        };
        return match close_question(dir, id) {
            Ok(()) => {
                print_value(
                    &json!({"status": "closed", "id": id}),
                    json_out,
                    &format!("已关闭 {id}\n"),
                );
                ExitCode::SUCCESS
            }
            Err(r) => reject_exit(&r, json_out),
        };
    }
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    match action {
        Some("sync") => match sync_text(&src) {
            Ok(Some(text)) => match write_edited(dir, QUEUE, &text) {
                Ok(()) => {
                    print_value(
                        &json!({"status": "synced"}),
                        json_out,
                        "已同步 queue.yaml（工程版本随之改变，旧提案要重新 propose）\n",
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => internal(e),
            },
            Ok(None) => {
                print_value(
                    &json!({"status": "up_to_date"}),
                    json_out,
                    "queue.yaml 已是最新\n",
                );
                ExitCode::SUCCESS
            }
            Err(r) => reject_exit(&r, json_out),
        },
        Some(other) => {
            eprintln!("未知动作 `{other}`：可选 sync、close");
            ExitCode::from(EXIT_FORMAT)
        }
        None => {
            let items = match build(&src) {
                Ok(i) => i,
                Err(r) => return reject_exit(&r, json_out),
            };
            let synced = matches!(sync_text(&src), Ok(None));
            let mut h = String::new();
            let mut m = Map::new();
            for (id, it) in &items {
                h.push_str(&item_text(id, it));
                m.insert(id.clone(), it.clone());
            }
            let questions = list_questions(dir).unwrap_or_default();
            for q in &questions {
                h.push_str(&format!(
                    "{}（{} 提问）{}\n",
                    q["id"].as_str().unwrap_or("?"),
                    q["by"].as_str().unwrap_or("?"),
                    q["question"].as_str().unwrap_or("")
                ));
                for o in q["options"].as_array().into_iter().flatten() {
                    h.push_str(&format!("  - {}\n", o.as_str().unwrap_or("")));
                }
            }
            if items.is_empty() && questions.is_empty() {
                h.push_str("没有待决项\n");
            } else if !items.is_empty() {
                h.push_str(&format!(
                    "回答：clip answer {} <ID> <选项> --by <作者>\n",
                    dir.display()
                ));
            }
            if !synced {
                h.push_str(&format!(
                    "注意：queue.yaml 还没同步，运行 clip queue {} sync\n",
                    dir.display()
                ));
            }
            print_value(
                &json!({"items": Value::Object(m), "questions": questions, "synced": synced}),
                json_out,
                &h,
            );
            ExitCode::SUCCESS
        }
    }
}

pub fn inspect_cmd(dir: &Path, target: &str) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    match inspect(&src, target) {
        Ok(v) => {
            match v["text"].as_str() {
                Some(t) => print!("{t}"),
                None => println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default()),
            }
            ExitCode::SUCCESS
        }
        Err(r) => reject_exit(&r, false),
    }
}

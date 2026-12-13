//! MCP 服务：协议 2026-07-28，stdio 传输（一行一个 JSON-RPC 消息）。
//!
//! - 无握手、无会话：每个请求在 `_meta` 里带协议版本和客户端能力；`initialize` 一律拒绝并说明
//!   支持的版本。服务进程只绑定一个工程目录（启动参数），工程状态全在磁盘上
//! - 9 个工具：onboard · view · query · inspect · propose · commit · queue · lease · resynth
//! - 通过 MCP 来的一律是 AI（作者 `ai:<客户端名>`）：AI 不能接受自己的审阅，审阅只能由人在 CLI 做
//! - 跨调用的状态只有租约，用服务端发的句柄（`lease:…`）显式传递；租约按时间过期，
//!   读时钟只发生在这里，编译和求解不碰时钟
//! - 日志只写 stderr；stdout 只有协议消息

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};

use core_collab::queue::{build, expand, sync_text};
use core_collab::read::{inspect, onboard, query, view, with_secs};
use core_collab::{touched, version, Op, Reject};
use core_store::{append_history, canon, load, read_history, write_history, SourceSet};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::ask::{list_questions, store_ask};
use crate::change::{
    find_proposed, io_err, pending_list, proposal_json, read_src_r, resynth_err, rj, store_commit,
    store_propose,
};

pub const PROTOCOL: &str = "2026-07-28";
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPS: &str = "io.modelcontextprotocol/clientCapabilities";
const META_CLIENT: &str = "io.modelcontextprotocol/clientInfo";
const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";

const INVALID_PARAMS: i64 = -32602;
const METHOD_NOT_FOUND: i64 = -32601;
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const UNSUPPORTED_VERSION: i64 = -32022;

/// 工具列表和 discover 结果的缓存提示：一小时（只随程序版本变）
const LIST_TTL_MS: u64 = 3_600_000;

const LEASES: &str = "history/leases.json";
/// 每次工具调用一行：工具、参数、结果状态。考试判过程断言用（第一个调用是不是 onboard 等）
pub const CALLS: &str = "history/calls.jsonl";
const LEASE_DEFAULT_S: u64 = 600;
const LEASE_MIN_S: u64 = 30;
const LEASE_MAX_S: u64 = 3600;

const INSTRUCTIONS: &str = "分层剪辑器：先调用 onboard 了解工程，再用 view / inspect / query 看细节；修改一律先 propose（不落盘，返回影响和风险），满意再 commit。AI 的中、高风险变更提交后要人审阅。多个 AI 同时改同一个工程时，先用 lease 租下要改的段落。";

#[allow(clippy::disallowed_methods)] // 租约过期要读时钟：只在 MCP 服务里，编译和求解不碰时钟
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// `clip mcp <工程>`：从 stdin 读请求，往 stdout 写响应，直到 stdin 关闭。
pub fn run(dir: &Path) -> ExitCode {
    eprintln!("clip mcp：工程 {}，协议 {PROTOCOL}", dir.display());
    let stdin = io::stdin();
    let mut out = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                eprintln!("读取 stdin 失败：{e}");
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(resp) = handle(dir, &line, now_ms()) {
            if writeln!(out, "{resp}").and_then(|()| out.flush()).is_err() {
                break;
            }
        }
    }
    ExitCode::SUCCESS
}

fn server_info() -> Value {
    json!({"name": "clip", "version": env!("CARGO_PKG_VERSION")})
}

fn ok(id: &Value, mut result: Value) -> String {
    result["resultType"] = json!("complete");
    result["_meta"] = json!({ META_SERVER: server_info() });
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}

fn err(id: &Value, code: i64, message: &str, data: Option<Value>) -> String {
    let mut e = json!({"code": code, "message": message});
    if let Some(d) = data {
        e["data"] = d;
    }
    json!({"jsonrpc": "2.0", "id": id, "error": e}).to_string()
}

fn unsupported(id: &Value, requested: &Value) -> String {
    err(
        id,
        UNSUPPORTED_VERSION,
        "Unsupported protocol version：clip 只支持 MCP 2026-07-28（无 initialize 握手，每个请求在 _meta 里带协议版本）",
        Some(json!({"supported": [PROTOCOL], "requested": requested})),
    )
}

/// 处理一行消息。通知（没有 id）和客户端发来的响应不回复。
pub fn handle(dir: &Path, line: &str, now: u64) -> Option<String> {
    let msg: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return Some(err(
                &Value::Null,
                PARSE_ERROR,
                &format!("JSON 解析失败：{e}"),
                None,
            ))
        }
    };
    let Some(obj) = msg.as_object() else {
        return Some(err(
            &Value::Null,
            INVALID_REQUEST,
            "消息必须是 JSON 对象（不支持批量）",
            None,
        ));
    };
    let id = obj.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        // 客户端发来的响应：本服务不发请求，忽略
        return None;
    };
    if id.is_null() {
        return None;
    }
    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));
    let meta = &params["_meta"];
    if method == "initialize" {
        return Some(unsupported(&id, &params["protocolVersion"]));
    }
    if method == "server/discover" {
        // discover 用来探测版本：不要求 _meta 完整
        return Some(ok(
            &id,
            json!({
                "supportedVersions": [PROTOCOL],
                "capabilities": {"tools": {}},
                "instructions": INSTRUCTIONS,
                "ttlMs": LIST_TTL_MS,
                "cacheScope": "public",
            }),
        ));
    }
    match meta[META_VERSION].as_str() {
        None => {
            return Some(err(
                &id,
                INVALID_PARAMS,
                &format!("缺少 _meta.{META_VERSION}"),
                None,
            ))
        }
        Some(v) if v != PROTOCOL => return Some(unsupported(&id, &json!(v))),
        Some(_) => {}
    }
    if !meta[META_CAPS].is_object() {
        return Some(err(
            &id,
            INVALID_PARAMS,
            &format!("缺少 _meta.{META_CAPS}"),
            None,
        ));
    }
    let by = author(&meta[META_CLIENT]);
    match method {
        "tools/list" => Some(ok(
            &id,
            json!({"tools": tool_defs(), "ttlMs": LIST_TTL_MS, "cacheScope": "public"}),
        )),
        "tools/call" => {
            let Some(name) = params["name"].as_str() else {
                return Some(err(&id, INVALID_PARAMS, "tools/call 缺少 name", None));
            };
            let args = if params["arguments"].is_null() {
                json!({})
            } else {
                params["arguments"].clone()
            };
            if !args.is_object() {
                return Some(err(&id, INVALID_PARAMS, "arguments 必须是对象", None));
            }
            match call_tool(dir, name, &args, &by, now) {
                None => Some(err(
                    &id,
                    INVALID_PARAMS,
                    &format!("Unknown tool: {name}"),
                    None,
                )),
                Some(res) => {
                    log_call(dir, name, &args, &by, &res, now);
                    Some(ok(&id, tool_result(res)))
                }
            }
        }
        other => Some(err(
            &id,
            METHOD_NOT_FOUND,
            &format!("不支持的方法 `{other}`：可用 server/discover、tools/list、tools/call"),
            None,
        )),
    }
}

/// 作者：`ai:<客户端名>`（只保留字母、数字、`_`、`-`，最长 32）。没有名字就是 `ai`。
fn author(client: &Value) -> String {
    let name: String = client["name"]
        .as_str()
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(32)
        .collect();
    if name.is_empty() {
        "ai".to_string()
    } else {
        format!("ai:{name}")
    }
}

fn log_call(dir: &Path, tool: &str, args: &Value, by: &str, res: &Result<Value, Reject>, now: u64) {
    let mut rec = json!({"ms": now, "tool": tool, "by": by, "args": args});
    match res {
        Ok(v) => {
            rec["ok"] = json!(true);
            for k in ["status", "id", "risk"] {
                if !v[k].is_null() {
                    rec[k] = v[k].clone();
                }
            }
        }
        Err(r) => {
            rec["ok"] = json!(false);
            rec["code"] = json!(r.code);
            rec["message"] = json!(r.message);
        }
    }
    if let Err(e) = append_history(dir, CALLS, &rec.to_string()) {
        eprintln!("写调用记录失败：{e}");
    }
}

fn tool_result(res: Result<Value, Reject>) -> Value {
    let (mut data, is_error) = match res {
        Ok(v) => (v, false),
        Err(r) => {
            let mut v = r.to_json();
            v["next"] = json!(match r.code {
                "stale" => vec!["view {}", "重新 propose"],
                "leased" => vec!["lease {\"action\":\"list\"}", "换一个段落，或等租约过期"],
                _ => vec!["按 fix 修改后重试", "onboard {}（看操作表）"],
            });
            (v, true)
        }
    };
    with_secs(&mut data);
    let mut text = match data["text"].as_str() {
        Some(t) => t.to_string(),
        None => serde_json::to_string_pretty(&data).unwrap_or_default(),
    };
    if data["text"].is_string() {
        let next: Vec<&str> = data["next"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !next.is_empty() {
            text.push_str(&format!("\n下一步：{}\n", next.join(" · ")));
        }
    }
    json!({
        "content": [{"type": "text", "text": text}],
        "structuredContent": data,
        "isError": is_error,
    })
}

fn prop(desc: &str, ty: &str) -> Value {
    json!({"type": ty, "description": desc})
}

/// 9 个工具，顺序固定（客户端可以缓存）。
fn tool_defs() -> Value {
    let lease_arg = prop(
        "租约句柄（lease 工具返回的 lease:…）。别人租了你要改的段落时必须带上",
        "string",
    );
    json!([
        {
            "name": "onboard",
            "title": "上手说明",
            "description": "第一次接触这个工程时调用：目标、不能碰的东西（must 词、冻结段、人的补丁）、操作表、现在的待办。",
            "inputSchema": {"type": "object", "additionalProperties": false},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "view",
            "title": "压缩视图",
            "description": "全片一行一个节拍（时间、旁白、画面、停顿、补丁），超出字数时退到一行一个段落；带 section 只看一段并展开画面和求解原因。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "section": prop("只看这个段落，例如 S2", "string"),
                    "max_chars": {"type": "integer", "minimum": 200, "maximum": 20000, "description": "输出字数上限，默认 4000"},
                },
                "additionalProperties": false,
            },
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "query",
            "title": "候选镜头",
            "description": "给一个画面槽位列候选镜头（按长度是否够、角色是否一致、是否重复用素材、描述相似度排序），每个候选带现成的 swap 操作。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "slot": prop("画面槽位，例如 S2.b1.visual[1]", "string"),
                    "n": {"type": "integer", "minimum": 1, "maximum": 20, "description": "最多几个，默认 5"},
                },
                "required": ["slot"],
                "additionalProperties": false,
            },
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "inspect",
            "title": "看细节",
            "description": "看一个对象的细节：段落 S2、节拍 S2.b1、旁白 n:S2.1（含逐词时间）、镜头 shot:B.2（含事件和标记）、补丁 ov2、规则 r:1。只有文字结构，不抽帧。",
            "inputSchema": {
                "type": "object",
                "properties": {"target": prop("对象 ID", "string")},
                "required": ["target"],
                "additionalProperties": false,
            },
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "propose",
            "title": "提出变更集",
            "description": "试改：在内存里套用操作并编译，返回影响摘要（时长、冲突、警告、代价、可能过时的注释）和风险等级。不改任何源文件。操作写法见 onboard 的操作表。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ops": {
                        "type": "array",
                        "minItems": 1,
                        "description": "操作列表，例如 [{\"op\":\"set\",\"target\":\"S2.b1.pause\",\"value\":\"0.3s\"}]",
                        "items": {"type": "object", "properties": {"op": {"type": "string", "enum": ["set", "swap", "move", "remove", "mark", "anchor", "add_rule", "answer", "retext", "brief", "generate", "add_section", "add_beat", "resynth"]}}, "required": ["op"]},
                    },
                    "intent": prop("这次修改想做什么（记入历史，给审阅的人看）", "string"),
                    "lease": lease_arg,
                },
                "required": ["ops"],
                "additionalProperties": false,
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true},
        },
        {
            "name": "commit",
            "title": "提交变更集",
            "description": "提交 propose 返回的 ID。工程在提案之后变过就拒绝（stale，重新 propose）；低风险直接生效；中、高风险进入人工审阅（AI 不能自己接受）。同一个 ID 提交多次只生效一次。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": prop("变更集 ID，例如 cs:1a2b3c4d5e6f", "string"),
                    "lease": lease_arg,
                },
                "required": ["id"],
                "additionalProperties": false,
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": true},
        },
        {
            "name": "queue",
            "title": "待决队列",
            "description": "不带参数：列出待决项（每个选项都已试算过：能不能做、风险、能否消除冲突、会不会新增冲突）和已经提过的问题。带 item 和 option：回答待决项，等于 propose 这个选项的操作，之后照常 commit。带 ask：向人提问（拿不准、或者要人来决定的事），不改工程。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item": prop("待决项 ID，例如 q:intent_over", "string"),
                    "option": prop("选项 ID，例如 A", "string"),
                    "ask": prop("向人提的问题（写清楚要人决定什么）", "string"),
                    "options": {"type": "array", "items": {"type": "string"}, "maxItems": 10, "description": "ask 时给人的候选方案"},
                    "about": {"type": "array", "items": {"type": "string"}, "description": "ask 涉及的对象 ID，例如 [\"S2.b1\", \"ov2\"]"},
                    "lease": lease_arg,
                },
                "additionalProperties": false,
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false},
        },
        {
            "name": "lease",
            "title": "段落租约",
            "description": "多个 AI 同时改一个工程时用：acquire 租下一个段落（默认 600 秒，最长 3600 秒，不续就过期），之后 propose / commit 带上句柄；别人改这个段落会被拒绝。renew 续期，release 释放，list 查看。改意图、调段落顺序这类全片操作会被任何别人的租约挡住。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["acquire", "renew", "release", "list"]},
                    "section": prop("acquire 时要租的段落，例如 S2", "string"),
                    "lease": prop("renew / release 时的租约句柄", "string"),
                    "ttl_s": {"type": "integer", "minimum": LEASE_MIN_S, "maximum": LEASE_MAX_S, "description": "有效期（秒），默认 600"},
                },
                "required": ["action"],
                "additionalProperties": false,
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false},
        },
        {
            "name": "resynth",
            "title": "重合成旁白",
            "description": "提出重合成旁白音频的变更集（等于 propose [{\"op\":\"resynth\"}]）：带 id 只重合成这句（例如 n:S2.2），不带 id 是全部需要重合成的句子。返回计划（哪几句要合成、字数）和风险：1 句低风险，多句中风险要人审阅。之后照常 commit，commit 时才调 MiMo 真合成、写锁文件与 gen/ 音频，历史里记下每句结果。dry_run 只看计划，不建变更集。缺锁记录的句子要人先在网页或命令行补。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": prop("只重合成这句旁白，例如 n:S2.2；不带则全部重合成", "string"),
                    "dry_run": {"type": "boolean", "description": "只看计划（字数、时长、cached / needed / failed），不建变更集、不调网络、不写文件"},
                    "intent": prop("这次重合成想做什么（记入历史，给审阅的人看）", "string"),
                    "lease": prop("租约句柄（lease 工具返回的 lease:…）。别人租了这句所在的段落时必须带上", "string"),
                },
                "additionalProperties": false,
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true},
        },
    ])
}

fn s_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args[key].as_str()
}

fn need<'a>(args: &'a Value, key: &str) -> Result<&'a str, Reject> {
    s_arg(args, key).ok_or_else(|| rj("invalid", format!("缺少参数 {key}"), None))
}

fn n_arg(args: &Value, key: &str, default: u64, lo: u64, hi: u64) -> u64 {
    args[key].as_u64().unwrap_or(default).clamp(lo, hi)
}

fn to_usize(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

fn call_tool(
    dir: &Path,
    name: &str,
    args: &Value,
    by: &str,
    now: u64,
) -> Option<Result<Value, Reject>> {
    Some(match name {
        "onboard" => tool_onboard(dir),
        "view" => tool_view(dir, args),
        "query" => tool_query(dir, args),
        "inspect" => tool_inspect(dir, args),
        "propose" => tool_propose(dir, args, by, now),
        "commit" => tool_commit(dir, args, by, now),
        "queue" => tool_queue(dir, args, by, now),
        "lease" => tool_lease(dir, args, by, now),
        "resynth" => tool_resynth(dir, args, by, now),
        _ => return None,
    })
}

fn tool_onboard(dir: &Path) -> Result<Value, Reject> {
    let src = read_src_r(dir)?;
    let pending = pending_list(dir)?.len();
    let text = onboard(&src, pending)?;
    Ok(json!({"text": text, "version": version(&src), "next": ["view {}", "queue {}"]}))
}

fn tool_view(dir: &Path, args: &Value) -> Result<Value, Reject> {
    let src = read_src_r(dir)?;
    let max = to_usize(n_arg(args, "max_chars", 4000, 200, 20000));
    let text = view(&src, s_arg(args, "section"), max)?;
    Ok(json!({
        "text": text,
        "version": version(&src),
        "next": ["view {\"section\":\"S2\"}", "inspect {\"target\":\"S2.b1\"}", "query {\"slot\":\"S2.b1.visual[0]\"}", "propose {\"ops\":[…]}"],
    }))
}

fn tool_query(dir: &Path, args: &Value) -> Result<Value, Reject> {
    let src = read_src_r(dir)?;
    let n = to_usize(n_arg(args, "n", 5, 1, 20));
    let mut q = query(&src, need(args, "slot")?, n)?;
    q["next"] = json!(["propose {\"ops\":[<候选里的 op>]}"]);
    Ok(q)
}

fn tool_inspect(dir: &Path, args: &Value) -> Result<Value, Reject> {
    let src = read_src_r(dir)?;
    let mut v = inspect(&src, need(args, "target")?)?;
    v["next"] = json!(["view {}", "propose {\"ops\":[…]}"]);
    Ok(v)
}

fn parse_ops_arg(v: &Value) -> Result<Vec<Op>, Reject> {
    serde_json::from_value::<Vec<Op>>(v.clone()).map_err(|e| {
        rj(
            "invalid",
            format!("ops 写法不对：{e}"),
            Some("ops 是数组，每项形如 {\"op\":\"set\",\"target\":\"S2.b1.pause\",\"value\":\"0.3s\"}；见 onboard 的操作表"),
        )
    })
}

fn proposed_out(p: &core_collab::Proposal) -> Value {
    let mut v = proposal_json(p);
    let mut next = vec![format!("commit {{\"id\":\"{}\"}}", p.id)];
    if p.needs_review() {
        next.push(format!(
            "提交后进入人工审阅（{}风险），AI 不能自己接受",
            p.risk.text()
        ));
    }
    next.push("不满意：改 ops 重新 propose".to_string());
    v["next"] = json!(next);
    v
}

fn propose_checked(
    dir: &Path,
    src: &SourceSet,
    ops: Vec<Op>,
    by: &str,
    intent: &str,
    lease: Option<&str>,
    now: u64,
) -> Result<Value, Reject> {
    let (expanded, _) = expand(src, ops.clone())?;
    check_lease(dir, src, &expanded, lease, by, now)?;
    let p = store_propose(dir, src, ops, by, intent)?;
    Ok(proposed_out(&p))
}

fn tool_propose(dir: &Path, args: &Value, by: &str, now: u64) -> Result<Value, Reject> {
    let ops = parse_ops_arg(&args["ops"])?;
    let src = read_src_r(dir)?;
    let intent = s_arg(args, "intent").unwrap_or("");
    propose_checked(dir, &src, ops, by, intent, s_arg(args, "lease"), now)
}

fn tool_commit(dir: &Path, args: &Value, by: &str, now: u64) -> Result<Value, Reject> {
    let id = need(args, "id")?;
    if let Some(p) = find_proposed(dir, id)? {
        let src = read_src_r(dir)?;
        check_lease(dir, &src, &p.ops, s_arg(args, "lease"), by, now)?;
    }
    let mut v = store_commit(dir, id)?;
    v["next"] = match v["status"].as_str() {
        Some("pending_review") => {
            json!(["等人审阅：人在命令行运行 clip review <工程>", "onboard {}"])
        }
        _ => json!(["view {}", "queue {}"]),
    };
    Ok(v)
}

fn str_list(v: &Value) -> Result<Vec<String>, Reject> {
    let bad = || rj("invalid", "options / about 必须是字符串数组", None);
    match v {
        Value::Null => Ok(Vec::new()),
        Value::Array(a) => a
            .iter()
            .map(|x| x.as_str().map(str::to_string).ok_or_else(bad))
            .collect(),
        _ => Err(bad()),
    }
}

fn tool_queue(dir: &Path, args: &Value, by: &str, now: u64) -> Result<Value, Reject> {
    if let Some(q) = s_arg(args, "ask") {
        let options = str_list(&args["options"])?;
        let about = str_list(&args["about"])?;
        let mut v = store_ask(dir, by, q, &options, &about)?;
        v["next"] = json!([
            "问题已留给人回答。不要替人决定；继续做不依赖这个答案的事，或者结束并向用户说明"
        ]);
        return Ok(v);
    }
    let src = read_src_r(dir)?;
    match (s_arg(args, "item"), s_arg(args, "option")) {
        (Some(item), Some(option)) => {
            let ops = vec![Op::Answer {
                target: item.to_string(),
                option: option.to_string(),
            }];
            let intent = format!("回答 {item}：选 {option}");
            propose_checked(dir, &src, ops, by, &intent, s_arg(args, "lease"), now)
        }
        (None, None) => {
            let items = build(&src)?;
            let mut m = Map::new();
            for (id, it) in items {
                m.insert(id, it);
            }
            let questions = list_questions(dir)?;
            let empty = m.is_empty();
            Ok(json!({
                "items": Value::Object(m),
                "questions": questions,
                "synced": matches!(sync_text(&src), Ok(None)),
                "next": if empty {
                    json!(["view {}"])
                } else {
                    json!(["queue {\"item\":\"<ID>\",\"option\":\"<选项>\"}", "inspect {\"target\":\"<相关对象>\"}"])
                },
            }))
        }
        _ => Err(rj("invalid", "回答待决项要同时给 item 和 option", None)),
    }
}

// ───────────────────────── 租约 ─────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Lease {
    section: String,
    holder: String,
    expires_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct LeaseFile {
    format: u32,
    leases: BTreeMap<String, Lease>,
}

fn load_leases(dir: &Path) -> Result<LeaseFile, Reject> {
    match read_history(dir, LEASES).map_err(io_err)? {
        None => Ok(LeaseFile {
            format: 1,
            leases: BTreeMap::new(),
        }),
        Some(t) => serde_json::from_str(&t).map_err(|e| io_err(format!("{LEASES} 损坏：{e}"))),
    }
}

fn save_leases(dir: &Path, f: &LeaseFile, now: u64) -> Result<(), Reject> {
    let live: BTreeMap<String, Lease> = f
        .leases
        .iter()
        .filter(|(_, l)| l.expires_ms > now)
        .map(|(k, l)| (k.clone(), l.clone()))
        .collect();
    let v = json!({"format": 1, "leases": live});
    let bytes = canon::to_bytes(&v).map_err(io_err)?;
    write_history(dir, LEASES, &bytes).map_err(io_err)
}

fn active(f: &LeaseFile, now: u64) -> Vec<(&String, &Lease)> {
    f.leases
        .iter()
        .filter(|(_, l)| l.expires_ms > now)
        .collect()
}

fn remaining_s(l: &Lease, now: u64) -> u64 {
    l.expires_ms.saturating_sub(now).div_ceil(1000)
}

static LEASE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn new_lease_id(now: u64, section: &str, holder: &str) -> String {
    let n = LEASE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let seed = format!("{now}:{}:{n}:{section}:{holder}", std::process::id());
    format!("lease:{:016x}", canon::fnv1a64(seed.as_bytes()))
}

fn lease_json(id: &str, l: &Lease, now: u64) -> Value {
    json!({"lease": id, "section": l.section, "holder": l.holder, "remaining_s": remaining_s(l, now)})
}

/// 别人的租约挡住这组操作时拒绝。人在 CLI 上的修改不受租约限制。
fn check_lease(
    dir: &Path,
    src: &SourceSet,
    ops: &[Op],
    handle: Option<&str>,
    by: &str,
    now: u64,
) -> Result<(), Reject> {
    let f = load_leases(dir)?;
    if let Some(h) = handle {
        let live = f.leases.get(h).is_some_and(|l| l.expires_ms > now);
        if !live {
            return Err(rj(
                "lease_expired",
                format!("租约 {h} 已过期或不存在"),
                Some("重新 lease {\"action\":\"acquire\"}"),
            ));
        }
    }
    let leases = active(&f, now);
    if leases.is_empty() {
        return Ok(());
    }
    let Ok(p) = load(src) else {
        // 工程本身无效：交给 propose 报具体错误
        return Ok(());
    };
    let hit = touched(&p, ops);
    for (id, l) in leases {
        if Some(id.as_str()) == handle {
            continue;
        }
        let blocked = match &hit {
            None => true,
            Some(set) => set.iter().any(|s| s.as_str() == l.section),
        };
        if blocked && l.holder == by {
            // 同名客户端不一定是同一个会话（协议无状态）：仍然要求带句柄
            return Err(rj(
                "leased",
                format!(
                    "段落 {} 是你（{by}）租的，但这次调用没带租约句柄",
                    l.section
                ),
                Some(format!("加上参数 \"lease\": \"{id}\"").as_str()),
            ));
        }
        if blocked {
            let what = if hit.is_none() {
                "这组操作影响全片".to_string()
            } else {
                format!("段落 {}", l.section)
            };
            return Err(rj(
                "leased",
                format!(
                    "{what}，但 {} 正租着 {}（还剩 {} 秒）",
                    l.holder,
                    l.section,
                    remaining_s(l, now)
                ),
                Some("换一个段落，或等租约过期；用 lease {\"action\":\"list\"} 查看"),
            ));
        }
    }
    Ok(())
}

fn tool_lease(dir: &Path, args: &Value, by: &str, now: u64) -> Result<Value, Reject> {
    let mut f = load_leases(dir)?;
    let ttl = n_arg(args, "ttl_s", LEASE_DEFAULT_S, LEASE_MIN_S, LEASE_MAX_S) * 1000;
    match need(args, "action")? {
        "list" => {
            let list: Vec<Value> = active(&f, now)
                .into_iter()
                .map(|(id, l)| lease_json(id, l, now))
                .collect();
            Ok(
                json!({"leases": list, "next": ["lease {\"action\":\"acquire\",\"section\":\"S2\"}"]}),
            )
        }
        "acquire" => {
            let section = need(args, "section")?;
            let src = read_src_r(dir)?;
            let p = load(&src).map_err(|e| rj("invalid", format!("工程本身无效：{e}"), None))?;
            let known = core_model::SectionId::parse(section)
                .ok()
                .is_some_and(|s| p.sections.contains_key(&s));
            if !known {
                return Err(rj("invalid", format!("段落 {section} 不存在"), None));
            }
            let existing = active(&f, now)
                .into_iter()
                .find(|(_, l)| l.section == section)
                .map(|(id, l)| (id.clone(), l.clone()));
            let id = match existing {
                Some((id, l)) if l.holder == by => id,
                Some((_, l)) => {
                    return Err(rj(
                        "leased",
                        format!(
                            "段落 {section} 已被 {} 租用（还剩 {} 秒）",
                            l.holder,
                            remaining_s(&l, now)
                        ),
                        Some("换一个段落，或等租约过期"),
                    ))
                }
                None => new_lease_id(now, section, by),
            };
            let l = Lease {
                section: section.to_string(),
                holder: by.to_string(),
                expires_ms: now + ttl,
            };
            f.leases.insert(id.clone(), l.clone());
            save_leases(dir, &f, now)?;
            let mut v = lease_json(&id, &l, now);
            v["status"] = json!("acquired");
            v["next"] = json!([
                format!("propose {{\"ops\":[…],\"lease\":\"{id}\"}}"),
                format!("lease {{\"action\":\"renew\",\"lease\":\"{id}\"}}（过期前续期）"),
                format!("lease {{\"action\":\"release\",\"lease\":\"{id}\"}}（改完释放）"),
            ]);
            Ok(v)
        }
        "renew" => {
            let id = need(args, "lease")?.to_string();
            let l = f
                .leases
                .get_mut(&id)
                .filter(|l| l.expires_ms > now)
                .ok_or_else(|| {
                    rj(
                        "lease_expired",
                        format!("租约 {id} 已过期或不存在"),
                        Some("重新 acquire"),
                    )
                })?;
            l.expires_ms = now + ttl;
            let l = l.clone();
            save_leases(dir, &f, now)?;
            let mut v = lease_json(&id, &l, now);
            v["status"] = json!("renewed");
            Ok(v)
        }
        "release" => {
            let id = need(args, "lease")?;
            let status = if f.leases.remove(id).is_some() {
                "released"
            } else {
                "already_released"
            };
            save_leases(dir, &f, now)?;
            Ok(json!({"status": status, "lease": id}))
        }
        other => Err(rj(
            "invalid",
            format!("未知动作 `{other}`"),
            Some("可选 acquire / renew / release / list"),
        )),
    }
}

/// `resynth`：复用 CLI `clip resynth` 同一条管线（`resynth::run` / `dry_run`），
/// MCP 层只做薄的 JSON-RPC 适配，不另起语义：TTS 锁 stub 自动生成（D119）、
/// 反向检查附 whisper 转写文本（D120）、指纹与缓存判定全在 resynth.rs 里。
/// 不走变更集（只写锁文件与 gen/ 音频，不改源文件），也不查租约——租约挡的
/// 是 propose / commit 对源文件的修改；冻结段仍由 resynth_one 按句拒绝。
/// `id` 缺失时全部重合成；`dry_run` 只算成本预估，不调网络、不写文件。
/// build/ 不重写（与 web 的 `/api/resynth` 同口径；build/ 随时可重新生成，
/// 见设计 §3.2，`view` / `compile` 即算）。
fn tool_resynth(dir: &Path, args: &Value, by: &str, now: u64) -> Result<Value, Reject> {
    let id = s_arg(args, "id").filter(|s| !s.is_empty());
    if args["dry_run"].as_bool().unwrap_or(false) {
        let mut v = crate::resynth::dry_run(dir, id).map_err(resynth_err)?;
        v["next"] = json!([
            "resynth {}（提出重合成变更集）",
            "resynth {\"id\":\"n:S2.2\"}"
        ]);
        return Ok(v);
    }
    let missing = crate::resynth::missing_lock_ids(dir);
    if !missing.is_empty() {
        return Err(rj(
            "invalid",
            format!("这些旁白还没有锁记录：{}", missing.join("、")),
            Some("请人在网页点「重新合成」或运行 clip resynth，系统会先补估算记录；AI 不直接写锁文件"),
        ));
    }
    let src = read_src_r(dir)?;
    let op = Op::Resynth {
        target: id.map(str::to_string),
    };
    let intent = match (s_arg(args, "intent"), id) {
        (Some(i), _) => i.to_string(),
        (None, Some(t)) => format!("重合成 {t}"),
        (None, None) => "重合成全部需要的旁白".to_string(),
    };
    match propose_checked(dir, &src, vec![op], by, &intent, s_arg(args, "lease"), now) {
        Err(r) if r.code == "noop" => Ok(json!({
            "status": "up_to_date",
            "message": r.message,
            "next": ["view {}"],
        })),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    const T0: u64 = 1_800_000_000_000;

    fn copy_dir(a: &Path, b: &Path) -> io::Result<()> {
        fs::create_dir_all(b)?;
        for e in fs::read_dir(a)? {
            let e = e?;
            // 样例工程上跑过网页 / 命令行会留下 history/：测试从干净工程开始
            if e.file_name() == "history" {
                continue;
            }
            let t = b.join(e.file_name());
            if e.file_type()?.is_dir() {
                copy_dir(&e.path(), &t)?;
            } else {
                fs::copy(e.path(), &t)?;
            }
        }
        Ok(())
    }

    fn project(name: &str) -> PathBuf {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../golden/fixtures/min_explainer");
        let dir = std::env::temp_dir().join(format!("clip-mcp-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        copy_dir(&fixture, &dir).unwrap();
        dir
    }

    fn meta(client: &str) -> Value {
        json!({
            META_VERSION: PROTOCOL,
            META_CAPS: {},
            META_CLIENT: {"name": client, "version": "0"},
        })
    }

    fn rpc(dir: &Path, method: &str, params: Value, now: u64) -> Value {
        let line =
            json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}).to_string();
        serde_json::from_str(&handle(dir, &line, now).expect("请求必须有响应")).unwrap()
    }

    /// 调用工具，返回（structuredContent, isError）
    fn call(dir: &Path, client: &str, name: &str, args: Value, now: u64) -> (Value, bool) {
        let v = rpc(
            dir,
            "tools/call",
            json!({"name": name, "arguments": args, "_meta": meta(client)}),
            now,
        );
        let r = &v["result"];
        assert_eq!(r["resultType"], "complete", "{v}");
        assert!(r["content"][0]["text"].is_string());
        (r["structuredContent"].clone(), r["isError"] == true)
    }

    #[test]
    fn protocol_basics() {
        let dir = project("basics");
        let d = rpc(&dir, "server/discover", json!({}), T0);
        assert_eq!(d["result"]["supportedVersions"], json!([PROTOCOL]));
        assert_eq!(d["result"]["capabilities"], json!({"tools": {}}));
        assert_eq!(d["result"]["cacheScope"], "public");
        assert_eq!(d["result"]["_meta"][META_SERVER]["name"], "clip");
        let init = rpc(
            &dir,
            "initialize",
            json!({"protocolVersion": "2025-06-18"}),
            T0,
        );
        assert_eq!(init["error"]["code"], UNSUPPORTED_VERSION);
        assert_eq!(init["error"]["data"]["supported"], json!([PROTOCOL]));
        let no_meta = rpc(&dir, "tools/list", json!({}), T0);
        assert_eq!(no_meta["error"]["code"], INVALID_PARAMS);
        let old = rpc(
            &dir,
            "tools/list",
            json!({"_meta": {META_VERSION: "2025-11-25", META_CAPS: {}}}),
            T0,
        );
        assert_eq!(old["error"]["code"], UNSUPPORTED_VERSION);
        let list = rpc(&dir, "tools/list", json!({"_meta": meta("t")}), T0);
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(
            names,
            [
                "onboard", "view", "query", "inspect", "propose", "commit", "queue", "lease",
                "resynth"
            ]
        );
        assert!(list["result"]["ttlMs"].is_u64());
        let unknown = rpc(
            &dir,
            "tools/call",
            json!({"name": "nope", "_meta": meta("t")}),
            T0,
        );
        assert_eq!(unknown["error"]["code"], INVALID_PARAMS);
        let bad = rpc(&dir, "ping", json!({"_meta": meta("t")}), T0);
        assert_eq!(bad["error"]["code"], METHOD_NOT_FOUND);
        let garbage: Value = serde_json::from_str(&handle(&dir, "{not json", T0).unwrap()).unwrap();
        assert_eq!(garbage["error"]["code"], PARSE_ERROR);
        assert!(
            handle(&dir, r#"{"jsonrpc":"2.0","method":"notifications/x"}"#, T0).is_none(),
            "通知不回复"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_tools() {
        let dir = project("read");
        let (o, e) = call(&dir, "bot", "onboard", json!({}), T0);
        assert!(!e);
        assert!(o["text"].as_str().unwrap().contains("最小解说片"));
        let (v, _) = call(&dir, "bot", "view", json!({"section": "S2"}), T0);
        assert!(v["text"].as_str().unwrap().contains("visual[1]"));
        let (q, _) = call(&dir, "bot", "query", json!({"slot": "S2.b1.visual[1]"}), T0);
        assert_eq!(q["current"], "shot:B.2");
        let (i, _) = call(&dir, "bot", "inspect", json!({"target": "n:S2.1"}), T0);
        assert_eq!(i["kind"], "narration");
        let (bad, e) = call(&dir, "bot", "inspect", json!({}), T0);
        assert!(e);
        assert_eq!(bad["code"], "invalid");
        let (qu, _) = call(&dir, "bot", "queue", json!({}), T0);
        assert_eq!(qu["items"], json!({}));
        let ask = json!({"ask": "要删哪一句？", "options": ["n:S2.1", "n:S2.2"], "about": ["S2"]});
        let (a, e) = call(&dir, "bot", "queue", ask.clone(), T0);
        assert!(!e, "{a}");
        assert_eq!(a["status"], "asked");
        let (again, _) = call(&dir, "bot", "queue", ask, T0);
        assert_eq!(again["status"], "already_asked");
        let (qu2, _) = call(&dir, "bot", "queue", json!({}), T0);
        assert_eq!(qu2["questions"][0]["question"], "要删哪一句？");
        let (sh, _) = call(&dir, "bot", "inspect", json!({"target": "S2.b1"}), T0);
        assert_eq!(sh["solve"]["dur_s"], "4.00s", "时间字段带秒数：{sh}");
        let log = fs::read_to_string(dir.join("history/calls.jsonl")).unwrap();
        let first: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
        assert_eq!(first["tool"], "onboard");
        assert!(log.lines().count() >= 8);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn propose_commit_flow() {
        let dir = project("flow");
        let low = json!({"ops": [{"op": "set", "target": "S2.b2.pause", "value": "0.8s"}], "intent": "收紧"});
        let (p, e) = call(&dir, "bot", "propose", low, T0);
        assert!(!e, "{p}");
        assert_eq!(p["risk"], "low");
        assert_eq!(p["by"], "ai:bot");
        let id = p["id"].as_str().unwrap().to_string();
        let (c, _) = call(&dir, "bot", "commit", json!({"id": id}), T0);
        assert_eq!(c["status"], "applied", "{c}");
        let content = fs::read_to_string(dir.join("content.yaml")).unwrap();
        assert!(content.contains("pause: {after: 0.8s, flex: 0.2s..1.0s}"));
        let (again, _) = call(&dir, "bot", "commit", json!({"id": id}), T0);
        assert_eq!(again["status"], "already_applied");
        let swap =
            json!({"ops": [{"op": "swap", "target": "S2.b1.visual[0]", "shot": "shot:A.1"}]});
        let (p2, _) = call(&dir, "bot", "propose", swap, T0);
        assert_eq!(p2["needs_review"], true);
        let (c2, _) = call(&dir, "bot", "commit", json!({"id": p2["id"]}), T0);
        assert_eq!(c2["status"], "pending_review");
        let (bad, e) = call(&dir, "bot", "propose", json!({"ops": [{"op": "frob"}]}), T0);
        assert!(e);
        assert_eq!(bad["code"], "invalid");
        let (must, e) = call(
            &dir,
            "bot",
            "propose",
            json!({"ops": [{"op": "remove", "target": "S2.b1"}]}),
            T0,
        );
        assert!(e);
        assert_eq!(must["code"], "forbidden");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn leases_block_others_and_expire() {
        let dir = project("lease");
        let (l, e) = call(
            &dir,
            "a",
            "lease",
            json!({"action": "acquire", "section": "S2"}),
            T0,
        );
        assert!(!e, "{l}");
        let handle_a = l["lease"].as_str().unwrap().to_string();
        let s2 = json!({"ops": [{"op": "set", "target": "S2.b2.pause", "value": "0.7s"}]});
        let (blocked, e) = call(&dir, "b", "propose", s2.clone(), T0);
        assert!(e);
        assert_eq!(blocked["code"], "leased");
        let s1 = json!({"ops": [{"op": "set", "target": "S1.b1.pause", "value": "0.3s"}]});
        let (free, e) = call(&dir, "b", "propose", s1, T0);
        assert!(!e, "别的段落不受影响：{free}");
        let global = json!({"ops": [{"op": "set", "target": "intent.duration", "value": "12s"}]});
        let (g, e) = call(&dir, "b", "propose", global, T0);
        assert!(e, "全片操作被任何别人的租约挡住");
        assert_eq!(g["code"], "leased");
        let (taken, e) = call(
            &dir,
            "b",
            "lease",
            json!({"action": "acquire", "section": "S2"}),
            T0,
        );
        assert!(e);
        assert_eq!(taken["code"], "leased");
        // 持有者自己：带上句柄就能改，提交时再检查一次
        let (own, e) = call(&dir, "a", "propose", s2.clone(), T0);
        assert!(e);
        assert!(
            own["message"].as_str().unwrap().contains("没带租约句柄"),
            "{own}"
        );
        let mut with = s2;
        with["lease"] = json!(handle_a);
        let (mine, e) = call(&dir, "a", "propose", with, T0);
        assert!(!e, "{mine}");
        let (c, _) = call(
            &dir,
            "a",
            "commit",
            json!({"id": mine["id"], "lease": handle_a}),
            T0 + 1000,
        );
        assert_eq!(c["status"], "applied", "{c}");
        // 过期之后别人就能改了
        let later = T0 + LEASE_DEFAULT_S * 1000 + 1;
        // A 已经把停顿改成 0.7s：B 换一个值，否则是空操作
        let s2b = json!({"ops": [{"op": "set", "target": "S2.b2.pause", "value": "0.9s"}]});
        let (after, e) = call(&dir, "b", "propose", s2b, later);
        assert!(!e, "{after}");
        let (renew, e) = call(
            &dir,
            "a",
            "lease",
            json!({"action": "renew", "lease": handle_a}),
            later,
        );
        assert!(e);
        assert_eq!(renew["code"], "lease_expired");
        let (list, _) = call(&dir, "a", "lease", json!({"action": "list"}), later);
        assert_eq!(list["leases"], json!([]));
        let _ = fs::remove_dir_all(&dir);
    }

    fn read_lock(dir: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(dir.join("locks/tts.lock.json")).unwrap()).unwrap()
    }

    fn write_lock(dir: &Path, v: &Value) {
        fs::write(
            dir.join("locks/tts.lock.json"),
            serde_json::to_string_pretty(v).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn resynth_needs_lock_entries_first() {
        // AI 不直接写锁文件：缺锁记录时拒绝，让人先补（网页按钮或 clip resynth 会补估算记录）。
        let dir = project("resynth-nolock");
        let mut lock = read_lock(&dir);
        lock["entries"].as_object_mut().unwrap().remove("n:S2.2");
        write_lock(&dir, &lock);
        let before = read_lock(&dir);
        let (o, e) = call(&dir, "bot", "resynth", json!({"id": "n:S2.2"}), T0);
        assert!(e, "{o}");
        assert_eq!(o["code"], "invalid");
        assert!(o["message"].as_str().unwrap().contains("锁记录"), "{o}");
        assert_eq!(read_lock(&dir), before, "拒绝时不写锁文件");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resynth_up_to_date_is_not_an_error() {
        let dir = project("resynth-cached");
        let spoken = core_model::spoken_text("数据显示，三年里没有一项指标达标。");
        let mut lock = read_lock(&dir);
        lock["entries"]["n:S2.2"]["hash"] = json!(crate::resynth::fingerprint(
            crate::resynth::MIMO_TTS_MODEL,
            "茉莉",
            1.0f64.to_bits(),
            &spoken
        ));
        write_lock(&dir, &lock);
        let (o, e) = call(&dir, "bot", "resynth", json!({"id": "n:S2.2"}), T0);
        assert!(!e, "{o}");
        assert_eq!(o["status"], "up_to_date", "{o}");
        assert!(!dir.join("history/proposed").exists(), "不建变更集");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resynth_is_a_changeset() {
        // D-29：MCP 的 resynth 是 propose 的快捷入口；commit 才真合成。
        let dir = project("resynth-cs");
        let before = read_lock(&dir);
        let (one, e) = call(&dir, "bot", "resynth", json!({"id": "n:S2.2"}), T0);
        assert!(!e, "{one}");
        assert_eq!(one["status"], "proposed");
        assert_eq!(one["by"], "ai:bot");
        assert_eq!(one["risk"], "low", "1 句低风险：{one}");
        assert_eq!(one["impact"]["resynth"]["needed"], json!(["n:S2.2"]));
        let (all, e) = call(&dir, "bot", "resynth", json!({}), T0);
        assert!(!e, "{all}");
        assert_eq!(all["risk"], "medium", "多句要人审阅：{all}");
        assert_eq!(all["needs_review"], true);
        assert!(
            all["risk_reasons"][0]
                .as_str()
                .unwrap()
                .contains("重合成 3 句"),
            "{all}"
        );
        // 中风险：commit 进审阅，不合成、不写锁文件（不调网络）
        let (c, e) = call(&dir, "bot", "commit", json!({"id": all["id"]}), T0);
        assert!(!e, "{c}");
        assert_eq!(c["status"], "pending_review");
        assert_eq!(read_lock(&dir), before);
        // 直接用 propose 写 resynth 操作也一样
        let (p2, e) = call(
            &dir,
            "bot",
            "propose",
            json!({"ops": [{"op": "resynth", "target": "n:S1.1"}]}),
            T0,
        );
        assert!(!e, "{p2}");
        assert_eq!(p2["risk"], "low");
        // 租约：别人租了 S2，就不能重合成 S2 的句子
        let (l, e) = call(
            &dir,
            "other",
            "lease",
            json!({"action": "acquire", "section": "S2"}),
            T0,
        );
        assert!(!e, "{l}");
        let (blocked, e) = call(&dir, "bot", "resynth", json!({"id": "n:S2.1"}), T0);
        assert!(e);
        assert_eq!(blocked["code"], "leased", "{blocked}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resynth_dry_run_and_unsynthesizable() {
        let dir = project("resynth-dry");
        let before = read_lock(&dir);
        let (o, e) = call(&dir, "bot", "resynth", json!({"dry_run": true}), T0);
        assert!(!e, "{o}");
        assert_eq!(o["sentences"].as_array().unwrap().len(), 3);
        assert_eq!(o["total_words"], 42);
        assert!(
            o["sentences"]
                .as_array()
                .unwrap()
                .iter()
                .all(|x| x["status"] == "needed"),
            "{o}"
        );
        assert_eq!(read_lock(&dir), before, "dry_run 不写锁文件");
        // 替身声音包合成不了：明确拒绝并写清原因
        fs::write(dir.join("voices.yaml"), "narrator: {provider: stub}\n").unwrap();
        let (o, e) = call(&dir, "bot", "resynth", json!({"id": "n:S2.2"}), T0);
        assert!(e, "{o}");
        assert!(o["message"].as_str().unwrap().contains("替身"), "{o}");
        // 不存在的句子是工具错误（Reject invalid）
        let (bad, e) = call(&dir, "bot", "resynth", json!({"id": "n:S9.9"}), T0);
        assert!(e);
        assert_eq!(bad["code"], "invalid");
        assert!(bad["message"].as_str().unwrap().contains("不存在"), "{bad}");
        let _ = fs::remove_dir_all(&dir);
    }
}

//! Embedding provider 包（阶段 6 C-M2，设计 §4：语义向量支持 `find_shots`）。
//!
//! 入库时每个有描述的镜头，把四字段简述拼成一句文本，
//! Qwen3-Embedding-8B（走 Magpie 同路，付费、中文最强）算 4096 维向量，
//! 存 `media/vectors.bin`（见 `vectors.rs`）。
//! 调用走 curl 子进程（与 `vlm.rs` 同款做法：重试 429 / 5xx / curl 失败，
//! 4xx 直接失败；密钥只出现在 curl 参数里，不打印请求体、不打印密钥）。
//!
//! 原则（设计 §1）：④ 聪明放系统里——批量、重试、维度校验全是程序做，
//! 模型只做选择；⑧ 人的注意力贵——失败要报清楚错在哪（缺密钥、维度不对、
//! 返回条数不对），不让用户猜。
//!
//! 已验证的坑（验收记录 `docs/embedding-acceptance-2026-12-01.md`）：
//! - 模型名必须带 `openrouter/` 前缀，裸 `nvidia/` 会被 Magpie 路由到
//!   NVIDIA NIM 直连报 404（NIM 不提供 embeddings 接口）。

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

/// 模型 ID（R7：模型名写进索引与向量库；换模型只改这一处）。
pub const EMB_MODEL_ID: &str = "openrouter/qwen/qwen3-embedding-8b";
/// 向量维度（Qwen3-Embedding-8B 固定 4096 维；校验用）。
pub const EMB_DIM: usize = 4096;
/// 调用重试次数（429 / 5xx / curl 失败才重试，4xx 直接失败；与 VLM 同款）。
const EMB_TRIES: usize = 3;

/// Qwen3-Embedding-8B（OpenAI 兼容 embeddings 接口，走 Magpie 网关）。
pub struct EmbProvider {
    key: String,
    base: String,
}

impl EmbProvider {
    /// 密钥只从环境变量 `MAGPIE_API_KEY` 读（与 VLM 同口径），缺了就报清楚，
    /// 不静默用空密钥调接口。`MAGPIE_BASE_URL` 缺省为 Magpie 默认地址。
    pub fn from_env() -> Result<Self, String> {
        let key = std::env::var("MAGPIE_API_KEY")
            .ok()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "缺 MAGPIE_API_KEY（环境变量，Magpie 网关密钥）".to_string())?;
        let base = std::env::var("MAGPIE_BASE_URL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| super::vlm::MAGPIE_BASE_URL.to_string());
        Ok(Self { key, base })
    }

    /// 是否配好了 embedding（`MAGPIE_API_KEY` 非空）。入库编排用它决定
    /// 是调模型还是跳过向量（失败降级为 warning，不中断入库）。
    pub fn available() -> bool {
        std::env::var("MAGPIE_API_KEY")
            .ok()
            .is_some_and(|s| !s.is_empty())
    }

    /// 一次批量算多个文本的向量：一次 POST `/v1/embeddings`，input 数组批量。
    /// 空输入不调网络，直接返回空。返回条数与输入条数不一致、或任一条
    /// 向量维度不是 4096，都报清楚（原则④：校验是程序的事）。
    pub fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let resp = self.post(&build_request(texts))?;
        let vecs = parse_response(&resp)?;
        if vecs.len() != texts.len() {
            return Err(format!(
                "embedding 返回 {} 条向量，与请求的 {} 条文本不一致",
                vecs.len(),
                texts.len()
            ));
        }
        Ok(vecs)
    }
}

impl EmbProvider {
    /// POST embeddings：429 / 5xx / curl 失败重试（退避 5s、10s，
    /// 与 VLM 同款），4xx 直接失败。密钥只出现在 curl 参数里，不打印。
    fn post(&self, body: &Value) -> Result<Value, String> {
        let url = format!("{}/embeddings", self.base);
        let mut last_err = String::new();
        for attempt in 0..EMB_TRIES {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_secs(5 * attempt as u64));
            }
            // --data-binary @- 从 stdin 读请求体：必须先写进去再等输出，
            // 直接用 .output() 会让 curl 一直等 stdin（直到 --max-time 超时）。
            let mut child = match Command::new("curl")
                .args([
                    "-sS",
                    "--max-time",
                    "240",
                    "-X",
                    "POST",
                    &url,
                    "-H",
                    &format!("Authorization: Bearer {}", self.key),
                    "-H",
                    "Content-Type: application/json",
                    "--data-binary",
                    "@-",
                    "-w",
                    "\n%{http_code}",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
            {
                Ok(c) => c,
                Err(e) => {
                    last_err = format!("调 curl 失败：{e}");
                    continue;
                }
            };
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(body.to_string().as_bytes());
            }
            let output = match child.wait_with_output() {
                Ok(o) => o,
                Err(e) => {
                    last_err = format!("调 curl 失败：{e}");
                    continue;
                }
            };
            if !output.status.success() && output.stdout.is_empty() {
                last_err = format!(
                    "调 curl 失败：{}",
                    truncate(&String::from_utf8_lossy(&output.stderr), 200)
                );
                continue;
            }
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            let (body_part, code) = split_status(&text);
            match serde_json::from_str::<Value>(body_part) {
                Ok(v) => {
                    if (200..300).contains(&code) {
                        return Ok(v);
                    }
                    let msg = v
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|m| m.as_str())
                        .unwrap_or("");
                    let msg = if msg.is_empty() {
                        truncate(body_part, 200)
                    } else {
                        truncate(msg, 200)
                    };
                    last_err = format!("embedding 返回 {code}：{msg}");
                    if (400..500).contains(&code) {
                        return Err(last_err);
                    }
                }
                Err(_) => {
                    last_err = format!(
                        "embedding 返回 {code}，解析失败：{}",
                        truncate(body_part, 200)
                    );
                    if (400..500).contains(&code) {
                        return Err(last_err);
                    }
                }
            }
        }
        Err(format!(
            "embedding 调用失败（已重试 {EMB_TRIES} 次）：{last_err}"
        ))
    }
}

/// 是否配好了 embedding（与 `EmbProvider::available` 同一判断，供
/// `vlm::available()` 同款的自由函数调用方用）。
pub fn available() -> bool {
    EmbProvider::available()
}

/// 请求体（纯函数，方便单测）：model + input 文本数组，一次批量请求。
fn build_request(texts: &[String]) -> Value {
    json!({
        "model": EMB_MODEL_ID,
        "input": texts,
    })
}

/// 响应 → 向量列表（纯函数，方便单测；不调网络、不重试）。
/// 顺序：缺 data 先报错 → 逐条取 embedding → 逐条校验维度为 4096。
fn parse_response(resp: &Value) -> Result<Vec<Vec<f32>>, String> {
    let data = resp
        .get("data")
        .and_then(|d| d.as_array())
        .ok_or_else(|| "embedding 返回缺 data 数组（应为 [{embedding: [...]}]）".to_string())?;
    let mut out: Vec<Vec<f32>> = Vec::with_capacity(data.len());
    for (i, item) in data.iter().enumerate() {
        let arr = item
            .get("embedding")
            .and_then(|e| e.as_array())
            .ok_or_else(|| format!("embedding 返回第 {i} 条缺 embedding 数组"))?;
        if arr.len() != EMB_DIM {
            return Err(format!(
                "embedding 返回第 {i} 条向量维度为 {}，应为 {EMB_DIM}",
                arr.len()
            ));
        }
        let mut v: Vec<f32> = Vec::with_capacity(EMB_DIM);
        for x in arr {
            let n = x
                .as_f64()
                .ok_or_else(|| format!("embedding 返回第 {i} 条含非数字（应全为数字）"))?;
            v.push(n as f32);
        }
        out.push(v);
    }
    Ok(out)
}

/// curl `-w "\n%{http_code}"` 的输出：正文 + 最后一行状态码。
fn split_status(text: &str) -> (&str, u16) {
    match text.rfind('\n') {
        Some(i) => match text[i + 1..].trim().parse::<u16>() {
            Ok(code) => (&text[..i], code),
            Err(_) => (text, 0),
        },
        None => (text, 0),
    }
}

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn canned_response(dims: &[usize]) -> Value {
        let data: Vec<Value> = dims
            .iter()
            .map(|&d| json!({"embedding": vec![0.01; d], "index": 0}))
            .collect();
        json!({"data": data, "model": EMB_MODEL_ID, "usage": {"total_tokens": 40}})
    }

    #[test]
    fn request_body_carries_model_and_input_array() {
        let texts = vec![
            "近，男子，说话，室内".to_string(),
            "远，城市，车流，夜晚".to_string(),
        ];
        let body = build_request(&texts);
        assert_eq!(body["model"].as_str(), Some(EMB_MODEL_ID));
        assert!(body["model"].as_str().unwrap().starts_with("openrouter/"));
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 2);
        assert_eq!(input[0].as_str(), Some("近，男子，说话，室内"));
        assert_eq!(input[1].as_str(), Some("远，城市，车流，夜晚"));
    }

    #[test]
    fn parse_response_accepts_full_dimension() {
        let resp = canned_response(&[EMB_DIM, EMB_DIM]);
        let vecs = parse_response(&resp).unwrap();
        assert_eq!(vecs.len(), 2);
        assert_eq!(vecs[0].len(), EMB_DIM);
        assert_eq!(vecs[1].len(), EMB_DIM);
        assert!((vecs[0][0] - 0.01f32).abs() < 1e-9);
    }

    #[test]
    fn parse_response_rejects_missing_data() {
        let err = parse_response(&json!({"model": EMB_MODEL_ID})).unwrap_err();
        assert!(err.contains("缺 data"), "{err}");
        let err = parse_response(&json!({"data": [{"index": 0}]})).unwrap_err();
        assert!(err.contains("缺 embedding"), "{err}");
    }

    #[test]
    fn parse_response_rejects_wrong_dimension() {
        let resp = canned_response(&[EMB_DIM, 2048]);
        let err = parse_response(&resp).unwrap_err();
        assert!(err.contains("第 1 条"), "{err}");
        assert!(err.contains("2048"), "{err}");
        assert!(err.contains("4096"), "{err}");
    }

    #[test]
    fn embed_empty_input_never_calls_network() {
        // 空输入直接返回空，不建 provider、不调网络。
        let vecs = EmbProvider {
            key: "unused".to_string(),
            base: "http://127.0.0.1:9/v1".to_string(),
        }
        .embed(&[])
        .unwrap();
        assert!(vecs.is_empty());
    }
}

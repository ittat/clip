//! 视觉模型 provider 包（阶段 6 C-M1，设计 §8：服务商就是一个包）。
//!
//! 入库时每个镜头抽 3 帧，Nemotron 3.5 Super VL（走 Magpie 免费档）写一句
//! 话描述：`{景别, 主体, 动作, 环境}`，与 L2 画面简述同一结构（需求 R1）。
//! 调用走 curl 子进程（与 `resynth.rs` 的 `MimoProvider` 同款做法：
//! 重试 429 / 5xx / curl 失败，4xx 直接失败；密钥只出现在 curl 参数里，
//! 不打印请求体、不打印密钥）。
//!
//! 原则（设计 §1）：④ 聪明放系统里——景别归一化、格式校验、重试全是程序
//! 做，模型只做选择；⑧ 人的注意力贵——失败要报清楚错在哪（缺帧、缺密钥、
//! 模型只返回推理、JSON 不合法、校验不过），不让用户猜。
//!
//! 已验证的坑（验收记录 `docs/vlm-acceptance-2026-11-30.md`）：
//! - 推理默认开启会烧光 token，第一轮 10/10 返回 `content: null`。
//!   请求体必须带 `"reasoning": {"effort": "none"}`，这是硬性要求。
//! - 模型 9/10 把景别写成双字口语（远景/中景/全景），`normalize_scale`
//!   在系统侧确定性归一化，不靠模型改口。
//! - 模型爱在画面外加具体地名/事件关系，PROMPT 里有一句防幻觉的话兜底。

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

/// 模型 ID（R7：模型名写进索引；换模型只改这一处）。
pub const MODEL_ID: &str = "openrouter/nvidia/nemotron-3.5-super-vl:free";
/// Magpie 网关默认地址（Tailscale 内网；`MAGPIE_BASE_URL` 可覆盖）。
pub const MAGPIE_BASE_URL: &str = "http://100.92.255.94:3425/v1";
/// 调用重试次数（429 / 5xx / curl 失败才重试，4xx 直接失败；与 Mimo 同款）。
const VLM_TRIES: usize = 3;

/// 描述提示词。防幻觉那句（“只写画面里能看到的……”）是验收毛边 2 的
/// 缓解：模型会读字幕，读对了是加分，读错/推断了就是污染，所以只允许写
/// 画面里能看到的，人名地名只在画面字幕里出现时才写。
pub const PROMPT: &str = "你是一名视频剪辑助理。以下是同一个镜头的 3 帧画面（按时间顺序）。请用一句话描述这个镜头，只输出 JSON，不要输出其他文字：{\"景别\": \"远/全/中/近/特写 五选一，只输出一个字\", \"主体\": \"画面主体，短语\", \"动作\": \"主体在做什么，短语\", \"环境\": \"画面环境，短语\"}。景别按主体在画面中的大小判断：环境为主是远景，全身带环境是全景，半身是中景，面部或局部细节是近景，极小细节是特写。只写画面里能看到的，不要推断画面外的具体地名、人名、事件原因；人名地名只在画面字幕里出现时才写。";

/// 静帧图片的描述提示词（D98：`clip ingest-image` 用）。
/// 与 `PROMPT` 同一模型、同一四字段结构、同一防幻觉句、同一景别标尺，
/// 只把“3 帧”改成“一张图片”——静帧没有时间维，3 张相同图等于 3 倍 token
/// 买零信息（原则②③），所以单图只发一次，不复用 `describe` 的 3 帧调用。
pub const PROMPT_IMAGE: &str = "你是一名视频剪辑助理。以下是一张图片。请用一句话描述这张图片，只输出 JSON，不要输出其他文字：{\"景别\": \"远/全/中/近/特写 五选一，只输出一个字\", \"主体\": \"画面主体，短语\", \"动作\": \"主体在做什么，短语\", \"环境\": \"画面环境，短语\"}。景别按主体在画面中的大小判断：环境为主是远景，全身带环境是全景，半身是中景，面部或局部细节是近景，极小细节是特写。只写画面里能看到的，不要推断画面外的具体地名、人名、事件原因；人名地名只在画面字幕里出现时才写。";

/// Nemotron 视觉模型（OpenAI 兼容接口，走 Magpie 网关）。
pub struct VlmProvider {
    key: String,
    base: String,
}

impl VlmProvider {
    /// 密钥只从环境变量 `MAGPIE_API_KEY` 读（R8），缺了就报清楚，
    /// 不静默用空密钥调接口。`MAGPIE_BASE_URL` 缺省为 Magpie 默认地址。
    pub fn from_env() -> Result<Self, String> {
        let key = std::env::var("MAGPIE_API_KEY")
            .ok()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "缺 MAGPIE_API_KEY（环境变量，Magpie 网关密钥）".to_string())?;
        let base = std::env::var("MAGPIE_BASE_URL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| MAGPIE_BASE_URL.to_string());
        Ok(Self { key, base })
    }

    /// 描述一个镜头：3 帧（25%/50%/75% 处，按时间顺序）→ 四字段简述。
    /// 失败不重试描述本身（重试只做在 HTTP 层）；任一步失败都报清楚原因。
    pub fn describe(&self, frames: &[PathBuf]) -> Result<BTreeMap<String, String>, String> {
        if frames.len() != 3 {
            return Err(format!(
                "VLM 描述需要 3 帧，实际给了 {} 帧（应为 25%/50%/75% 处的抽帧）",
                frames.len()
            ));
        }
        let mut images = Vec::with_capacity(3);
        for f in frames {
            let bytes = fs::read(f).map_err(|e| format!("读抽帧 {} 失败：{e}", f.display()))?;
            images.push(b64_encode(&bytes));
        }
        let resp = self.post(&build_request(PROMPT, &images))?;
        parse_response(&resp)
    }

    /// 描述一张静帧图片（D98：`clip ingest-image` 用）：单图只发一次。
    /// 与 `describe` 同一模型、同一四字段结构、同一防幻觉句——只把提示词
    /// 里的“3 帧”换成“一张图片”；3 张相同图是 3 倍 token 买零信息，不发。
    /// 失败不重试描述本身（重试只做在 HTTP 层）；任一步失败都报清楚原因。
    pub fn describe_image(
        &self,
        image: &std::path::Path,
    ) -> Result<BTreeMap<String, String>, String> {
        let bytes = fs::read(image).map_err(|e| format!("读图片 {} 失败：{e}", image.display()))?;
        let resp = self.post(&build_request(PROMPT_IMAGE, &[b64_encode(&bytes)]))?;
        parse_response(&resp)
    }
}

impl VlmProvider {
    /// POST chat/completions：429 / 5xx / curl 失败重试（退避 5s、10s，
    /// 与 Mimo 同款），4xx 直接失败。密钥只出现在 curl 参数里，不打印。
    fn post(&self, body: &Value) -> Result<Value, String> {
        let url = format!("{}/chat/completions", self.base);
        let mut last_err = String::new();
        for attempt in 0..VLM_TRIES {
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
                    last_err = format!("VLM 返回 {code}：{msg}");
                    if (400..500).contains(&code) {
                        return Err(last_err);
                    }
                }
                Err(_) => {
                    last_err = format!("VLM 返回 {code}，解析失败：{}", truncate(body_part, 200));
                    if (400..500).contains(&code) {
                        return Err(last_err);
                    }
                }
            }
        }
        Err(format!("VLM 调用失败（已重试 {VLM_TRIES} 次）：{last_err}"))
    }
}

/// 是否配好了 VLM（`MAGPIE_API_KEY` 非空）。入库编排用它决定
/// 是调模型还是留空等人工填（R8 兜底：没有模型时人工按同一格式填）。
pub fn available() -> bool {
    std::env::var("MAGPIE_API_KEY")
        .ok()
        .is_some_and(|s| !s.is_empty())
}

/// 请求体（纯函数，方便单测）：model + 1 条 user 消息
/// （文本提示词 + base64 图片）+ temperature 0 + max_tokens 500
/// + `reasoning.effort: none` + json_object。
///
/// `reasoning` 必须带：已验证的坑，不带它推理默认开，
/// 300 token 全被推理烧掉，答案出不来。
fn build_request(prompt: &str, images_b64: &[String]) -> Value {
    let mut content = vec![json!({"type": "text", "text": prompt})];
    for img in images_b64 {
        content.push(json!({
            "type": "image_url",
            "image_url": {"url": format!("data:image/jpeg;base64,{img}")}
        }));
    }
    json!({
        "model": MODEL_ID,
        "messages": [{"role": "user", "content": content}],
        "temperature": 0,
        "max_tokens": 500,
        "reasoning": {"effort": "none"},
        "response_format": {"type": "json_object"},
    })
}

/// 响应 → 四字段简述（纯函数，方便单测；不调网络、不重试）。
/// 顺序：content 为 null 先报错 → 解析 JSON → 景别归一化
///（原则④：归一化是确定性修正，不靠模型）→ `validate_brief` 校验。
fn parse_response(resp: &Value) -> Result<BTreeMap<String, String>, String> {
    let content = resp["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| "模型只返回了推理，没有答案（检查 reasoning 是否已关）".to_string())?;
    let v: Value = serde_json::from_str(content).map_err(|e| {
        format!(
            "模型返回的不是合法 JSON：{e}（原文：{}）",
            truncate(content, 200)
        )
    })?;
    let field = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string())
            .ok_or_else(|| format!("模型返回的 JSON 缺字段 {k}（须为非空短语）"))
    };
    let scale_raw = field("景别")?;
    let scale = crate::ingest::normalize_scale(&scale_raw).ok_or_else(|| {
        format!(
            "景别 `{scale_raw}` 不合法，应为 远/全/中/近/特写（单字，或远景/全景/中景/近景/特写）"
        )
    })?;
    let mut desc = BTreeMap::new();
    desc.insert("景别".to_string(), scale.to_string());
    for k in ["主体", "动作", "环境"] {
        desc.insert(k.to_string(), field(k)?);
    }
    core_model::validate_brief(&desc).map_err(|e| format!("模型返回的描述未过校验：{e}"))?;
    Ok(desc)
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

/// 标准 base64 编码（带 padding）。不用外部 crate：crates.io 在本机上不通，
/// 自己实现并测向量（`resynth.rs` 的 `b64_decode` 同款做法）。
pub fn b64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prompt_carries_anti_hallucination_rule() {
        assert!(PROMPT.contains("只输出一个字"));
        assert!(PROMPT.contains("只输出 JSON，不要输出其他文字"));
        assert!(PROMPT.contains(
            "只写画面里能看到的，不要推断画面外的具体地名、人名、事件原因；人名地名只在画面字幕里出现时才写"
        ));
    }

    #[test]
    fn request_body_disables_reasoning() {
        let body = build_request(PROMPT, &vec!["aGVsbG8=".to_string(); 3]);
        assert_eq!(body["model"].as_str(), Some(MODEL_ID));
        assert_eq!(body["temperature"].as_i64(), Some(0));
        assert_eq!(body["max_tokens"].as_i64(), Some(500));
        assert_eq!(body["reasoning"]["effort"].as_str(), Some("none"));
        assert_eq!(
            body["response_format"]["type"].as_str(),
            Some("json_object")
        );
        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 4);
        assert_eq!(content[0]["type"].as_str(), Some("text"));
        assert_eq!(content[0]["text"].as_str(), Some(PROMPT));
        for part in &content[1..] {
            assert_eq!(part["type"].as_str(), Some("image_url"));
            assert!(part["image_url"]["url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/jpeg;base64,"));
        }
    }

    #[test]
    fn image_prompt_is_single_image_same_four_fields() {
        // D98：静帧提示词与镜头提示词同一四字段、同一防幻觉句，只改“3 帧”为“一张图片”。
        assert!(PROMPT_IMAGE.contains("以下是一张图片"));
        assert!(!PROMPT_IMAGE.contains("3 帧"));
        assert!(PROMPT_IMAGE.contains("只输出 JSON，不要输出其他文字"));
        assert!(PROMPT_IMAGE.contains(
            "只写画面里能看到的，不要推断画面外的具体地名、人名、事件原因；人名地名只在画面字幕里出现时才写"
        ));
        for k in ["景别", "主体", "动作", "环境"] {
            assert!(PROMPT_IMAGE.contains(k), "缺字段 {k}");
        }
        // 单图请求体只有 2 个 content 块（文本 + 1 张图），不是 4 个。
        let body = build_request(PROMPT_IMAGE, &["aGVsbG8=".to_string()]);
        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["text"].as_str(), Some(PROMPT_IMAGE));
    }

    /// 验收实测的一例（bus_s1，双字口语“远景”）：归一化成单字并过校验。
    #[test]
    fn canned_far_shot_normalizes_and_validates() {
        let resp = json!({
            "choices": [{
                "message": {
                    "content": "{\"景别\": \"远景\", \"主体\": \"两辆公交车\", \"动作\": \"正面相撞停在路边\", \"环境\": \"城市街道，背景为红砖建筑\"}"
                }
            }]
        });
        let desc = parse_response(&resp).unwrap();
        assert_eq!(desc.get("景别").map(String::as_str), Some("远"));
        assert_eq!(desc.get("主体").map(String::as_str), Some("两辆公交车"));
        assert_eq!(
            desc.get("动作").map(String::as_str),
            Some("正面相撞停在路边")
        );
        assert_eq!(
            desc.get("环境").map(String::as_str),
            Some("城市街道，背景为红砖建筑")
        );
        assert_eq!(desc.len(), 4);
    }

    #[test]
    fn null_content_errors_about_reasoning() {
        let resp = json!({
            "choices": [{
                "message": {"content": null, "reasoning": "……"},
                "finish_reason": "length"
            }]
        });
        let err = parse_response(&resp).unwrap_err();
        assert_eq!(err, "模型只返回了推理，没有答案（检查 reasoning 是否已关）");
    }

    #[test]
    fn invalid_scale_and_missing_field_are_clear_errors() {
        let bad_scale = json!({
            "choices": [{"message": {"content": "{\"景别\": \"大特写\", \"主体\": \"手\", \"动作\": \"拧紧螺丝\", \"环境\": \"车间\"}"}}]
        });
        let err = parse_response(&bad_scale).unwrap_err();
        assert!(err.contains("景别 `大特写` 不合法"), "{err}");

        let missing = json!({
            "choices": [{"message": {"content": "{\"景别\": \"近\", \"主体\": \"手\", \"动作\": \"拧紧螺丝\"}"}}]
        });
        let err = parse_response(&missing).unwrap_err();
        assert!(err.contains("缺字段 环境"), "{err}");

        let not_json = json!({
            "choices": [{"message": {"content": "这是一段散文，不是 JSON"}}]
        });
        let err = parse_response(&not_json).unwrap_err();
        assert!(err.contains("不是合法 JSON"), "{err}");
    }

    #[test]
    fn b64_encode_vectors() {
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"a"), "YQ==");
        assert_eq!(b64_encode(b"ab"), "YWI=");
        assert_eq!(b64_encode(b"abc"), "YWJj");
        assert_eq!(b64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(b64_encode(&[0xff, 0xfe, 0xfd]), "//79");
        // 与 resynth.rs 的解码器往返一致。
        assert_eq!(
            crate::resynth::b64_decode(&b64_encode(b"VLM test bytes")).unwrap(),
            b"VLM test bytes"
        );
    }

    #[test]
    fn from_env_reports_missing_key_clearly() {
        // 本模块是唯一读写 MAGPIE_API_KEY 的测试，不与其他测试抢环境变量。
        let saved_key = std::env::var("MAGPIE_API_KEY").ok();
        let saved_base = std::env::var("MAGPIE_BASE_URL").ok();
        // 缺密钥：报错点名，不静默空密钥。
        std::env::remove_var("MAGPIE_API_KEY");
        std::env::remove_var("MAGPIE_BASE_URL");
        assert!(!available());
        let err = match VlmProvider::from_env() {
            Ok(_) => panic!("缺密钥时 from_env 应失败"),
            Err(e) => e,
        };
        assert!(err.contains("MAGPIE_API_KEY"), "{err}");
        // 有密钥：base 缺省为 Magpie 默认地址；显式 base 优先。
        std::env::set_var("MAGPIE_API_KEY", "test-key");
        assert!(available());
        let base = VlmProvider::from_env()
            .unwrap_or_else(|e| panic!("{e}"))
            .base;
        assert_eq!(base, MAGPIE_BASE_URL);
        std::env::set_var("MAGPIE_BASE_URL", "http://127.0.0.1:9/v1");
        let base = VlmProvider::from_env()
            .unwrap_or_else(|e| panic!("{e}"))
            .base;
        assert_eq!(base, "http://127.0.0.1:9/v1");
        // 恢复现场。
        match saved_key {
            Some(v) => std::env::set_var("MAGPIE_API_KEY", v),
            None => std::env::remove_var("MAGPIE_API_KEY"),
        }
        match saved_base {
            Some(v) => std::env::set_var("MAGPIE_BASE_URL", v),
            None => std::env::remove_var("MAGPIE_BASE_URL"),
        }
    }
}

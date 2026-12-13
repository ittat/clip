//! 真实 TTS 重合成（阶段 3 M3）：调 MiMo 合成旁白、写锁文件、去“估算”标签。
//!
//! 管线（设计 §8 五步，provider 做成包）：描述（narration.yaml 的文字 +
//! voices.yaml 的声音包）→ 解析（算缓存指纹）→ 生成（缓存命中复用，否则调
//! MiMo 合成 wav）→ 锁定（写 gen/*.wav + 锁文件）→ 入库（编译时读锁文件；
//! 已锁定的素材换服务商不覆盖）。
//!
//! 触发方式：手动触发。`clip resynth <工程> [句子ID]`、网页端“重新合成”按钮，
//! 或 AI 经 MCP 提出 resynth 变更集。
//! 缺锁记录的句子先自动补估算 stub 再加载（D119），不再要求人手写 stub JSON。
//! retext 本身不动（仍先走估算），resynth 成功后替换锁文件条目、去“估算”标签、
//! 重新求解回显真实总长。不做每次改字自动调 API（避免误触扣费与网络抖动）。
//! 重合成走变更集（D-29，`Op::Resynth`）：propose 只算计划，commit 时 `change`
//! 调本模块的 `run` 真合成，变更集记下作者与每句结果；本模块只是引擎，
//! 自己不记历史。`write_edited` 不写锁文件的守卫原样保留。
//!
//! 词时间：MiMo 不给词级时间戳，改由本地 faster-whisper 转录拿词戳，再按
//! backfill.py 的规则（稿子原文为准，听错的字按序列位置插值）对齐到原文，
//! 锁文件里标 `words_estimated: false`。whisper 不可用或对不齐时回落到等比
//! 估算，标 `words_estimated: true`。总长永远是实测的。
//! 反向检查用本地 faster-whisper 转回文字比对原文，相似度 < 0.9 只警告
//! 并标注，不静默接受；转录失败时标注“反向检查未完成”，不阻塞锁定。
//! MiMo ASR（曾报 402 余额不足）已删掉，不再调；ASR 是可插拔的 trait，
//! 以后换别的 ASR 只换实现，不改管线。
//! 密钥只从环境变量 MIMO_API_KEY 或 ~/workspace/mimo-tts/.env 读，绝不写进
//! 代码、日志、锁文件或提交里。调用走 curl 子进程（与速阅线 tts_mimo.py 同款
//! 做法：同一接口、同一模型、同一重试退避），不向日志打印请求体或密钥。
//!
//! 浮点只出现在秒 ↔ flicks 换算这一处（whisper 的词戳是秒），其余一律整数。

#![allow(clippy::float_arithmetic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use core_collab::generate;
use core_model::{estimate_words, split_words, spoken_text, FLICKS_PER_SECOND};
use core_store::{load, write_tts_lock, SourceSet};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const MIMO_TTS_MODEL: &str = "mimo-v2.5-tts";
pub const MIMO_BASE_URL: &str = "https://api.xiaomimimo.com/v1";
/// 反向检查相似度低于这个千分比就警告（0.9）。
const ASR_WARN_PERMILLE: i64 = 900;
/// 反向检查相似度低于这个千分比记 failed_check（D112，U7 校准 2026-12-04）：
/// 产出与原文完全无关，进待决队列（仍锁定、不阻塞、不删除）。校准依据：
/// 正确配对 960–1000‰、交叉错配 6 对最高 80‰、静音 0，100 落在 (80, 666)
/// 之间；同一音频两次转录可差 334‰（666 vs 1000），100 远离正确配对下沿。
const TTS_FAILED_CHECK_PERMILLE: i64 = 100;
/// 词时间对齐匹配率低于这个千分比就视为对不齐，回落到等比估算：
/// 锚点不到一半时，对齐并不比估算多提供真实信息。
const ALIGN_MIN_PERMILLE: i64 = 500;
/// MiMo 调用重试次数（429 / 5xx / curl 失败才重试，4xx 直接失败）。
const MIMO_TRIES: usize = 3;
/// D119：缺锁记录时自动生成的估算 stub 的语速——每字 0.24s。
/// 设计 §6.6：中文约每秒 4–5 字，0.24s/字 ≈ 4.17 字/秒，落在区间内；
/// 夹具 S2.1 实测 15 字 3.6s，正好是 0.24s/字。整数 flicks，不经过浮点。
const STUB_FLICKS_PER_CHAR: i64 = 169_344_000;

/// 一句旁白的重合成结果。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OutcomeStatus {
    Synthesized,
    Cached,
    /// D119：缺锁记录、又没法真合成时自动生成的估算 stub（不是音频、
    /// 不是失败）：compile 能过，但 dry_run 仍报 needed、页面仍标未合成。
    Stub,
    Failed,
}

#[derive(Clone, Debug)]
pub struct Outcome {
    pub id: String,
    pub status: OutcomeStatus,
    pub detail: String,
    pub dur_cs: Option<i64>,
    pub asr_permille: Option<i64>,
    /// whisper 反向检查听到的原文（D120）：原样存，不加工——专名错听
    /// 本身就是判断“读错还是听错”的证据。JSON 与锁文件都带；文本行
    /// `detail` 只在低于 0.9 需要人判断时才附（原则⑧）。
    pub asr_text: Option<String>,
    pub words_estimated: bool,
}

impl Outcome {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "status": match self.status {
                OutcomeStatus::Synthesized => "synthesized",
                OutcomeStatus::Cached => "cached",
                OutcomeStatus::Stub => "stub",
                OutcomeStatus::Failed => "failed",
            },
            "detail": self.detail,
            "dur_cs": self.dur_cs,
            "asr_permille": self.asr_permille,
            "asr_text": self.asr_text,
            "words_estimated": self.words_estimated,
        })
    }
}

/// TTS 引擎：只合成，返回 wav 字节。
/// 只有 mimo 真调 API；stub 在管线里直接拒掉，不经过这里。
pub trait TtsProvider {
    fn synth(&self, text: &str, voice: &str) -> Result<Vec<u8>, String>;
}

/// ASR 校验：转录音频，返回全文与词级时间戳（秒）。可插拔：现在是本地
/// faster-whisper，以后换别的 ASR 只换实现，不改管线。
pub struct AsrWord {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

pub struct Transcript {
    pub text: String,
    pub words: Vec<AsrWord>,
}

pub trait AsrProvider {
    fn transcribe(&self, wav_path: &Path) -> Result<Transcript, String>;
}

/// MiMo（OpenAI 兼容接口）：只做 TTS（`mimo-v2.5-tts` 预设音色）。
/// ASR 不走 MiMo（曾报 402 余额不足），见 `WhisperAsr`。
pub struct MimoProvider {
    key: String,
    base: String,
}

impl MimoProvider {
    /// 密钥：先读环境变量 MIMO_API_KEY，再读 ~/workspace/mimo-tts/.env。
    /// 找不到就报错，不静默用空密钥调接口。
    pub fn from_env() -> Result<Self, String> {
        let key = std::env::var("MIMO_API_KEY")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(read_key_from_dotenv)
            .ok_or_else(|| {
                "缺 MIMO_API_KEY（环境变量，或 ~/workspace/mimo-tts/.env 里写 MIMO_API_KEY=…）"
                    .to_string()
            })?;
        let base = std::env::var("MIMO_BASE_URL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| MIMO_BASE_URL.to_string());
        Ok(Self { key, base })
    }
}

fn read_key_from_dotenv() -> Option<String> {
    let home = std::env::var("HOME").ok()?;
    let text = fs::read_to_string(format!("{home}/workspace/mimo-tts/.env")).ok()?;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("MIMO_API_KEY=") {
            let v = v.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

impl TtsProvider for MimoProvider {
    fn synth(&self, text: &str, voice: &str) -> Result<Vec<u8>, String> {
        let body = json!({
            "model": MIMO_TTS_MODEL,
            "messages": [{"role": "assistant", "content": text}],
            "audio": {"format": "wav", "voice": voice},
        });
        let resp = self.post(&body)?;
        let data = resp["choices"][0]["message"]["audio"]["data"]
            .as_str()
            .ok_or_else(|| {
                "MiMo 返回里没有音频数据（choices[0].message.audio.data 缺失）".to_string()
            })?;
        b64_decode(data)
    }
}

impl MimoProvider {
    /// POST chat/completions：429 / 5xx / curl 失败重试（退避 5s、10s），
    /// 4xx 直接失败。密钥只出现在 curl 参数里，不打印。
    fn post(&self, body: &Value) -> Result<Value, String> {
        let url = format!("{}/chat/completions", self.base);
        let mut last_err = String::new();
        for attempt in 0..MIMO_TRIES {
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
                    last_err = format!("MiMo 返回 {code}：{msg}");
                    if (400..500).contains(&code) {
                        return Err(last_err);
                    }
                }
                Err(_) => {
                    last_err = format!("MiMo 返回 {code}，解析失败：{}", truncate(body_part, 200));
                    if (400..500).contains(&code) {
                        return Err(last_err);
                    }
                }
            }
        }
        Err(format!(
            "MiMo 调用失败（已重试 {MIMO_TRIES} 次）：{last_err}"
        ))
    }
}

/// 本地 faster-whisper ASR：调 venv 里的 python 跑仓库自带的
/// `scripts/whisper_asr.py`（ffmpeg 转 16k 单声道 → faster-whisper small →
/// 词级时间戳；OpenCC 转简体，与 geo-base 的 backfill.py 同款做法）。
/// 直接传 wav 路径给模型会撞上本机 faster-whisper 1.2.1 与 PyAV 的版本冲突
///（`av.open(metadata_errors=...)` 报错），所以助手脚本传 numpy 数组绕开解码。
///
/// python 路径由环境变量 `WHISPER_PYTHON` 指定，缺省为
/// `~/workspace/ai-video-editor/data/venv-whisper/bin/python`。
/// `resolve()` 从不失败：python 找不到时 `transcribe()` 再报（管线保留估算
/// 与“未完成”标注，不把缺环境写成合成失败）。
/// 语种：缺省 `zh`（resynth 反向检查是中文旁白）；入库用 `with_language("auto")`
/// 自动检测（B-roll 语种不定，强制 zh 会把英文访谈转成中文幻觉词）。
/// VAD：缺省关（resynth 是干净 TTS 音频）；入库用 `with_vad(true)` 滤掉
/// 无语音段（风声/噪声的“温/泉”式幻觉词）。
pub struct WhisperAsr {
    python: String,
    model: String,
    language: String,
    vad: bool,
}

/// faster-whisper 助手脚本（`scripts/whisper_asr.py`），编译进二进制，运行时写
/// 到临时目录再调。脚本本身也能独立跑：`whisper_asr.py <wav> <out.json>`。
const WHISPER_SCRIPT: &str = include_str!("../../../scripts/whisper_asr.py");
/// 临时文件名序号（进程内唯一，不读时钟）。
static TEMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 单句转录超时（模型加载约 5 秒 + 转录约 4 秒；600 秒是上限，不是预期耗时）。
const WHISPER_TIMEOUT_SECS: u64 = 600;

impl WhisperAsr {
    pub fn resolve() -> Self {
        let python = std::env::var("WHISPER_PYTHON")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                let home = std::env::var("HOME").unwrap_or_default();
                format!("{home}/workspace/ai-video-editor/data/venv-whisper/bin/python")
            });
        Self {
            python,
            model: "small".to_string(),
            language: "zh".to_string(),
            vad: false,
        }
    }

    /// 转写用的 python 是否存在（只供测试的跳过判断用；缺了 transcribe 会直接报错）。
    /// bin crate 里 pub 方法只在测试里用会被 dead_code 拦，按仓库惯例加 allow。
    #[allow(dead_code)]
    pub fn python_available(&self) -> bool {
        Path::new(&self.python).exists()
    }

    /// 换语种（如 `"auto"` 自动检测）；只改本次调用的设置，不动缺省。
    pub fn with_language(mut self, language: &str) -> Self {
        self.language = language.to_string();
        self
    }

    /// 开/关 VAD 过滤（滤掉无语音段再转写）。
    pub fn with_vad(mut self, vad: bool) -> Self {
        self.vad = vad;
        self
    }

    /// 调助手脚本，带超时：超时先杀子进程再报错。stdout/stderr 直接丢弃
    ///（结果走 out.json 文件，避免管道写满死锁）。
    #[allow(clippy::disallowed_methods)] // 超时只管等子进程多久，不影响编译结果的确定性
    fn run_helper(&self, script: &Path, wav: &Path, out: &Path) -> Result<(), String> {
        let mut cmd = Command::new(&self.python);
        cmd.arg(script)
            .arg(wav)
            .arg(out)
            .arg("--model")
            .arg(&self.model)
            .arg("--language")
            .arg(&self.language);
        if self.vad {
            cmd.arg("--vad");
        }
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("启动 whisper 失败（{}）：{e}", self.python))?;
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(WHISPER_TIMEOUT_SECS);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if status.success() {
                        return Ok(());
                    }
                    return Err(format!("whisper 助手退出码异常：{status}"));
                }
                Ok(None) => {
                    if std::time::Instant::now() > deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!("whisper 转录超时（>{WHISPER_TIMEOUT_SECS} 秒）"));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                Err(e) => return Err(format!("等 whisper 退出失败：{e}")),
            }
        }
    }
}

impl AsrProvider for WhisperAsr {
    fn transcribe(&self, wav_path: &Path) -> Result<Transcript, String> {
        if !Path::new(&self.python).exists() {
            return Err(format!(
                "找不到 faster-whisper 的 python：{}（设 WHISPER_PYTHON 指定）",
                self.python
            ));
        }
        let tag = format!(
            "{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let dir = std::env::temp_dir();
        let script_path = dir.join(format!("clip-whisper-asr-{tag}.py"));
        let out_path = dir.join(format!("clip-whisper-asr-{tag}.json"));
        fs::write(&script_path, WHISPER_SCRIPT)
            .map_err(|e| format!("写 whisper 助手脚本失败：{e}"))?;
        let run = self.run_helper(&script_path, wav_path, &out_path);
        let _ = fs::remove_file(&script_path);
        if let Err(e) = run {
            // 助手脚本即使失败也会尽量写 {"error": ...}，先读它再报。
            if let Ok(text) = fs::read_to_string(&out_path) {
                let _ = fs::remove_file(&out_path);
                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                    if let Some(err) = v.get("error").and_then(|x| x.as_str()) {
                        return Err(format!("whisper 转录失败：{err}"));
                    }
                }
            }
            return Err(e);
        }
        let text =
            fs::read_to_string(&out_path).map_err(|e| format!("读 whisper 结果失败：{e}"))?;
        let _ = fs::remove_file(&out_path);
        parse_transcript(&text)
    }
}

/// 助手脚本的 JSON 输出 → Transcript。纯函数，方便单测。
/// 失败时 out.json 里是 {"error": "..."}，直接转成 Err。
fn parse_transcript(text: &str) -> Result<Transcript, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("whisper 结果解析失败：{e}"))?;
    if let Some(err) = v.get("error").and_then(|x| x.as_str()) {
        return Err(format!("whisper 转录失败：{err}"));
    }
    let text = v
        .get("text")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    let mut words = Vec::new();
    if let Some(arr) = v.get("words").and_then(|w| w.as_array()) {
        for w in arr {
            let t = w
                .get("text")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            if t.is_empty() {
                continue;
            }
            let start = w.get("start").and_then(|x| x.as_f64()).unwrap_or(0.0);
            let end = w.get("end").and_then(|x| x.as_f64()).unwrap_or(0.0);
            words.push(AsrWord {
                text: t,
                start,
                end,
            });
        }
    }
    Ok(Transcript { text, words })
}

/// 秒 → flicks（四舍五入，负数夹到 0）。浮点只出现在这里。
fn secs_to_flicks(secs: f64) -> i64 {
    ((secs * FLICKS_PER_SECOND as f64).round() as i64).max(0)
}

/// 两串字符的最长公共子序列匹配（确定性 DP，规模是句子级，O(n·m) 足够）。
/// 返回 (期望下标，听到下标) 的匹配对，按期望顺序排列。
fn lcs_matches(a: &[char], b: &[char]) -> Vec<(usize, usize)> {
    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push((i, j));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// 已知点之间的线性插值（np.interp 语义：两端夹到最近的已知点）。
/// `known` 是已知下标（升序、非空），`times` 是各下标的时间（已知点有值）。
fn interp_time(i: usize, known: &[usize], times: &[Option<i64>]) -> i64 {
    let first = known[0];
    let last = *known.last().unwrap();
    if i <= first {
        return times[first].unwrap();
    }
    if i >= last {
        return times[last].unwrap();
    }
    let mut prev = first;
    for &k in known {
        if k >= i {
            let t0 = times[prev].unwrap();
            let t1 = times[k].unwrap();
            if k == prev {
                return t0;
            }
            return t0 + (t1 - t0) * (i as i64 - prev as i64) / (k as i64 - prev as i64);
        }
        prev = k;
    }
    times[last].unwrap()
}

/// whisper 词戳 → 原文逐词 [t0, t1)（flicks），按 backfill.py 的规则：
/// 以稿子原文为准；whisper 听错的字按序列位置插值，不改稿子。
/// 返回（逐词时段，匹配千分比）。没有任何字符匹配上时返回 Err（调用方回落
/// 到等比估算）。时段严格递增、每词 ≥1 flick、落在 [0, dur] 内。
pub fn align_words(
    expected: &[String],
    heard: &[AsrWord],
    dur_flicks: i64,
) -> Result<(Vec<(i64, i64)>, i64), String> {
    // 期望字符流：split_words 的产物本身就是去标点的词，拼起来就是字符流。
    let exp: Vec<char> = expected.iter().flat_map(|w| w.chars()).collect();
    if exp.is_empty() {
        return Err("没有能对齐的词".to_string());
    }
    // 听到的字符流：每词去空白与标点，字符时间在词内线性插值（与 backfill 同款：
    // 第 i 个字符取 start + (end - start) * i / len）。
    let mut heard_chars: Vec<(char, f64)> = Vec::new();
    for w in heard {
        let chars: Vec<char> = w.text.chars().filter(|c| c.is_alphanumeric()).collect();
        let n = chars.len().max(1);
        for (i, c) in chars.into_iter().enumerate() {
            let t = w.start + (w.end - w.start) * (i as f64 / n as f64);
            heard_chars.push((c, t));
        }
    }
    let heard_seq: Vec<char> = heard_chars.iter().map(|(c, _)| *c).collect();
    let matched = lcs_matches(&exp, &heard_seq);
    if matched.is_empty() {
        return Err("对齐失败：稿子与识别结果没有任何匹配".to_string());
    }
    // 每个期望字符的时间；未匹配的按序列位置线性插值。
    let mut times: Vec<Option<i64>> = vec![None; exp.len()];
    for (ei, hi) in &matched {
        times[*ei] = Some(secs_to_flicks(heard_chars[*hi].1));
    }
    let known: Vec<usize> = times
        .iter()
        .enumerate()
        .filter_map(|(i, t)| t.map(|_| i))
        .collect();
    let mut filled = vec![0i64; exp.len()];
    for i in 0..exp.len() {
        filled[i] = match times[i] {
            Some(t) => t,
            None => interp_time(i, &known, &times),
        };
    }
    // 逐词时段：词首字符时间 → 下一词首字符时间（末词到音频总长），
    // 再修单调（与 estimate_words 同款：严格递增、每词 ≥1 flick）。
    let mut bounds: Vec<i64> = Vec::with_capacity(expected.len() + 1);
    let mut off = 0usize;
    for w in expected {
        bounds.push(filled[off].clamp(0, dur_flicks));
        off += w.chars().count();
    }
    bounds.push(dur_flicks);
    for i in 1..bounds.len() {
        if bounds[i] <= bounds[i - 1] {
            bounds[i] = bounds[i - 1] + 1;
        }
    }
    if bounds[bounds.len() - 1] > dur_flicks {
        // 极端情况（末词起点已顶到总长）：把末段压回总长内，仍保 ≥1 flick。
        let n = bounds.len();
        bounds[n - 1] = dur_flicks;
        if bounds[n - 1] <= bounds[n - 2] {
            bounds[n - 2] = (dur_flicks - 1).max(0);
        }
    }
    let spans = bounds.windows(2).map(|b| (b[0], b[1])).collect::<Vec<_>>();
    let ratio = matched.len() as i64 * 1000 / exp.len() as i64;
    Ok((spans, ratio))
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

/// 标准 base64 解码（带 padding）。不用外部 crate：crates.io 在本机上不通，
/// 自己实现并测向量。
pub fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    fn val(c: u8) -> Result<u32, String> {
        match c {
            b'A'..=b'Z' => Ok(u32::from(c - b'A')),
            b'a'..=b'z' => Ok(u32::from(c - b'a') + 26),
            b'0'..=b'9' => Ok(u32::from(c - b'0') + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(format!("base64 里有非法字符：{}", c as char)),
        }
    }
    let clean: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.len() % 4 != 0 {
        return Err("base64 长度不是 4 的倍数".to_string());
    }
    let mut out = Vec::new();
    for chunk in clean.chunks(4) {
        let pad = chunk.iter().filter(|b| **b == b'=').count();
        if pad > 2 || (pad > 0 && chunk[3] != b'=' && pad == 2) {
            return Err("base64 填充不对".to_string());
        }
        let mut n: u32 = 0;
        for (i, &c) in chunk.iter().enumerate() {
            if c == b'=' {
                if i < 2 {
                    return Err("base64 填充位置不对".to_string());
                }
            } else {
                n |= val(c)? << (18 - 6 * i);
            }
        }
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

/// WAV（PCM）总时长，单位 flicks。只解析 RIFF 头，不解码音频。
/// MiMo 返回的 wav 是标准 PCM；不是标准 WAV 就报错，不猜时长。
pub fn wav_duration_flicks(wav: &[u8]) -> Result<i64, String> {
    if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return Err("返回的音频不是标准 WAV（缺 RIFF/WAVE 头）".to_string());
    }
    let u32_at = |off: usize| -> u32 {
        u32::from_le_bytes([wav[off], wav[off + 1], wav[off + 2], wav[off + 3]])
    };
    let u16_at = |off: usize| -> u16 { u16::from_le_bytes([wav[off], wav[off + 1]]) };
    let mut off = 12;
    let mut fmt: Option<(u32, u16)> = None;
    let mut data_len: Option<usize> = None;
    while off + 8 <= wav.len() {
        let id = &wav[off..off + 4];
        let size = u32_at(off + 4) as usize;
        let body = off + 8;
        if body + size > wav.len() {
            break;
        }
        if id == b"fmt " {
            if size < 16 {
                return Err("WAV 的 fmt 块太短".to_string());
            }
            let audio_format = u16_at(body);
            let sample_rate = u32_at(body + 4);
            let block_align = u16_at(body + 12);
            if audio_format != 1 {
                return Err("只支持 PCM WAV（audio_format 须为 1）".to_string());
            }
            if sample_rate == 0 || block_align == 0 {
                return Err("WAV 的 fmt 块里采样率或块对齐为 0".to_string());
            }
            fmt = Some((sample_rate, block_align));
        } else if id == b"data" {
            data_len = Some(size);
        }
        off = body + size + (size % 2);
    }
    let (sample_rate, block_align) = fmt.ok_or_else(|| "WAV 里没有 fmt 块".to_string())?;
    let data_len = data_len.ok_or_else(|| "WAV 里没有 data 块".to_string())?;
    let samples = (data_len / usize::from(block_align)) as i128;
    let flicks = samples * i128::from(FLICKS_PER_SECOND) / i128::from(sample_rate);
    i64::try_from(flicks).map_err(|_| "音频太长，时长溢出".to_string())
}

/// 缓存指纹：模型 + 音色 + 语速 + 口语文本。文本或声音包变了就重新合成。
/// 公开给考试断言用（ResynthNeeded：锁哈希与当前指纹比对）。
///
/// 实现是 `core_collab::generate::fingerprint` 的 TTS 特化（C-M3 D3/D11：先抽②的指纹，
/// 只搬运、不改写行为）。委托方式：kind 固定 `"tts"`、desc 是口语文本、params 是
/// `"{voice}\n{rate_bits}"`（声音包名 + 语速位模式的十进制文本）、模型即 `model`、
/// TTS 指纹保持抽取前的逐字节混合顺序（model → voice → rate_bits 原始字节 → spoken），
/// 指纹值一字不改（D4：已锁定的旧锁文件必须继续命中；一次值变会让真实工程的锁全部失配、
/// 触发重新合成）。通用指纹是新 kind 用的另一套（字段顺序与分隔口径不同），两者各有主人，
/// 不强行合一——抽取共享的是 FNV-1a 核心（`generate::fnv_mix`），不是混合顺序。
pub fn fingerprint(model: &str, voice: &str, rate_bits: u64, spoken: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    h = generate::fnv_mix(h, model.as_bytes());
    h = generate::fnv_mix(h, b"\n");
    h = generate::fnv_mix(h, voice.as_bytes());
    h = generate::fnv_mix(h, b"\n");
    h = generate::fnv_mix(h, &rate_bits.to_be_bytes());
    h = generate::fnv_mix(h, b"\n");
    h = generate::fnv_mix(h, spoken.as_bytes());
    format!("{model}:{h:016x}")
}

/// 归一化：只留字母数字，ASCII 转小写。标点、空格不参与比对。
fn norm_chars(s: &str) -> Vec<char> {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// 字符级编辑距离（Levenshtein）：考试 T1-01 用它量“改了几个字”。
pub(crate) fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// 两段文本的相似度，千分比（1000 = 完全一致）。空对空算 1000。
pub fn similarity_permille(a: &str, b: &str) -> i64 {
    let a = norm_chars(a);
    let b = norm_chars(b);
    if a.is_empty() && b.is_empty() {
        return 1000;
    }
    let max = a.len().max(b.len()) as i64;
    if max == 0 {
        return 1000;
    }
    let dist = levenshtein(&a, &b) as i64;
    (max - dist) * 1000 / max
}

/// 锁文件（locks/tts.lock.json）的读写形状。字段顺序与仓库里现有的
/// 锁文件一致（entries 在前、format 在后；条目里 audio、dur、hash、words
/// 在前，新字段追加在后），未动过的条目重写后逐字节不变。
///
/// 注意：这里没有复用 `core_collab::generate::LockRecord`（C-M3 D3 的抽取本想升成
/// 通用锁记录读写，但复用会改格式）：TTS 条目除 fingerprint 外还带词级时间（words）、
/// 反向检查结果（asr_permille、asr_text）与估算标记（words_estimated），这些没有通用记录里的位置；
/// 把 LockRecord 嵌进条目会改变序列化形状、破坏“未动条目逐字节不变”（设计 D4）。
/// 所以锁读写保持现状；LockRecord 只作为以后新 kind 的锁记录类型（见 generate.rs 的注释）。
#[derive(Serialize, Deserialize)]
struct LockFile {
    entries: BTreeMap<String, LockEntry>,
    format: u32,
}

#[derive(Serialize, Deserialize, Clone)]
struct LockEntry {
    audio: String,
    dur: i64,
    hash: String,
    words: Vec<LockWord>,
    #[serde(default, skip_serializing_if = "is_false")]
    words_estimated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asr_permille: Option<i64>,
    /// 反向检查听到的原文（D120）：与 asr_permille 同一次转录的产物，
    /// 锁里存全文——缓存命中时也要能报出文本，否则复查低分还得重跑
    /// whisper；只是一句旁白的长度，锁不膨胀。旧条目无此字段，读作
    /// None、写回逐字节不变。原样存，不加工。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asr_text: Option<String>,
    /// 反向检查失败档（D112）：`asr_permille < 100` 时为真，记进待决队列。
    /// 只在触发时序列化；旧条目无此字段，读作 false、写回逐字节不变。
    #[serde(default, skip_serializing_if = "is_false")]
    failed_check: bool,
}

#[derive(Serialize, Deserialize, Clone)]
struct LockWord {
    i: u32,
    t0: i64,
    t1: i64,
    txt: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn read_lock(dir: &Path) -> Result<LockFile, String> {
    // D119：锁文件整个缺失 = 一条记录都没有（与空 entries 等价），由
    // resynth 给每句补 stub；解析失败仍是错，不静默吞掉。
    let text = match fs::read_to_string(dir.join("locks/tts.lock.json")) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LockFile {
                entries: BTreeMap::new(),
                format: 1,
            });
        }
        Err(e) => return Err(format!("读锁文件失败：{e}")),
    };
    serde_json::from_str(&text).map_err(|e| format!("锁文件解析失败：{e}"))
}

fn write_lock(dir: &Path, lock: &LockFile) -> Result<(), String> {
    let mut text =
        serde_json::to_string_pretty(lock).map_err(|e| format!("锁文件序列化失败：{e}"))?;
    text.push('\n');
    write_tts_lock(dir, text.as_bytes()).map_err(|e| format!("写锁文件失败：{e}"))
}

/// voices.yaml 里的一个声音包（设计 §3.5）。
/// 公开给考试断言用（ResynthNeeded：按当前 voice 引用算期望指纹）。
#[derive(Deserialize, Clone, Debug)]
pub struct VoicePack {
    pub provider: String,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub rate: Option<f64>,
}

pub fn parse_voices(text: Option<&str>) -> Result<BTreeMap<String, VoicePack>, String> {
    let text = text.ok_or_else(|| "工程里没有 voices.yaml".to_string())?;
    serde_yaml_ng::from_str(text).map_err(|e| format!("voices.yaml 解析失败：{e}"))
}

/// flicks → 厘秒（四舍五入），只用于展示。
fn to_cs(flicks: i64) -> i64 {
    (flicks * 100 + FLICKS_PER_SECOND / 2) / FLICKS_PER_SECOND
}

/// 厘秒 → "x.xx s" 展示串。
fn fmt_cs(cs: i64) -> String {
    format!("{}.{:02}s", cs / 100, cs % 100)
}

/// 重合成全部旁白（target 为空）或指定的一句。返回每句的结果；
/// 工程本身读不进来时返回 Err（调用方按“工程无效”处理）。
/// `make_tts` 是 provider 工厂，只在确实需要真实 TTS 时才调用：
/// 先校验目标句子存在、再看声音包——未知句子报“不存在”、stub 包
/// 直接失败，都不触发构造、不需要密钥；只有 provider 是 mimo 的
/// 句子要合成时才构造，构造失败（缺密钥）直接返回 Err。
pub fn run(
    dir: &Path,
    target: Option<&str>,
    make_tts: impl FnOnce() -> Result<Box<dyn TtsProvider>, String>,
    asr: &dyn AsrProvider,
) -> Result<Vec<Outcome>, String> {
    let src = SourceSet::read_dir(dir).map_err(|e| format!("读取工程失败：{e}"))?;
    // D119：load() 要求每句旁白都有锁记录——缺了的工程根本加载不进来，
    // resynth 自己也进不去。所以先在内存里给缺记录的句子补估算 stub，
    // 再拿补过的锁去 load；load 与目标校验都过了才把 stub 落盘（load
    // 不过则一个字不写，仍报原来的工程无效）。补 stub 只写锁文件，
    // 不动旁白源文件。落盘先于 TTS 构造：即使后面缺密钥失败，compile
    // 也不再被缺锁记录卡住。
    let mut lock = read_lock(dir)?;
    let fresh_stubs = ensure_stub_entries(&src, &mut lock);
    let load_src = if fresh_stubs.is_empty() {
        src.clone()
    } else {
        let mut patched = src.clone();
        let text =
            serde_json::to_string_pretty(&lock).map_err(|e| format!("锁文件序列化失败：{e}"))?;
        patched.insert("locks/tts.lock.json", format!("{text}\n"));
        patched
    };
    let p = load(&load_src).map_err(|e| format!("工程无效：{e}"))?;
    let packs = parse_voices(src.get("voices.yaml"))?;
    let ids: Vec<String> = match target {
        Some(id) => {
            if core_model::NarrationId::parse(id).map_or(true, |n| !p.narration.contains_key(&n)) {
                return Err(format!("旁白 {id} 不存在"));
            }
            vec![id.to_string()]
        }
        None => p.narration.keys().map(|k| k.as_str().to_string()).collect(),
    };
    if !fresh_stubs.is_empty() {
        write_lock(dir, &lock).map_err(|e| format!("写锁文件失败：{e}"))?;
    }
    // 预检：目标句子里有没有 provider 是 mimo 的；没有就不构造 provider，
    // 这样未知句子与 stub 包在无密钥环境下也能得到应有的 400 / failed。
    let needs_tts = ids.iter().any(|id| {
        let Ok(nid) = core_model::NarrationId::parse(id) else {
            return false;
        };
        let Some(narr) = p.narration.get(&nid) else {
            return false;
        };
        packs
            .get(&narr.voice)
            .is_some_and(|pack| pack.provider == "mimo")
    });
    let tts: Option<Box<dyn TtsProvider>> = if needs_tts { Some(make_tts()?) } else { None };
    let mut outcomes = Vec::new();
    for id in &ids {
        outcomes.push(resynth_one(
            dir,
            &p,
            &packs,
            &mut lock,
            id,
            tts.as_deref(),
            asr,
            &fresh_stubs,
        ));
    }
    Ok(outcomes)
}

/// 真实引擎：MiMo 合成 + 本地 whisper 反向检查。变更集 commit 时由 `change` 调用（D-29）。
pub(crate) fn real_synth(dir: &Path, target: Option<&str>) -> Result<Vec<Outcome>, String> {
    let asr = WhisperAsr::resolve();
    run(
        dir,
        target,
        || MimoProvider::from_env().map(|p| Box::new(p) as Box<dyn TtsProvider>),
        &asr,
    )
}

/// 还没有锁记录的旁白句（D119 的 stub 要补给谁）。只读，不写盘。
pub(crate) fn missing_lock_ids(dir: &Path) -> Vec<String> {
    let Ok(src) = SourceSet::read_dir(dir) else {
        return Vec::new();
    };
    let Ok(mut lock) = read_lock(dir) else {
        return Vec::new();
    };
    ensure_stub_entries(&src, &mut lock).into_iter().collect()
}

/// D119 落盘：给缺锁记录的旁白句补估算 stub（人的入口用：网页、CLI）。
/// 补过之后工程必须能加载，否则一个字不写、报原来的工程无效。
/// 返回补了的句子和估算时长（厘秒）。
pub(crate) fn fill_stubs(dir: &Path) -> Result<Vec<(String, i64)>, String> {
    let src = SourceSet::read_dir(dir).map_err(|e| format!("读取工程失败：{e}"))?;
    let mut lock = read_lock(dir)?;
    let fresh = ensure_stub_entries(&src, &mut lock);
    if fresh.is_empty() {
        return Ok(Vec::new());
    }
    let mut patched = src.clone();
    let text = serde_json::to_string_pretty(&lock).map_err(|e| format!("锁文件序列化失败：{e}"))?;
    patched.insert("locks/tts.lock.json", format!("{text}\n"));
    load(&patched).map_err(|e| format!("工程无效：{e}"))?;
    write_lock(dir, &lock).map_err(|e| format!("写锁文件失败：{e}"))?;
    Ok(fresh
        .into_iter()
        .map(|id| {
            let cs = lock.entries.get(&id).map(|e| to_cs(e.dur)).unwrap_or(0);
            (id, cs)
        })
        .collect())
}

/// D119 预检（run() 里 load 之前跑）：给缺锁记录的旁白句补估算 stub。
/// 只补内存里的 lock，不落盘（落盘由 run() 在 load 成功后做）；返回
/// 本次补了的句子 id。narration.yaml 解析失败时返回空集——真正的错
/// 由后面的 load 报，这里不抢报错口径。没有可说内容的句子不补
/// （估算不出正句长；由 resynth_one 报“没有能说的内容”——前提是
/// 别的句子先把 load 顶过去）。
fn ensure_stub_entries(src: &SourceSet, lock: &mut LockFile) -> BTreeSet<String> {
    #[derive(Deserialize)]
    struct RawNarration {
        text: String,
    }
    let Some(text) = src.get("narration.yaml") else {
        return BTreeSet::new();
    };
    let Ok(narration) = serde_yaml_ng::from_str::<BTreeMap<String, RawNarration>>(text) else {
        return BTreeSet::new();
    };
    let mut fresh = BTreeSet::new();
    for (id, narr) in narration {
        if lock.entries.contains_key(&id) {
            continue;
        }
        let words = split_words(&spoken_text(&narr.text));
        if words.is_empty() {
            continue;
        }
        lock.entries
            .insert(id.clone(), build_stub_entry(&id, &words));
        fresh.insert(id);
    }
    fresh
}

/// 生成前 dry-run（阶段 5 M1，T2-06 过程断言）：只算成本预估，不构造 provider、
/// 不调网络、不写任何文件（原则 8：生成前先看到代价再决定；原则 4：估算由程序算）。
/// 每句返回：声音包、字数、估算时长（锁文件旧句长；同文本同 rate，换声音不改时长）、
/// 状态（cached 已是最新 / needed 待合成 / failed 无法合成的原因）。
/// MiMo 限时免费、官方未公布单价，price 为 null 并明说，不编单价。
pub fn dry_run(dir: &Path, target: Option<&str>) -> Result<Value, String> {
    let src = SourceSet::read_dir(dir).map_err(|e| format!("读取工程失败：{e}"))?;
    let p = load(&src).map_err(|e| format!("工程无效：{e}"))?;
    let packs = parse_voices(src.get("voices.yaml"))?;
    let ids: Vec<String> = match target {
        Some(id) => {
            if core_model::NarrationId::parse(id).map_or(true, |n| !p.narration.contains_key(&n)) {
                return Err(format!("旁白 {id} 不存在"));
            }
            vec![id.to_string()]
        }
        None => p.narration.keys().map(|k| k.as_str().to_string()).collect(),
    };
    let lock = read_lock(dir).ok();
    let mut sentences = Vec::new();
    let mut total_words = 0i64;
    let mut total_dur_cs = 0i64;
    for id in &ids {
        let nid = core_model::NarrationId::parse(id).map_err(|e| e.to_string())?;
        let narr = &p.narration[&nid];
        let spoken = spoken_text(&narr.text);
        let words = split_words(&spoken);
        let entry = lock.as_ref().and_then(|l| l.entries.get(id));
        let est_dur_cs = entry.map(|e| to_cs(e.dur));
        total_words += words.len() as i64;
        total_dur_cs += est_dur_cs.unwrap_or(0);
        let frozen: Vec<String> = sections_of_narration(&p, &nid)
            .into_iter()
            .filter(|s| p.frozen.contains_key(s))
            .map(|s| s.as_str().to_string())
            .collect();
        let (status, detail) = if !frozen.is_empty() {
            (
                "failed".to_string(),
                format!(
                    "段落 {} 已冻结，归 L1 所有：先解冻再重合成",
                    frozen.join("、")
                ),
            )
        } else {
            match packs.get(&narr.voice) {
                None => (
                    "failed".to_string(),
                    format!("声音包 {} 未在 voices.yaml 里定义", narr.voice),
                ),
                Some(pack) if pack.provider != "mimo" => {
                    if pack.provider == "stub" {
                        (
                            "failed".to_string(),
                            "该声音包是替身，未接真实 TTS：先把 voices.yaml 里的 provider 改成 mimo"
                                .to_string(),
                        )
                    } else {
                        (
                            "failed".to_string(),
                            format!("不支持的 provider {}（只支持 mimo 与 stub）", pack.provider),
                        )
                    }
                }
                Some(pack) => match &pack.voice {
                    None => (
                        "failed".to_string(),
                        "声音包里没有 voice（MiMo 预设音色名）".to_string(),
                    ),
                    Some(preset) => {
                        let rate = pack.rate.unwrap_or(1.0);
                        if !rate.is_finite() || !rate.is_sign_positive() {
                            ("failed".to_string(), "声音包的 rate 须是正数".to_string())
                        } else if rate.to_bits() != 1.0f64.to_bits() {
                            (
                                "failed".to_string(),
                                "MiMo 预设调用不支持调速：rate 须为 1.0，语速由求解器在 ±8% 内调节"
                                    .to_string(),
                            )
                        } else {
                            let fp = fingerprint(MIMO_TTS_MODEL, preset, rate.to_bits(), &spoken);
                            let cached = entry.is_some_and(|e| {
                                e.hash == fp
                                    && e.words.iter().map(|w| w.txt.as_str()).collect::<String>()
                                        == words.join("")
                            });
                            if cached {
                                (
                                    "cached".to_string(),
                                    format!(
                                        "已缓存（文本与声音包没变，复用 {}）",
                                        entry.map(|e| e.audio.as_str()).unwrap_or("")
                                    ),
                                )
                            } else {
                                (
                                    "needed".to_string(),
                                    "待合成（文本或声音包变了）".to_string(),
                                )
                            }
                        }
                    }
                },
            }
        };
        sentences.push(json!({
            "id": id,
            "voice_pack": narr.voice,
            "words": words.len(),
            "est_dur_cs": est_dur_cs,
            "status": status,
            "detail": detail,
        }));
    }
    Ok(json!({
        "sentences": sentences,
        "total_words": total_words,
        "total_est_dur_cs": total_dur_cs,
        "price": null,
        "note": "MiMo 限时免费、官方未公布单价，无法换算成人民币；预估只给字数与时长",
    }))
}

/// 只换了声音包、文本没动的旁白句：锁里的音频是旧声音录的，须重合成。
/// 判定与 `dry_run` 同款指纹比对，不另发明（原则⑤：指纹的比对归 resynth 管，
/// 编译层看不到声音包、也不应去解析 voices.yaml）：
/// 锁里有真实 hash（不是 `stub-unverified`），词表与当前文本一致（文本改过
/// 的由报告的「估算」标，不在这里重复标），但按当前声音包算出的期望指纹与
/// 锁 hash 不一致 → 声音变了。
/// 锁里没条目、hash 是 stub、声音包未定义 / 不是 mimo / 没有预设音色 /
/// rate 不是 1.0 时一律不标：前两种是没有可播音频、不是“旧声音”；后几种
/// 是别的失败，由 dry_run / 重合成入口报，不在这里编造。
/// 读不到工程、锁文件或 voices.yaml 时返回空集（页面不因此 500；最坏就是
/// 不标，与今天的行为一致）。
pub fn voice_changed_narrations(dir: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Ok(src) = SourceSet::read_dir(dir) else {
        return out;
    };
    let Ok(p) = load(&src) else {
        return out;
    };
    let Ok(packs) = parse_voices(src.get("voices.yaml")) else {
        return out;
    };
    let Ok(lock) = read_lock(dir) else {
        return out;
    };
    for (id, narr) in &p.narration {
        let Some(entry) = lock.entries.get(id.as_str()) else {
            continue;
        };
        if entry.hash == "stub-unverified" {
            continue;
        }
        let Some(pack) = packs.get(&narr.voice) else {
            continue;
        };
        if pack.provider != "mimo" {
            continue;
        }
        let Some(preset) = &pack.voice else {
            continue;
        };
        let rate = pack.rate.unwrap_or(1.0);
        if !rate.is_finite() || rate.to_bits() != 1.0f64.to_bits() {
            continue;
        }
        let spoken = spoken_text(&narr.text);
        let words = split_words(&spoken);
        if entry
            .words
            .iter()
            .map(|w| w.txt.as_str())
            .collect::<String>()
            != words.join("")
        {
            continue;
        }
        let fp = fingerprint(MIMO_TTS_MODEL, preset, rate.to_bits(), &spoken);
        if fp != entry.hash {
            out.insert(id.as_str().to_string());
        }
    }
    out
}

/// 旁白用到的节拍所属的段落（一个旁白理论上可被多个节拍用，都查）。
fn sections_of_narration(
    p: &core_model::Project,
    nid: &core_model::NarrationId,
) -> Vec<core_model::SectionId> {
    let mut out = Vec::new();
    for (sid, sec) in &p.sections {
        for bid in &sec.beats {
            if let Some(v) = p.beats.get(bid).and_then(|b| b.voice.as_ref()) {
                if &v.narration == nid {
                    out.push(sid.clone());
                }
            }
        }
    }
    out
}

/// D119：一条估算 stub 的内容（纯构造，不写盘；写盘由调用方定）。
/// 句长按 0.24s/字估算，词时间按字数比例分（复用 `estimate_words`，
/// 与重合成里 whisper 对不齐时的回落同一算法）；hash 固定
/// `stub-unverified`，`words_estimated: true`，没有反向检查结果——
/// 编译把它当估算用，`audio_url` 不出（web.rs 要求 hash 真实且文件
/// 存在），接好 MiMo 后再跑 resynth 会真合成并替换这条记录（stub hash
/// 永远不等于指纹，不会误判缓存命中）。
fn build_stub_entry(id: &str, words: &[String]) -> LockEntry {
    let chars: i64 = words.iter().map(|w| w.chars().count() as i64).sum();
    let dur = chars * STUB_FLICKS_PER_CHAR;
    let (dur, spans) = estimate_words(dur, chars, words);
    LockEntry {
        audio: format!("gen/{}.wav", id.replace(':', "_")),
        dur,
        hash: "stub-unverified".to_string(),
        words: words
            .iter()
            .zip(spans)
            .enumerate()
            .map(|(i, (text, (t0, t1)))| LockWord {
                i: u32::try_from(i + 1).unwrap_or(u32::MAX),
                t0,
                t1,
                txt: text.clone(),
            })
            .collect(),
        words_estimated: true,
        asr_permille: None,
        asr_text: None,
        failed_check: false,
    }
}

#[allow(clippy::too_many_arguments)] // D119 多了 fresh_stubs 一个参数：本函数是 resynth 的单句入口，拆 struct 是重构，不是修 lint。
fn resynth_one(
    dir: &Path,
    p: &core_model::Project,
    packs: &BTreeMap<String, VoicePack>,
    lock: &mut LockFile,
    id: &str,
    tts: Option<&dyn TtsProvider>,
    asr: &dyn AsrProvider,
    fresh_stubs: &BTreeSet<String>,
) -> Outcome {
    let failed = |detail: String| Outcome {
        id: id.to_string(),
        status: OutcomeStatus::Failed,
        detail,
        dur_cs: None,
        asr_permille: None,
        asr_text: None,
        words_estimated: false,
    };
    let Ok(nid) = core_model::NarrationId::parse(id) else {
        return failed(format!("旁白 {id} 不存在"));
    };
    let Some(narr) = p.narration.get(&nid) else {
        return failed(format!("旁白 {id} 不存在"));
    };
    // D119：本次运行刚补的 stub——load 靠它才能进来。能真合成时落到
    // 下面正常合成（stub hash 不等于指纹，不会误判缓存命中）；不能时
    // 报 stub，不走“替身包 failed”的老路（那条是给早就有的 stub 用的，
    // 见 stub_pack_is_rejected_without_api_call 的钉子）。
    if fresh_stubs.contains(id) {
        let spoken = spoken_text(&narr.text);
        let words = split_words(&spoken);
        if words.is_empty() {
            return failed("这句没有能说的内容，无法合成".to_string());
        }
        for sid in sections_of_narration(p, &nid) {
            if p.frozen.contains_key(&sid) {
                return failed(format!(
                    "段落 {} 已冻结，归 L1 所有：先解冻再重合成",
                    sid.as_str()
                ));
            }
        }
        let can_synth = match packs.get(&narr.voice) {
            Some(pack) if pack.provider == "mimo" => match &pack.voice {
                Some(_) => {
                    let rate = pack.rate.unwrap_or(1.0);
                    rate.is_finite()
                        && rate.is_sign_positive()
                        && rate.to_bits() == 1.0f64.to_bits()
                }
                None => false,
            },
            _ => false,
        };
        if !can_synth {
            let Some(e) = lock.entries.get(id) else {
                return failed("内部错误：刚补的 stub 锁记录找不到了".to_string());
            };
            return Outcome {
                id: id.to_string(),
                status: OutcomeStatus::Stub,
                detail: format!(
                    "已生成估算锁记录（{} 字，约 {}，未合成）：先用估算编译；接好 MiMo 后再跑 clip resynth 合成真音频",
                    words.len(),
                    fmt_cs(to_cs(e.dur))
                ),
                dur_cs: Some(to_cs(e.dur)),
                asr_permille: None,
                asr_text: None,
                words_estimated: true,
            };
        }
        // 能真合成：落到下面的正常路径（包校验会再次通过，不重复报）。
    }
    let Some(pack) = packs.get(&narr.voice) else {
        return failed(format!("声音包 {} 未在 voices.yaml 里定义", narr.voice));
    };
    if pack.provider != "mimo" {
        if pack.provider == "stub" {
            return failed(
                "该声音包是替身，未接真实 TTS：先把 voices.yaml 里的 provider 改成 mimo"
                    .to_string(),
            );
        }
        return failed(format!(
            "不支持的 provider {}（只支持 mimo 与 stub）",
            pack.provider
        ));
    }
    let Some(voice) = &pack.voice else {
        return failed("声音包里没有 voice（MiMo 预设音色名）".to_string());
    };
    let rate = pack.rate.unwrap_or(1.0);
    if !rate.is_finite() || !rate.is_sign_positive() {
        return failed("声音包的 rate 须是正数".to_string());
    }
    if rate.to_bits() != 1.0f64.to_bits() {
        return failed(
            "MiMo 预设调用不支持调速：rate 须为 1.0，语速由求解器在 ±8% 内调节".to_string(),
        );
    }
    for sid in sections_of_narration(p, &nid) {
        if p.frozen.contains_key(&sid) {
            return failed(format!(
                "段落 {} 已冻结，归 L1 所有：先解冻再重合成",
                sid.as_str()
            ));
        }
    }
    let spoken = spoken_text(&narr.text);
    let words = split_words(&spoken);
    if words.is_empty() {
        return failed("这句没有能说的内容，无法合成".to_string());
    }
    let fp = fingerprint(MIMO_TTS_MODEL, voice, rate.to_bits(), &spoken);
    if let Some(e) = lock.entries.get(id) {
        let locked_words: String = e.words.iter().map(|w| w.txt.as_str()).collect();
        if e.hash == fp && locked_words == words.join("") {
            // D120：缓存命中也报转写文本（从锁里取；低于 0.9 才附进 detail，
            // 与新合成同一口径）。旧锁没有 asr_text 时报 None。
            let detail = format!(
                "已缓存（文本与声音包没变，复用 {}，总长 {}）",
                e.audio,
                fmt_cs(to_cs(e.dur))
            );
            let detail = append_asr_text(detail, e.asr_permille, e.asr_text.as_deref());
            return Outcome {
                id: id.to_string(),
                status: OutcomeStatus::Cached,
                detail,
                dur_cs: Some(to_cs(e.dur)),
                asr_permille: e.asr_permille,
                asr_text: e.asr_text.clone(),
                words_estimated: e.words_estimated,
            };
        }
    }
    // 能走到这里的一定是 mimo 包：run() 的预检已保证 provider 构造好了；
    // 万一没构造好也不 panic，报内部错误。
    let Some(tts) = tts else {
        return failed("内部错误：需要真实 TTS 但 provider 未构造".to_string());
    };
    let wav = match tts.synth(&spoken, voice) {
        Ok(w) => w,
        Err(e) => return failed(format!("合成失败：{e}")),
    };
    let dur = match wav_duration_flicks(&wav) {
        Ok(d) => d,
        Err(e) => return failed(format!("合成失败：{e}")),
    };
    let new_chars: i64 = words.iter().map(|w| w.chars().count() as i64).sum();
    let (est_dur, est_spans) = estimate_words(dur, new_chars, &words);
    if est_dur != dur {
        return failed(format!(
            "合成的音频过短（{}，{} 个词），无法分配词时间",
            fmt_cs(to_cs(dur)),
            words.len()
        ));
    }
    // 先写音频，再用音频文件做本地 ASR（反向检查 + 真实词时间）。
    let audio_rel = format!("gen/{}.wav", id.replace(':', "_"));
    if let Some(parent) = Path::new(&audio_rel).parent() {
        if let Err(e) = fs::create_dir_all(dir.join(parent)) {
            return failed(format!("创建 gen/ 失败：{e}"));
        }
    }
    let audio_path = dir.join(&audio_rel);
    if let Err(e) = fs::write(&audio_path, &wav) {
        return failed(format!("写音频 {audio_rel} 失败：{e}"));
    }
    // 反向检查 + 词时间：本地 faster-whisper 转录原文比对（≥0.9 通过，
    // 低于 0.9 只警告并标注；低于 100‰ 记 failed_check 进待决队列，D112）。
    // 转录失败或对不齐时回落到等比估算并明确标注，不阻塞锁定。
    let (asr_permille, asr_text, asr_note, spans, words_estimated, align_note) = match asr
        .transcribe(&audio_path)
    {
        Ok(tr) => {
            let pm = similarity_permille(&spoken, &tr.text);
            let note = if pm >= ASR_WARN_PERMILLE {
                format!("反向检查 {}", fmt_permille(pm))
            } else if pm < TTS_FAILED_CHECK_PERMILLE {
                format!(
                    "反向检查 {}（低于 100‰，产出与原文完全无关，已进待决队列）",
                    fmt_permille(pm)
                )
            } else {
                format!("反向检查 {}（低于 0.9，可能有读错的字）", fmt_permille(pm))
            };
            let (spans, words_estimated, align_note) = match align_words(&words, &tr.words, dur) {
                Ok((spans, ratio)) if ratio >= ALIGN_MIN_PERMILLE => (
                    spans,
                    false,
                    format!("词时间真实（whisper 对齐，匹配率 {}）", fmt_permille(ratio)),
                ),
                Ok((_, ratio)) => (
                    est_spans,
                    true,
                    format!(
                        "词时间估算（whisper 对齐匹配率仅 {}，低于一半）",
                        fmt_permille(ratio)
                    ),
                ),
                Err(e) => (
                    est_spans,
                    true,
                    format!("词时间估算（whisper 对不齐：{e}）"),
                ),
            };
            // D120：转写文本原样留下来（专名错听不加工），供人判断读错还是听错。
            (
                Some(pm),
                Some(tr.text),
                note,
                spans,
                words_estimated,
                align_note,
            )
        }
        Err(e) => (
            None,
            None,
            format!("反向检查未完成（{e}），已锁定但未校验"),
            est_spans,
            true,
            "词时间估算（本机无 whisper 对齐）".to_string(),
        ),
    };
    let entry = LockEntry {
        audio: audio_rel.clone(),
        dur,
        hash: fp,
        words: words
            .into_iter()
            .zip(spans)
            .enumerate()
            .map(|(i, (text, (t0, t1)))| LockWord {
                i: u32::try_from(i + 1).unwrap_or(u32::MAX),
                t0,
                t1,
                txt: text,
            })
            .collect(),
        words_estimated,
        asr_permille,
        asr_text: asr_text.clone(),
        // D112：asr_permille < 100 记 failed_check（仍锁定，只进待决队列）。
        failed_check: asr_permille.is_some_and(|pm| pm < TTS_FAILED_CHECK_PERMILLE),
    };
    lock.entries.insert(id.to_string(), entry);
    if let Err(e) = write_lock(dir, lock) {
        return failed(format!("音频已写 {audio_rel}，但写锁文件失败：{e}"));
    }
    // D120：低于 0.9 才把转写文本附进文本行——这时人才需要拿它判断
    // 是 TTS 读错还是 whisper 听错；通过时不占注意力（JSON 里总有全文）。
    let detail = append_asr_text(
        format!(
            "已合成 {} · 总长 {} · {} · {}",
            audio_rel,
            fmt_cs(to_cs(dur)),
            asr_note,
            align_note
        ),
        asr_permille,
        asr_text.as_deref(),
    );
    Outcome {
        id: id.to_string(),
        status: OutcomeStatus::Synthesized,
        detail,
        dur_cs: Some(to_cs(dur)),
        asr_permille,
        asr_text,
        words_estimated,
    }
}

/// D120：反向检查低于 0.9 时，把 whisper 转写文本原样附进文本行，
/// 供人一眼判断是 TTS 读错还是 whisper 听错；通过（≥0.9）或没有
/// 文本时不动。JSON（`Outcome::to_json`）里任何分数都带全文。
fn append_asr_text(
    mut detail: String,
    asr_permille: Option<i64>,
    asr_text: Option<&str>,
) -> String {
    let low = asr_permille.is_some_and(|pm| pm < ASR_WARN_PERMILLE);
    if low {
        if let Some(text) = asr_text {
            detail.push_str(&format!(" · whisper 听到：「{text}」"));
        }
    }
    detail
}

/// 千分比 → "0.95" 展示串。
fn fmt_permille(pm: i64) -> String {
    format!("{}.{:03}", pm / 1000, pm % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;
    use std::rc::Rc;

    /// 造一个 PCM WAV（16 位单声道静音）：samples 个采样点。
    fn make_wav(samples: u32, sample_rate: u32) -> Vec<u8> {
        let data_len = samples * 2;
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data_len).to_le_bytes());
        v.extend_from_slice(b"WAVE");
        v.extend_from_slice(b"fmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&sample_rate.to_le_bytes());
        v.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&data_len.to_le_bytes());
        v.extend(std::iter::repeat(0u8).take(data_len as usize));
        v
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum MockAsr {
        Echo,
        Wrong,
        /// 与原文零共享字符的英文句：相似度 0‰，走失败档。
        Unrelated,
        Fail,
    }

    /// 替身：合成固定时长的静音 wav，记调用次数；ASR 按模式回。
    /// 同时实现 TtsProvider 与 AsrProvider（run() 两边都传它）。
    /// 调用计数与上次文本放在 Rc 里：工厂闭包 clone 一份 Mock 传给 run()，
    /// 测试这边仍能读到调用次数。
    #[derive(Clone)]
    struct Mock {
        calls: Rc<Cell<usize>>,
        samples: u32,
        sample_rate: u32,
        last_text: Rc<RefCell<String>>,
        asr: MockAsr,
    }

    impl Mock {
        fn new(samples: u32, asr: MockAsr) -> Self {
            Self {
                calls: Rc::new(Cell::new(0)),
                samples,
                sample_rate: 24_000,
                last_text: Rc::new(RefCell::new(String::new())),
                asr,
            }
        }

        /// 口语文本 → 均匀分布的词戳（模拟 whisper 的词级时间戳形状）。
        fn asr_words(&self, text: &str) -> Vec<AsrWord> {
            let words = split_words(text);
            let dur = self.samples as f64 / self.sample_rate as f64;
            let per = dur / words.len().max(1) as f64;
            words
                .into_iter()
                .enumerate()
                .map(|(i, w)| AsrWord {
                    text: w,
                    start: i as f64 * per,
                    end: (i + 1) as f64 * per,
                })
                .collect()
        }
    }

    impl TtsProvider for Mock {
        fn synth(&self, text: &str, _voice: &str) -> Result<Vec<u8>, String> {
            self.calls.set(self.calls.get() + 1);
            *self.last_text.borrow_mut() = text.to_string();
            Ok(make_wav(self.samples, self.sample_rate))
        }
    }

    impl AsrProvider for Mock {
        fn transcribe(&self, _wav: &Path) -> Result<Transcript, String> {
            match self.asr {
                MockAsr::Fail => Err("ASR 模拟失败".to_string()),
                MockAsr::Wrong => {
                    // 与原文 466‰（警告档 100–900 内），但词序打乱、对不齐。
                    let text = "指标达标，三年里没有一项数据显示。".to_string();
                    Ok(Transcript {
                        words: self.asr_words(&text),
                        text,
                    })
                }
                MockAsr::Unrelated => {
                    let text = "the quick brown fox jumps over the lazy dog".to_string();
                    Ok(Transcript {
                        words: self.asr_words(&text),
                        text,
                    })
                }
                MockAsr::Echo => {
                    let text = self.last_text.borrow().clone();
                    Ok(Transcript {
                        words: self.asr_words(&text),
                        text,
                    })
                }
            }
        }
    }

    /// 复制一份 min_explainer 夹具到临时目录（可写、可改）。
    fn copy_fixture(tag: &str) -> PathBuf {
        let from =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../golden/fixtures/min_explainer");
        let to =
            std::env::temp_dir().join(format!("clip-resynth-test-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&to);
        copy_dir(&from, &to);
        to
    }

    fn copy_dir(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for e in fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            let t = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_dir(&e.path(), &t);
            } else {
                fs::copy(e.path(), t).unwrap();
            }
        }
    }

    fn read_lock_json(dir: &Path) -> Value {
        let text = fs::read_to_string(dir.join("locks/tts.lock.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn b64_decode_vectors() {
        assert_eq!(b64_decode("YWJj").unwrap(), b"abc");
        assert_eq!(b64_decode("YWI=").unwrap(), b"ab");
        assert_eq!(b64_decode("YQ==").unwrap(), b"a");
        assert_eq!(b64_decode("").unwrap(), b"");
        assert!(b64_decode("!!!").is_err());
        assert!(b64_decode("YQ").is_err());
    }

    #[test]
    fn wav_duration_from_header() {
        // 48000 采样 @24000Hz = 2.0s
        let wav = make_wav(48_000, 24_000);
        assert_eq!(wav_duration_flicks(&wav).unwrap(), 2 * FLICKS_PER_SECOND);
        // 36000 采样 @24000Hz = 1.5s
        assert_eq!(
            wav_duration_flicks(&make_wav(36_000, 24_000)).unwrap(),
            3 * FLICKS_PER_SECOND / 2
        );
        assert!(wav_duration_flicks(b"not a wav").is_err());
        let mut bad = make_wav(100, 24_000);
        bad[0] = b'X';
        assert!(wav_duration_flicks(&bad).is_err());
    }

    #[test]
    fn similarity_is_sane() {
        assert_eq!(similarity_permille("你好世界", "你好世界"), 1000);
        assert_eq!(similarity_permille("你好，世界。", "你好世界"), 1000);
        assert_eq!(similarity_permille("", ""), 1000);
        assert_eq!(similarity_permille("你好", ""), 0);
        let pm = similarity_permille("数据出来了", "数据出来吧");
        assert!((800..1000).contains(&pm), "{pm}");
        assert!(similarity_permille("城市的夜晚", "完全不一样") < 300);
    }

    #[test]
    fn fingerprint_is_stable_and_sensitive() {
        let a = fingerprint(MIMO_TTS_MODEL, "茉莉", 1.0f64.to_bits(), "你好");
        let b = fingerprint(MIMO_TTS_MODEL, "茉莉", 1.0f64.to_bits(), "你好");
        assert_eq!(a, b);
        assert_ne!(
            a,
            fingerprint(MIMO_TTS_MODEL, "茉莉", 1.0f64.to_bits(), "你好吗")
        );
        assert_ne!(
            a,
            fingerprint(MIMO_TTS_MODEL, "小吴", 1.0f64.to_bits(), "你好")
        );
    }

    #[test]
    fn fingerprint_keeps_old_values() {
        // D4：抽取后指纹值一字不改。期望值由旧算法（model → voice → rate_bits 原始字节
        // → spoken，FNV-1a 64）独立算出并钉死；旧锁文件靠它继续命中。
        assert_eq!(
            fingerprint(MIMO_TTS_MODEL, "茉莉", 1.0f64.to_bits(), "你好世界"),
            "mimo-v2.5-tts:ca2a7bfd60379dda"
        );
    }

    #[test]
    fn dry_run_estimates_without_network_or_files() {
        let dir = copy_fixture("dry-run");
        let before = read_lock_json(&dir);
        // 夹具锁是 stub：三句都待合成；只算预估，不写任何文件
        let v = dry_run(&dir, None).unwrap();
        assert_eq!(v["total_words"], 42);
        assert_eq!(v["total_est_dur_cs"], 240 + 360 + 320);
        assert!(v["price"].is_null(), "{v}");
        let s = v["sentences"].as_array().unwrap();
        assert_eq!(s.len(), 3);
        assert!(s.iter().all(|x| x["status"] == "needed"), "{v}");
        assert_eq!(s[0]["id"], "n:S1.1");
        assert_eq!(s[0]["words"], 11);
        assert_eq!(s[0]["est_dur_cs"], 240);
        assert_eq!(s[0]["voice_pack"], "narrator");
        // 锁文件没动
        assert_eq!(read_lock_json(&dir), before);
        // 指定一句
        let one = dry_run(&dir, Some("n:S2.2")).unwrap();
        assert_eq!(one["sentences"].as_array().unwrap().len(), 1);
        assert_eq!(one["total_words"], 15);
        // 不存在的句子
        assert!(dry_run(&dir, Some("n:S9.9")).is_err());
    }

    #[test]
    fn dry_run_reports_cached_after_real_run() {
        let dir = copy_fixture("dry-run-cached");
        let mock = Mock::new(48_000, MockAsr::Echo);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes[0].status, OutcomeStatus::Synthesized);
        let v = dry_run(&dir, None).unwrap();
        let s = v["sentences"].as_array().unwrap();
        let cached = s.iter().find(|x| x["id"] == "n:S2.2").unwrap();
        assert_eq!(cached["status"], "cached", "{v}");
        assert!(s
            .iter()
            .filter(|x| x["id"] != "n:S2.2")
            .all(|x| x["status"] == "needed"));
    }

    #[test]
    fn voice_changed_only_when_real_hash_and_voice_differs() {
        // 守卫分支：stub hash、未定义声音包、stub provider 一律不标，不编造。
        // 夹具锁全是 stub：只换声音包也不标。
        let dir = copy_fixture("voice-changed-stub");
        fs::write(
            dir.join("voices.yaml"),
            "narrator: {provider: mimo, voice: 小吴, rate: 1.0}\n",
        )
        .unwrap();
        assert!(voice_changed_narrations(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);

        // 声音包未定义：不标。
        let dir = copy_fixture("voice-changed-nopack");
        fs::write(
            dir.join("narration.yaml"),
            "\"n:S1.1\": {text: \"城市的夜晚，从不真正入睡。\", voice: ghost}\n\"n:S2.1\": {text: \"其实，这个计划从一开始就{注定|zhu4ding4}失败了。[停0.3]\", voice: narrator}\n\"n:S2.2\": {text: \"数据显示，三年里没有一项指标达标。\", voice: narrator}\n",
        )
        .unwrap();
        assert!(voice_changed_narrations(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);

        // provider 是 stub：不标（别的失败由 dry_run / 重合成入口报）。
        let dir = copy_fixture("voice-changed-stubpack");
        let spoken = spoken_text("城市的夜晚，从不真正入睡。");
        let mut v = read_lock_json(&dir);
        v["entries"]["n:S1.1"]["hash"] = json!(fingerprint(
            MIMO_TTS_MODEL,
            "茉莉",
            1.0f64.to_bits(),
            &spoken
        ));
        fs::write(
            dir.join("locks/tts.lock.json"),
            serde_json::to_string_pretty(&v).unwrap(),
        )
        .unwrap();
        fs::write(dir.join("voices.yaml"), "narrator: {provider: stub}\n").unwrap();
        assert!(voice_changed_narrations(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resynth_one_sentence_then_cached() {
        let dir = copy_fixture("one");
        let mock = Mock::new(48_000, MockAsr::Echo);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes.len(), 1);
        let o = &outcomes[0];
        assert_eq!(o.status, OutcomeStatus::Synthesized, "{}", o.detail);
        assert_eq!(o.dur_cs, Some(200));
        // 回放 ASR 词戳与原文完全一致：词时间是真实的，不再是估算
        assert!(!o.words_estimated);
        assert_eq!(o.asr_permille, Some(1000));
        assert_eq!(mock.calls.get(), 1);
        // 音频落盘、锁文件更新
        assert!(dir.join("gen/n_S2.2.wav").exists());
        let lock = read_lock_json(&dir);
        let e = &lock["entries"]["n:S2.2"];
        assert_eq!(e["dur"], 2 * FLICKS_PER_SECOND);
        assert!(e.get("words_estimated").is_none());
        assert_eq!(e["asr_permille"], 1000);
        assert!(e["hash"].as_str().unwrap().starts_with("mimo-v2.5-tts:"));
        assert_eq!(e["words"].as_array().unwrap().len(), 15);
        // 词时间真实：首词从 0 起、末词到总长（回放词戳是 15 词等分 2 秒）
        let w0 = &e["words"][0];
        let w14 = &e["words"][14];
        assert_eq!(w0["t0"], 0);
        assert_eq!(w14["t1"], 2 * FLICKS_PER_SECOND);
        assert_eq!(w0["txt"], "数");
        // 未动过的条目逐字节不变（只有 n:S2.2 变了）
        let before = read_lock_json(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../golden/fixtures/min_explainer"),
        );
        assert_eq!(lock["entries"]["n:S1.1"], before["entries"]["n:S1.1"]);
        assert_eq!(lock["entries"]["n:S2.1"], before["entries"]["n:S2.1"]);
        // 再跑一次：缓存命中，不调 API
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes[0].status, OutcomeStatus::Cached);
        assert_eq!(mock.calls.get(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resynth_after_retext_clears_estimated() {
        let dir = copy_fixture("retext");
        // 改一句（直接改 narration.yaml，模拟 retext 后的状态）
        let path = dir.join("narration.yaml");
        let text = fs::read_to_string(&path).unwrap();
        let text = text.replace(
            "数据显示，三年里没有一项指标达标。",
            "数据出来了，没有一项指标达标。",
        );
        fs::write(&path, text).unwrap();
        // 改完编译：这句标估算
        let src = SourceSet::read_dir(&dir).unwrap();
        let report: Value = {
            let out = core_compile::compile(&src).unwrap();
            serde_json::from_slice(&out.files[core_compile::REPORT]).unwrap()
        };
        let needed: Vec<&str> = report["tts_resynth_needed"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| x["estimated"].as_bool().unwrap_or(false))
            .filter_map(|x| x["narration"].as_str())
            .collect();
        assert_eq!(needed, vec!["n:S2.2"]);
        // 重合成
        let mock = Mock::new(48_000, MockAsr::Echo);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes[0].status, OutcomeStatus::Synthesized);
        // 再编译：估算标签消失
        let src = SourceSet::read_dir(&dir).unwrap();
        let report: Value = {
            let out = core_compile::compile(&src).unwrap();
            serde_json::from_slice(&out.files[core_compile::REPORT]).unwrap()
        };
        let needed: Vec<&str> = report["tts_resynth_needed"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| x["estimated"].as_bool().unwrap_or(false))
            .filter_map(|x| x["narration"].as_str())
            .collect();
        assert!(needed.is_empty(), "{needed:?}");
        // 锁文件里的词时间是真实的（whisper 对齐），标记进模型了
        let p = load(&SourceSet::read_dir(&dir).unwrap()).unwrap();
        let nid = core_model::NarrationId::parse("n:S2.2").unwrap();
        assert!(!p.tts[&nid].words_estimated);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stub_pack_is_rejected_without_api_call() {
        let dir = copy_fixture("stub");
        fs::write(dir.join("voices.yaml"), "narrator: {provider: stub}\n").unwrap();
        let mock = Mock::new(48_000, MockAsr::Echo);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes[0].status, OutcomeStatus::Failed);
        assert!(
            outcomes[0].detail.contains("替身"),
            "{}",
            outcomes[0].detail
        );
        assert_eq!(mock.calls.get(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stub_pack_does_not_construct_provider() {
        // 懒构造的钉子：stub 包不触发工厂闭包（无密钥环境下也不报错）。
        let dir = copy_fixture("stub-lazy");
        fs::write(dir.join("voices.yaml"), "narrator: {provider: stub}\n").unwrap();
        let mock = Mock::new(48_000, MockAsr::Echo);
        let called = Cell::new(false);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || {
                called.set(true);
                Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>)
            },
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes[0].status, OutcomeStatus::Failed);
        assert!(
            outcomes[0].detail.contains("替身"),
            "{}",
            outcomes[0].detail
        );
        assert!(!called.get());
        assert_eq!(mock.calls.get(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_lock_entry_gets_stub_when_no_real_tts() {
        // D119：缺锁记录 + 替身包 → 自动生成估算 stub，不调 API、不让人手写 JSON。
        let dir = copy_fixture("stub-auto");
        fs::write(dir.join("voices.yaml"), "narrator: {provider: stub}\n").unwrap();
        // 删掉 n:S2.2 的锁记录，模拟新加旁白句的状态。
        let mut lock = read_lock_json(&dir);
        lock["entries"].as_object_mut().unwrap().remove("n:S2.2");
        fs::write(
            dir.join("locks/tts.lock.json"),
            serde_json::to_string_pretty(&lock).unwrap(),
        )
        .unwrap();
        let mock = Mock::new(48_000, MockAsr::Echo);
        let called = Cell::new(false);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || {
                called.set(true);
                Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>)
            },
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes.len(), 1);
        let o = &outcomes[0];
        assert_eq!(o.status, OutcomeStatus::Stub, "{}", o.detail);
        assert!(!called.get(), "stub 不构造 provider");
        assert_eq!(mock.calls.get(), 0);
        assert!(o.words_estimated);
        assert_eq!(o.asr_permille, None);
        // 15 字 × 0.24s = 3.6s
        assert_eq!(o.dur_cs, Some(360));
        let lock = read_lock_json(&dir);
        let e = &lock["entries"]["n:S2.2"];
        assert_eq!(e["hash"], "stub-unverified");
        assert_eq!(e["audio"], "gen/n_S2.2.wav");
        assert_eq!(e["dur"], 15i64 * 169_344_000);
        assert_eq!(e["words_estimated"], true);
        assert!(e.get("asr_permille").is_none());
        let words = e["words"].as_array().unwrap();
        assert_eq!(words.len(), 15);
        assert_eq!(words[0]["txt"], "数");
        assert_eq!(words[0]["t0"], 0);
        assert_eq!(words[14]["t1"], 15i64 * 169_344_000);
        // 未动过的条目逐字节不变
        let before = read_lock_json(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../golden/fixtures/min_explainer"),
        );
        assert_eq!(lock["entries"]["n:S1.1"], before["entries"]["n:S1.1"]);
        assert_eq!(lock["entries"]["n:S2.1"], before["entries"]["n:S2.1"]);
        // 补上 stub 就能编译；dry_run 仍不认它是真音频：替身包时报 failed，
        // 换成 mimo 包时报 needed（stub hash 永远不等于指纹，不会误判缓存命中）。
        let src = SourceSet::read_dir(&dir).unwrap();
        assert!(core_compile::compile(&src).is_ok());
        let v = dry_run(&dir, Some("n:S2.2")).unwrap();
        assert_eq!(v["sentences"][0]["status"], "failed", "{v}");
        fs::write(
            dir.join("voices.yaml"),
            "narrator: {provider: mimo, voice: 茉莉, rate: 1.0}\n",
        )
        .unwrap();
        let v = dry_run(&dir, Some("n:S2.2")).unwrap();
        assert_eq!(v["sentences"][0]["status"], "needed", "{v}");
        assert_eq!(v["sentences"][0]["est_dur_cs"], 360);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_lock_file_is_treated_as_empty_and_stubbed() {
        // D119：锁文件整个缺失 = 一条记录都没有，三句全补 stub，文件重建。
        let dir = copy_fixture("stub-nolock");
        fs::write(dir.join("voices.yaml"), "narrator: {provider: stub}\n").unwrap();
        fs::remove_file(dir.join("locks/tts.lock.json")).unwrap();
        let mock = Mock::new(48_000, MockAsr::Echo);
        let outcomes = run(
            &dir,
            None,
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes.len(), 3);
        assert!(
            outcomes.iter().all(|o| o.status == OutcomeStatus::Stub),
            "{outcomes:?}"
        );
        assert_eq!(mock.calls.get(), 0);
        let lock = read_lock_json(&dir);
        assert_eq!(lock["entries"].as_object().unwrap().len(), 3);
        // n:S1.1：11 字 × 0.24s = 2.64s = 264cs
        assert_eq!(lock["entries"]["n:S1.1"]["dur"], 11i64 * 169_344_000);
        assert_eq!(outcomes[0].dur_cs, Some(264));
        let src = SourceSet::read_dir(&dir).unwrap();
        assert!(core_compile::compile(&src).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_lock_entry_with_mimo_pack_still_synthesizes() {
        // D119：缺锁记录但包是真 mimo → 真合成，不生成 stub（守卫分流）。
        let dir = copy_fixture("stub-mimo");
        let mut lock = read_lock_json(&dir);
        lock["entries"].as_object_mut().unwrap().remove("n:S2.2");
        fs::write(
            dir.join("locks/tts.lock.json"),
            serde_json::to_string_pretty(&lock).unwrap(),
        )
        .unwrap();
        let mock = Mock::new(48_000, MockAsr::Echo);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(
            outcomes[0].status,
            OutcomeStatus::Synthesized,
            "{}",
            outcomes[0].detail
        );
        assert_eq!(mock.calls.get(), 1);
        // 锁里是真 hash，不是 stub。这里不断言编译（D120 的 asr_text
        // 写锁后 load 暂不认，见基线 4 个失败，由 D120 lane 收尾）。
        let lock = read_lock_json(&dir);
        assert!(
            lock["entries"]["n:S2.2"]["hash"]
                .as_str()
                .unwrap()
                .starts_with("mimo-v2.5-tts:"),
            "{}",
            lock["entries"]["n:S2.2"]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_key_factory_error_propagates() {
        // 真要合成 mimo 句子但工厂失败（缺密钥）时，错误直接返回，不静默成 failed。
        let dir = copy_fixture("nokey");
        let mock = Mock::new(48_000, MockAsr::Echo);
        let err = run(
            &dir,
            Some("n:S2.2"),
            || Err::<Box<dyn TtsProvider>, String>("缺 MIMO_API_KEY（测试）".to_string()),
            &mock,
        )
        .unwrap_err();
        assert!(err.contains("MIMO_API_KEY"), "{err}");
        assert_eq!(mock.calls.get(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_provider_is_rejected() {
        let dir = copy_fixture("acme");
        fs::write(
            dir.join("voices.yaml"),
            "narrator: {provider: acme, voice: x}\n",
        )
        .unwrap();
        let mock = Mock::new(48_000, MockAsr::Echo);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes[0].status, OutcomeStatus::Failed);
        assert!(
            outcomes[0].detail.contains("不支持的 provider"),
            "{}",
            outcomes[0].detail
        );
        assert_eq!(mock.calls.get(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_sentence_is_an_error() {
        let dir = copy_fixture("unknown");
        let mock = Mock::new(48_000, MockAsr::Echo);
        let err = run(
            &dir,
            Some("n:S9.9"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap_err();
        assert!(err.contains("不存在"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn frozen_section_is_rejected() {
        let dir = copy_fixture("frozen");
        let src = SourceSet::read_dir(&dir).unwrap();
        let (name, bytes) = core_compile::freeze(&src, "S2").unwrap();
        core_store::write_source(&dir, &name, &bytes).unwrap();
        let mock = Mock::new(48_000, MockAsr::Echo);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes[0].status, OutcomeStatus::Failed);
        assert!(
            outcomes[0].detail.contains("已冻结"),
            "{}",
            outcomes[0].detail
        );
        assert_eq!(mock.calls.get(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn asr_unrelated_marks_failed_check_but_still_locks() {
        // D112：反向检查相似度 <100‰（产出与原文完全无关）→ 仍锁定，
        // 锁记录记 failed_check: true，进待决队列；note 写清已进待决队列。
        // 注意：夹具目录 tag 须与 asr_mismatch_warns_but_still_locks 不同，
        // 两测试并行跑，共用同一临时目录会互相删夹具（CI 曾因此 flaky 失败）。
        let dir = copy_fixture("mismatch-failed");
        let mock = Mock::new(48_000, MockAsr::Unrelated);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes[0].status, OutcomeStatus::Synthesized);
        let pm = outcomes[0].asr_permille.unwrap();
        assert!(pm < TTS_FAILED_CHECK_PERMILLE, "{pm}");
        assert!(
            outcomes[0].detail.contains("已进待决队列"),
            "{}",
            outcomes[0].detail
        );
        let lock = read_lock_json(&dir);
        assert_eq!(lock["entries"]["n:S2.2"]["asr_permille"], pm);
        assert_eq!(lock["entries"]["n:S2.2"]["failed_check"], true);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn asr_mismatch_warns_but_still_locks() {
        // 夹具目录 tag 须与 asr_unrelated_marks_failed_check_but_still_locks 不同，
        // 两测试并行跑，共用同一临时目录会互相删夹具（CI 曾因此 flaky 失败）。
        let dir = copy_fixture("mismatch-warn");
        let mock = Mock::new(48_000, MockAsr::Wrong);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes[0].status, OutcomeStatus::Synthesized);
        let pm = outcomes[0].asr_permille.unwrap();
        assert!(pm < ASR_WARN_PERMILLE, "{pm}");
        assert!(
            outcomes[0].detail.contains("可能有读错的字"),
            "{}",
            outcomes[0].detail
        );
        // 听错太多（匹配率 466 < 500）：词时间回落到估算，不标“真实”
        assert!(outcomes[0].words_estimated);
        assert!(
            outcomes[0].detail.contains("词时间估算"),
            "{}",
            outcomes[0].detail
        );
        let lock = read_lock_json(&dir);
        assert_eq!(lock["entries"]["n:S2.2"]["asr_permille"], pm);
        assert_eq!(lock["entries"]["n:S2.2"]["words_estimated"], true);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn asr_text_reported_verbatim_and_cached() {
        // D120：低于 0.9 时转写文本原样进 Outcome / JSON / 锁文件；
        // 缓存命中时仍能报出（从锁里取），不用重跑 whisper 才能复查。
        let dir = copy_fixture("asr-text");
        let heard = "指标达标，三年里没有一项数据显示。";
        let mock = Mock::new(48_000, MockAsr::Wrong);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes[0].status, OutcomeStatus::Synthesized);
        let pm = outcomes[0].asr_permille.unwrap();
        assert!(pm < ASR_WARN_PERMILLE, "{pm}");
        // 原样：词序打乱的错听不加工，正是判断读错还是听错的证据。
        assert_eq!(outcomes[0].asr_text.as_deref(), Some(heard));
        assert_eq!(outcomes[0].to_json()["asr_text"], heard);
        assert!(outcomes[0].detail.contains(heard), "{}", outcomes[0].detail);
        let lock = read_lock_json(&dir);
        assert_eq!(lock["entries"]["n:S2.2"]["asr_text"], heard);
        // 再跑一次：缓存命中，不调 API，文本仍在（旧锁无此字段时为 None）。
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes[0].status, OutcomeStatus::Cached);
        assert_eq!(mock.calls.get(), 1);
        assert_eq!(outcomes[0].asr_text.as_deref(), Some(heard));
        assert_eq!(outcomes[0].to_json()["asr_text"], heard);
        assert!(outcomes[0].detail.contains(heard), "{}", outcomes[0].detail);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn asr_text_in_json_but_not_in_detail_when_passing() {
        // D120：通过（≥0.9）时文本行不附全文（不占注意力），JSON 里总有。
        let dir = copy_fixture("asr-text-pass");
        let mock = Mock::new(48_000, MockAsr::Echo);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes[0].asr_permille, Some(1000));
        let spoken = "数据显示，三年里没有一项指标达标。";
        assert_eq!(outcomes[0].asr_text.as_deref(), Some(spoken));
        assert_eq!(outcomes[0].to_json()["asr_text"], spoken);
        assert!(
            !outcomes[0].detail.contains("whisper 听到"),
            "{}",
            outcomes[0].detail
        );
        let lock = read_lock_json(&dir);
        assert_eq!(lock["entries"]["n:S2.2"]["asr_text"], spoken);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn asr_failure_does_not_block_locking() {
        let dir = copy_fixture("asrfail");
        let mock = Mock::new(48_000, MockAsr::Fail);
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &mock,
        )
        .unwrap();
        assert_eq!(outcomes[0].status, OutcomeStatus::Synthesized);
        assert_eq!(outcomes[0].asr_permille, None);
        assert!(outcomes[0].words_estimated);
        assert!(
            outcomes[0].detail.contains("反向检查未完成"),
            "{}",
            outcomes[0].detail
        );
        let _ = fs::remove_dir_all(&dir);
    }

    fn aw(text: &str, start: f64, end: f64) -> AsrWord {
        AsrWord {
            text: text.to_string(),
            start,
            end,
        }
    }

    #[test]
    fn align_words_exact_match() {
        let expected = split_words("数据显示");
        let heard = vec![
            aw("数", 0.0, 0.25),
            aw("据", 0.25, 0.5),
            aw("显", 0.5, 0.75),
            aw("示", 0.75, 1.0),
        ];
        let (spans, ratio) = align_words(&expected, &heard, FLICKS_PER_SECOND).unwrap();
        assert_eq!(ratio, 1000);
        let q = FLICKS_PER_SECOND / 4;
        assert_eq!(
            spans,
            vec![
                (0, q),
                (q, 2 * q),
                (2 * q, 3 * q),
                (3 * q, FLICKS_PER_SECOND)
            ]
        );
    }

    #[test]
    fn align_words_interpolates_misheard_char() {
        // 中间一个字听错（据→X）：按序列位置插值，不改稿子
        let expected = split_words("数据显示三年");
        let heard = vec![
            aw("数", 0.0, 0.2),
            aw("X", 0.2, 0.4),
            aw("显", 0.4, 0.6),
            aw("示", 0.6, 0.8),
            aw("三", 0.8, 1.0),
            aw("年", 1.0, 1.2),
        ];
        let dur = secs_to_flicks(1.2);
        let (spans, ratio) = align_words(&expected, &heard, dur).unwrap();
        assert_eq!(ratio, 5 * 1000 / 6);
        // “据”插在“数”（0）与“显”（0.4 秒）之间 → [0.2s, 0.4s)
        let f = |s: f64| secs_to_flicks(s);
        assert_eq!(spans[1], (f(0.2), f(0.4)));
        assert_eq!(spans[0], (0, f(0.2)));
        assert_eq!(spans[5], (f(1.0), dur));
    }

    #[test]
    fn align_words_no_match_fails() {
        let expected = split_words("数据显示");
        let heard = vec![aw("X", 0.0, 0.5), aw("Y", 0.5, 1.0)];
        assert!(align_words(&expected, &heard, FLICKS_PER_SECOND).is_err());
    }

    #[test]
    fn align_words_english_words() {
        // 英文按空白切词：多字词的时段是首字符时间到末字符时间
        let expected = split_words("hello world");
        let heard = vec![aw("hello", 0.0, 0.5), aw("world", 0.5, 1.0)];
        let (spans, ratio) = align_words(&expected, &heard, FLICKS_PER_SECOND).unwrap();
        assert_eq!(ratio, 1000);
        let h = FLICKS_PER_SECOND / 2;
        assert_eq!(spans, vec![(0, h), (h, FLICKS_PER_SECOND)]);
    }

    #[test]
    fn parse_transcript_reads_words_and_error() {
        let ok = parse_transcript(
            r#"{"text": "你好世界", "words": [{"text": "你", "start": 0.0, "end": 0.2}], "model": "small"}"#,
        )
        .unwrap();
        assert_eq!(ok.text, "你好世界");
        assert_eq!(ok.words.len(), 1);
        assert_eq!(ok.words[0].text, "你");
        assert!(parse_transcript(r#"{"error": "faster-whisper 未安装"}"#).is_err());
        let empty = parse_transcript(r#"{}"#).unwrap();
        assert!(empty.text.is_empty() && empty.words.is_empty());
    }

    #[test]
    fn whisper_missing_python_falls_back() {
        let dir = copy_fixture("nowhisper");
        let mock = Mock::new(48_000, MockAsr::Echo);
        let asr = WhisperAsr {
            python: "/nonexistent/python".to_string(),
            model: "small".to_string(),
            language: "zh".to_string(),
            vad: false,
        };
        let outcomes = run(
            &dir,
            Some("n:S2.2"),
            || Ok(Box::new(mock.clone()) as Box<dyn TtsProvider>),
            &asr,
        )
        .unwrap();
        assert_eq!(outcomes[0].status, OutcomeStatus::Synthesized);
        assert!(outcomes[0].words_estimated);
        assert_eq!(outcomes[0].asr_permille, None);
        assert!(
            outcomes[0].detail.contains("反向检查未完成"),
            "{}",
            outcomes[0].detail
        );
        assert!(
            outcomes[0].detail.contains("找不到 faster-whisper"),
            "{}",
            outcomes[0].detail
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

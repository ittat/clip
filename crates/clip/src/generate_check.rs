//! 反向检查（C-M3，设计 §8）：生成/查找之后、锁定之前的一道关。
//!
//! 总口径：关的严厉程度按 kind 分档——只有“错了会进成片、且系统无法纠正”的
//! 才拒绝；能纠正的警告并标注；模型自己写的东西（描述、转录）不可全信，
//! 检查结果本身也要留痕。检查结果一律写进该产出的记录，不只打印在终端上。
//!
//! 本模块以纯函数为主（原则④：比对是确定性程序，不靠模型再判断一次；
//! 原则⑦：同一输入同一结果）。唯一的非纯函数是 `measure_loudness_lufs`
//!（调 ffmpeg 实测响度，见 U13 的注记），与纯分类函数分开。
//!
//! 阈值说明（U13/U20，已校准 2026-12-03，见 `~/workspace/clip-acceptance/u13-u20-calibration/CALIBRATION-REPORT.md`）：
//! 响度四数（`LOUDNESS_*`）与生图比对阈值由调用方以参数传入，测试用测试内常量或
//! 直接引用本模块的已校准常量；`classify_loudness` 与 `compare_image_desc` 本身
//! 不冻结任何真实阈值——数值只在调用方（`clip execute`）与常量处落定。
//!
//! 调用方说明：本模块的调用方是执行命令（`clip execute`，U22：锁定前跑反向检查）。
//! 图表检查（`check_chart_data`）只有单测调用——等 geo-base 插件 lane（D73/D74）；
//! 响度实测（`measure_loudness_lufs`）的生产调用方是 `ingest::music::analyze`
//!（U13 定了量与阈值之后接上）；`check_chart_data` 各带窄 `allow(dead_code)`，
//! 不另起一套比对。

use std::collections::BTreeMap;
use std::path::Path;

/// 音乐响度已校准常量（U13，D96，2026-12-03 校准，见校准报告）：
/// 目标响度 -16.0 LUFS（播客/语音主导标准；落在两首独立配乐 -13.08/-23.52 之间）；
/// level 可补的最大衰减 12.0 dB（拒绝线 -4 LUFS：最响真实音乐 -13.08 离线 9 dB，
/// 商业母带最响约 -8 LUFS 仍可纠正，0 dBFS 正弦波 -2.95 LUFS 落在拒绝区）；
/// 近静音下限 -60.0 LUFS（最静真实音频 -43.92，离下限 16 dB）；
/// 削波真峰上限 +1.0 dBTP（旧测试常量 -1.0 被证伪：10 个真实文件里 4 个真峰高于 -1.0，
/// 最高实测 +0.34，+1.0 留 0.66 dB 余量）。
pub const LOUDNESS_TARGET_LUFS: f64 = -16.0;
pub const LOUDNESS_MAX_ATTEN_DB: f64 = 12.0;
pub const LOUDNESS_SILENCE_FLOOR_LUFS: f64 = -60.0;
pub const LOUDNESS_CLIP_TRUE_PEAK_DB: f64 = 1.0;

/// 景别顺序：远 0 / 全 1 / 中 2 / 近 3 / 特写 4（与 `SHOT_SCALES` 同序；
/// 归一化用 `crate::ingest::normalize_scale`，双字写法同样归一）。
pub fn scale_order(scale: &str) -> Option<usize> {
    let norm = crate::ingest::normalize_scale(scale)?;
    match norm {
        "远" => Some(0),
        "全" => Some(1),
        "中" => Some(2),
        "近" => Some(3),
        "特写" => Some(4),
        _ => None,
    }
}

/// spec 侧的画面简述（四字段 brief，设计 §5.10 / §4.3(b)）：
/// spec 写成四字段时，`subject` / `action` / `environment` 各是一项；
/// 只写一句话的 spec 没有分字段的动作/环境，调用方须先把它展开成 brief
///（或直接用 `ImageDesc` 的同名字段）再调本函数。
///
/// 注记（D67 的读法，2026-12-02）：D67 原文“`subject` 对 `主体 / 动作 /
/// 环境` 三字段逐字段算相似度，总分取最小值”按字面读成“一个 subject 短语
/// 分别比三个字段、取最小值”时，总分几乎恒为 0（subject 短语不可能同时
/// 像动作又像环境），降级恒成立、检查失去意义。唯一能让“最小值规则”与
/// “降级注明低了哪一字段”同时成立的读法是字段对字段：spec 的主体比入库的
/// 主体、spec 的动作比入库的动作、spec 的环境比入库的环境。本实现按这个
/// 读法做；若 parent 要按字面读法，须另立决策（届时阈值与总分语义都要重定）。
/// 入库已存的四字段描述（C-M1 入库时 VLM 写进索引的那份，D66：比对只读这份，
/// 不重新调 VLM 写描述——描述是入库时一次性付过的成本，原则③）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageDesc {
    /// 景别（单字或双字写法均可，比较时归一化）。
    pub scale: String,
    /// 主体。
    pub subject: String,
    /// 动作。
    pub action: String,
    /// 环境。
    pub environment: String,
}

/// 景别比对结果（D67/D68）：等值 / 相邻一档（容差，C-M2 D29/D30 同款）/
/// 明确冲突（超相邻一档，硬过滤）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramingOutcome {
    Equal,
    Adjacent,
    Conflict,
}

/// 生图比对的结论（D68）：通过 / 降级（注明低了哪一字段）/ 硬过滤（景别冲突）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageCheckVerdict {
    Pass,
    Demote,
    HardFilter,
}

/// 生图反向检查的完整记录（D66/D67，A4 验收要的字段齐全、可复现）。
/// 分字段相似度是 `Option`：D100——spec 没写的字段记 `None`（未指定），
/// 不编一个 0 分；锁记录里同样记 null，与“不匹配得 0 分”区分开。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageDescCheck {
    pub framing: FramingOutcome,
    /// spec subject 对入库 主体 的 `similarity_permille`（未指定为 None）。
    pub subject_permille: Option<i64>,
    /// spec action 对入库 动作 的 `similarity_permille`（未指定为 None）。
    pub action_permille: Option<i64>,
    /// spec environment 对入库 环境 的 `similarity_permille`（未指定为 None）。
    pub environment_permille: Option<i64>,
    /// 总分 = 已指定字段相似度的最小值（短板决定，不用均值掩盖某一字段完全跑偏）。
    pub total_permille: i64,
    pub verdict: ImageCheckVerdict,
    /// 降级/硬过滤的理由（写明哪一字段低了多少分，原则⑧）。
    pub reasons: Vec<String>,
}

/// 一句话 spec 展开成四字段 brief 的确定性规则（D100，见 `compare_image_desc`）：
/// spec 写了哪些字段，就比哪些字段；没写的字段不参与总分（不拉低、不编 0 分）。
/// 输入是调用方已记的 `spec_fields`（spec 里出现的键，framing 除外）。
pub fn expand_image_brief_fields(spec_fields: &[String]) -> Vec<&'static str> {
    let mut out = Vec::new();
    for f in ["subject", "action", "environment"] {
        if spec_fields.iter().any(|k| k == f) {
            out.push(f);
        }
    }
    out
}

/// 一次字段比对的双方向量（D103）：spec 字段向量与入库字段向量，
/// 按 [subject, action, environment] 顺序；任一侧缺失记 `None`。
/// spec 向量由调用方（execute）在检查时一次批量 embed；
/// 入库向量来自 vectors.bin 的 `img:<id>#field` 键（入库时算好，原则③）。
#[derive(Clone, Debug, Default)]
pub struct FieldVecs {
    pub spec: [Option<Vec<f32>>; 3],
    pub desc: [Option<Vec<f32>>; 3],
}

/// 余弦相似度 → permille（D103）：`round(cos × 1000)`， clamp 到 [0, 1000]。
/// 与镜头召回同口径（同一模型、同一维度，余弦本身就是分数）。
#[allow(clippy::float_arithmetic)] // 余弦 ×1000 是度量定义本身，不是求解运算
pub fn cosine_permille(cos: f32) -> i64 {
    ((cos * 1000.0).round() as i64).clamp(0, 1000)
}

/// 库图反向检查（D66/D67/D68 + D100 展开规则 + D103 语义度量）：入库已存描述
/// 与 spec 的字段比对，零 token（入库向量已算好，spec 向量调用方一次批量算）。
///
/// - `framing` 是硬项：经 `normalize_scale` 同款归一化后等值比较；
/// - 其余三字段**字段对字段**算余弦相似度（spec 主体↔入库主体、
///   spec 动作↔入库动作、spec 环境↔入库环境；Qwen3-Embedding-8B 向量，
///   与 C-M2 召回同一模型、同一口径），总分取最小值；
/// - 总分低于 `threshold_permille` 时降级并注明低了哪一字段，不删除候选；
/// - 景别明确冲突（超相邻一档）时硬过滤；阈值本身用调用方传入的测试内常量，
///   不冻结真实阈值（U20，D103：650‰）。
///
/// D100（一句话 spec 展开）：`specified` 是 spec 实际写了的字段
/// （`expand_image_brief_fields` 从 `spec_fields` 算出）——
/// 只比写了的字段：没写的字段不参与总分（记 `None`，不拉低、不编 0 分），
/// 总分 = 已指定字段相似度的最小值；一个字段都没写时总分 0、降级并注明
/// “无可比对字段”。理由：比对只能检验用户实际写出的意图；没写的字段
/// 不是要求，空串比对得 0 是在凭空发明一个用户没提的要求（旧行为：
/// 一句话 spec 总分恒 0、恒降级，检查失去意义——D67 注记要求调用方先
/// 展开，execute 现按本规则展开）。未指定与不匹配的区分保留在
/// `spec_fields` 与 `None`/`Some(0)` 里（原则⑤⑦）。
///
/// D103（语义度量）：`vecs` 是双方向量；已指定字段任一侧缺向量时该字段记
/// `None`（不参与总分，不编 0 分——缺向量不是不匹配），并记理由、判 Demote
/// （警告后仍锁定，D68 同款：降级不删除候选）。向量缺失的两种情形：
/// 入库字段向量不在 vectors.bin（旧库未回填、`clip embed` 可补），
/// 或 spec 向量没算出来（execute 时无密钥/调用失败）。
///
/// `spec_framing` 为 `None` 表示 spec 没写景别——不约束，记为等值。
pub fn compare_image_desc(
    spec_framing: Option<&str>,
    desc: &ImageDesc,
    threshold_permille: i64,
    specified: &[&str],
    vecs: Option<&FieldVecs>,
) -> ImageDescCheck {
    let framing = match (spec_framing, scale_order(&desc.scale)) {
        (None, _) => FramingOutcome::Equal,
        (Some(_), None) => {
            // 入库景别缺失/无法归一化：无法验证 ≠ 通过，但也不是明确冲突——
            // 按相邻一档容差处理并记理由（C-M2 D6“缺数据不悄悄放行”的同款：
            // 写进理由，不编一个假描述顶上去）。
            FramingOutcome::Adjacent
        }
        (Some(want), Some(got)) => match scale_order(want) {
            None => FramingOutcome::Conflict,
            Some(w) => {
                let diff = w.abs_diff(got);
                if diff == 0 {
                    FramingOutcome::Equal
                } else if diff == 1 {
                    FramingOutcome::Adjacent
                } else {
                    FramingOutcome::Conflict
                }
            }
        },
    };
    let is_spec = |f: &str| specified.contains(&f);
    // D103：字段相似度 = 双方向量的余弦 → permille；任一侧缺向量记 None。
    let field_pm = |i: usize| -> Option<i64> {
        let v = vecs?;
        let (a, b) = (v.spec[i].as_ref()?, v.desc[i].as_ref()?);
        Some(cosine_permille(crate::recall::cosine(a, b)))
    };
    let subject_pm = if is_spec("subject") {
        field_pm(0)
    } else {
        None
    };
    let action_pm = if is_spec("action") { field_pm(1) } else { None };
    let environment_pm = if is_spec("environment") {
        field_pm(2)
    } else {
        None
    };
    // 已指定但无向量可比的字段（D103）：不是不匹配，是没法比——记理由、判 Demote。
    let missing_vec = [
        ("subject", subject_pm),
        ("action", action_pm),
        ("environment", environment_pm),
    ]
    .iter()
    .any(|(f, pm)| is_spec(f) && pm.is_none());
    let specified_scores: Vec<i64> = [subject_pm, action_pm, environment_pm]
        .into_iter()
        .flatten()
        .collect();
    let total = specified_scores.iter().min().copied().unwrap_or(0);
    let mut reasons = Vec::new();
    if specified_scores.is_empty() {
        reasons.push("spec 未写主体/动作/环境，无可比对字段".to_string());
    }
    if framing == FramingOutcome::Conflict {
        reasons.push(format!(
            "景别冲突：spec 要求 {}，入库为 {}（超出相邻一档）",
            spec_framing.unwrap_or_default(),
            desc.scale
        ));
    } else if framing == FramingOutcome::Adjacent {
        if spec_framing.is_some() && scale_order(&desc.scale).is_some() {
            reasons.push(format!(
                "景别相邻一档：spec 要求 {}，入库为 {}",
                spec_framing.unwrap_or_default(),
                desc.scale
            ));
        } else {
            reasons.push("入库景别缺失，无法验证景别".to_string());
        }
    }
    if let Some(pm) = subject_pm {
        if pm < threshold_permille {
            reasons.push(format!("主体相似度 {pm}‰，低于阈值 {threshold_permille}‰"));
        }
    }
    if let Some(pm) = action_pm {
        if pm < threshold_permille {
            reasons.push(format!("动作相似度 {pm}‰，低于阈值 {threshold_permille}‰"));
        }
    }
    if let Some(pm) = environment_pm {
        if pm < threshold_permille {
            reasons.push(format!("环境相似度 {pm}‰，低于阈值 {threshold_permille}‰"));
        }
    }
    // D103：已指定字段无向量可比——不是不匹配，是没法比；降级并注明，不删候选。
    if missing_vec {
        reasons.push(
            "部分已指定字段无语义向量（入库字段向量未算或 spec 向量未算出），未做语义比对"
                .to_string(),
        );
    }
    let verdict = if framing == FramingOutcome::Conflict {
        ImageCheckVerdict::HardFilter
    } else if framing != FramingOutcome::Equal
        || total < threshold_permille
        || specified_scores.is_empty()
        || missing_vec
    {
        ImageCheckVerdict::Demote
    } else {
        ImageCheckVerdict::Pass
    };
    ImageDescCheck {
        framing,
        subject_permille: subject_pm,
        action_permille: action_pm,
        environment_permille: environment_pm,
        total_permille: total,
        verdict,
        reasons,
    }
}

/// 音乐入库时已算的节拍值（D62：反向检查直接读索引里的 `bpm / meter / bars`，
/// 与槽位要求做确定性比对，不重算——节拍检测是一次性成本，原则③）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MusicBeatInfo {
    pub bpm: u32,
    pub meter: u32,
    pub bars: u32,
}

/// 音乐节拍检查的结论（D62）：够用 / 拒绝进入该槽位候选。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MusicBeatCheck {
    Ok {
        bars: u32,
    },
    Rejected {
        required_bars: u32,
        actual_bars: u32,
        reason: String,
    },
}

/// 音乐节拍检查（D62）：小节数不够拒绝进入该槽位候选，理由写明需/实有小节数。
/// 入库置信度门（C-M1 的 1.5）不在这里复核、不改阈值（D65：同一数字只在一个
/// 地方做决定）。
pub fn check_music_beats(info: &MusicBeatInfo, required_bars: u32) -> MusicBeatCheck {
    if info.bars >= required_bars {
        MusicBeatCheck::Ok { bars: info.bars }
    } else {
        MusicBeatCheck::Rejected {
            required_bars,
            actual_bars: info.bars,
            reason: format!("需 {required_bars} 小节、实有 {} 小节", info.bars),
        }
    }
}

/// ffmpeg loudnorm 实测的响度（U13 的量）：综合响度（LUFS）与真峰（dBTP）。
/// 两个数都由 `measure_loudness_lufs` 一次实测给出，不编数字。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoudnessMeasurement {
    /// 综合响度（integrated loudness，LUFS；loudnorm 的 `input_i`）。
    pub integrated_lufs: f64,
    /// 真峰（true peak，dBTP；loudnorm 的 `input_tp`）。
    pub true_peak_db: f64,
}

/// 音乐响度检查的结论（D63/D64）：通过 / 可纠正警告（附建议 level）/
/// 不可纠正拒绝 / 未测量。
#[derive(Clone, Debug, PartialEq)]
pub enum LoudnessVerdict {
    Pass,
    WarnCorrectable {
        /// 建议的音乐 `level`（dB，-60..=0 的整数；调 `content.yaml` 的
        /// 音乐 `level` 补回来，设计 §6.8 已有的机制）。
        suggested_level_db: i32,
    },
    Reject {
        reason: String,
    },
    /// 未测量：不编数字、不编阈值，检查记 Incomplete（D63 的处置）。
    NotMeasured,
}

/// 音乐响度分类（D64，纯函数）：可纠正的警告，不可纠正的拒绝。
///
/// 参数全由调用方传入（U13 已校准，D96：目标 -16 LUFS、可补 12 dB、静音下限
/// -60 LUFS、削波上限 +1.0 dBTP；见 `LOUDNESS_*` 常量与校准报告）：
/// - `target_lufs`：目标响度；`max_atten_db`：level 可补的最大衰减量
///   （超过即不可纠正）；`silence_floor_lufs`：近静音下限（低于即拒绝）；
/// - `clip_true_peak_db`：削波真峰上限（高于即拒绝）。
///
/// level 只能衰减（-60..=0 dB，无增益），所以“可纠正”只覆盖偏响一侧：
/// 实测比目标响、且差值在可调范围内时警告并给出建议 level；实测比目标轻、
/// 但高于静音下限时通过（level 补不回来，也不拿它为难人）。
// 工作区禁浮点运算，这里窄 allow：响度分档只做比较与取整，量只用于分档与建议 level，不进求解。
#[allow(clippy::float_arithmetic)]
pub fn classify_loudness(
    measured: Option<&LoudnessMeasurement>,
    target_lufs: f64,
    max_atten_db: f64,
    silence_floor_lufs: f64,
    clip_true_peak_db: f64,
) -> LoudnessVerdict {
    let Some(m) = measured else {
        return LoudnessVerdict::NotMeasured;
    };
    if !m.integrated_lufs.is_finite() || !m.true_peak_db.is_finite() {
        return LoudnessVerdict::NotMeasured;
    }
    if m.integrated_lufs < silence_floor_lufs {
        return LoudnessVerdict::Reject {
            reason: format!(
                "近静音：实测 {} LUFS，低于静音下限 {silence_floor_lufs} LUFS",
                fmt_lufs(m.integrated_lufs)
            ),
        };
    }
    if m.true_peak_db > clip_true_peak_db {
        return LoudnessVerdict::Reject {
            reason: format!(
                "削波风险：真峰 {} dBTP，高于 {clip_true_peak_db} dBTP",
                fmt_lufs(m.true_peak_db)
            ),
        };
    }
    let diff = m.integrated_lufs - target_lufs;
    if diff > max_atten_db {
        return LoudnessVerdict::Reject {
            reason: format!(
                "过响：实测 {} LUFS，比目标高 {} dB，需衰减 {} dB、超出 level 可调范围 {max_atten_db} dB",
                fmt_lufs(m.integrated_lufs),
                fmt_lufs(diff),
                fmt_lufs(diff)
            ),
        };
    }
    if diff > 0.0 {
        let level = (-diff.round() as i32).clamp(-60, 0);
        return LoudnessVerdict::WarnCorrectable {
            suggested_level_db: level,
        };
    }
    LoudnessVerdict::Pass
}

fn fmt_lufs(v: f64) -> String {
    format!("{v:.1}")
}

/// 用 ffmpeg loudnorm 实测响度（U13 的量：`ffmpeg -af loudnorm` 的
/// `input_i` / `input_tp`，EBU R128 单次测量，不做归一化、不写文件）。
///
/// 仓库现有工具链核实（2026-12-02）：`scripts/music_beats.py` 只做节拍检测
///（谱通量 + 自相关），没有响度函数；本机 ffmpeg 8.1.2 带 `loudnorm`
/// 滤镜，可直接产出该量——所以这里接 ffmpeg，不另起助手脚本。
/// 失败时返回 Err（写明原因），调用方按 `NotMeasured` 处置，绝不编数字。
/// 注意：数字静音时 loudnorm 的 `input_i` 为 `-inf`，解析后为非有限值——
/// `classify_loudness` 会把它当 NotMeasured（静音测不出，不进拒绝档）。
pub fn measure_loudness_lufs(path: &Path) -> Result<LoudnessMeasurement, String> {
    let out = std::process::Command::new("ffmpeg")
        .args([
            // 注意：不能加 `-v error`——loudnorm 的 JSON 摘要是 info 级日志，
            // 用 `-v error` 会把它一起屏掉（实测：加了就解析不到 input_i）。
            "-hide_banner",
            "-i",
            path.to_str()
                .ok_or_else(|| "音频路径不是合法 UTF-8".to_string())?,
            "-af",
            "loudnorm=print_format=json",
            "-f",
            "null",
            "-",
        ])
        .output()
        .map_err(|e| format!("调 ffmpeg 测量响度失败：{e}（ffmpeg 不可用？）"))?;
    if !out.status.success() {
        return Err(format!(
            "ffmpeg loudnorm 测量失败：{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    parse_loudnorm_json(&stderr)
        .ok_or_else(|| "ffmpeg loudnorm 未输出可解析的 JSON（input_i 缺失）".to_string())
}

/// 解析 loudnorm 的 JSON 输出（`print_format=json` 打印在 stderr 里，
/// 形如 `{ "input_i": "-16.12", ... }`）。纯函数，可单测。
pub fn parse_loudnorm_json(stderr: &str) -> Option<LoudnessMeasurement> {
    let start = stderr.find('{')?;
    let end = stderr.rfind('}')?;
    let v: serde_json::Value = serde_json::from_str(&stderr[start..=end]).ok()?;
    let parse_f = |key: &str| -> Option<f64> {
        match v.get(key)? {
            serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
            serde_json::Value::Number(n) => n.as_f64(),
            _ => None,
        }
    };
    Some(LoudnessMeasurement {
        integrated_lufs: parse_f("input_i")?,
        true_peak_db: parse_f("input_tp")?,
    })
}

/// 图表/地图的数据（D73/D74 的比对输入）：数值、标签、单位、范围四项，
/// 全是字符串（数值比对时按数字比，见 `check_chart_data`）。
// 等 geo-base 插件 lane（D73/D74）再接生产调用方；目前只有单测调用。
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChartData {
    /// 渲染所用的每个数据值（键 → 值，如 `"2024.人口" → "14.1"`）。
    pub values: BTreeMap<String, String>,
    /// 轴标签、图例。
    pub labels: BTreeMap<String, String>,
    /// 单位。
    pub units: BTreeMap<String, String>,
    /// 时间范围、数值范围。
    pub ranges: BTreeMap<String, String>,
}

/// 图表/地图数据校验的结论（D73/D74）：通过（附校验项数）/ 拒绝入库（逐项不匹配）。
// 等 geo-base 插件 lane（D73/D74）再接生产调用方；目前只有单测调用。
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChartCheck {
    Pass { checked_items: usize },
    Reject { mismatches: Vec<String> },
}

/// 图表/地图反向检查（D73）：数据等值校验，不看画面。校验三项且只校验这三项——
/// 数值逐项相等、标签与单位一致、范围一致；不校验配色、字号、布局美观。
/// 数据源的唯一主人是 spec（D74）：比对是 spec 与插件回执的逐项等值，
/// 回执与 spec 不一致时拒绝入库并报错，不静默接受。数值能解析为数字时按数字比
///（`"1.0"` 与 `"1"` 相等），否则按去空白后的字符串比。
// 等 geo-base 插件 lane（D73/D74）再接生产调用方；目前只有单测调用。
#[allow(dead_code)]
pub fn check_chart_data(spec: &ChartData, receipt: &ChartData) -> ChartCheck {
    let mut mismatches: Vec<String> = Vec::new();
    let mut checked = 0usize;
    for (section, a, b) in [
        ("数值", &spec.values, &receipt.values),
        ("标签", &spec.labels, &receipt.labels),
        ("单位", &spec.units, &receipt.units),
        ("范围", &spec.ranges, &receipt.ranges),
    ] {
        for (k, want) in a {
            checked += 1;
            match b.get(k) {
                None => mismatches.push(format!("{section} {k}：spec 有“{want}”，回执缺失")),
                Some(got) if values_equal(want, got) => {}
                Some(got) => {
                    mismatches.push(format!("{section} {k}：spec 是“{want}”，回执是“{got}”"))
                }
            }
        }
        for k in b.keys() {
            if !a.contains_key(k) {
                mismatches.push(format!("{section} {k}：回执多出“{}”", b[k]));
            }
        }
    }
    if mismatches.is_empty() {
        ChartCheck::Pass {
            checked_items: checked,
        }
    } else {
        ChartCheck::Reject { mismatches }
    }
}

/// 图表数值等值：数字按数值比（"1.0" 与 "1" 相等），非数字按去空白后的字符串比。
// 工作区禁浮点比较，这里窄 allow：要的就是数值相等（小数写法不同仍相等），
// 字符串比对会误判；图表数值不含 NaN/无穷，不触发浮点比较的陷阱。
// 只被 `check_chart_data` 调用（同上，等 geo-base 插件 lane）。
#[allow(dead_code)]
#[allow(clippy::float_cmp)]
fn values_equal(a: &str, b: &str) -> bool {
    match (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a.trim() == b.trim(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img_desc() -> ImageDesc {
        ImageDesc {
            scale: "远".to_string(),
            subject: "废弃的工厂".to_string(),
            action: "静止".to_string(),
            environment: "黄昏".to_string(),
        }
    }

    /// 四字段全写的 spec：三个字段都参与总分。
    const ALL_FIELDS: &[&str] = &["subject", "action", "environment"];

    /// 固定测试向量：spec 侧全是 [1, 0]，desc 侧是与之余弦为 `cos` 的二维单位向量。
    #[allow(clippy::float_arithmetic)]
    fn unit_with_cos(cos: f32) -> Vec<f32> {
        vec![cos, (1.0 - cos * cos).max(0.0).sqrt()]
    }

    /// 双方向量：按 [subject, action, environment] 顺序给 desc 侧余弦。
    fn vecs_for(cosses: [f32; 3]) -> FieldVecs {
        FieldVecs {
            spec: [
                Some(vec![1.0, 0.0]),
                Some(vec![1.0, 0.0]),
                Some(vec![1.0, 0.0]),
            ],
            desc: [
                Some(unit_with_cos(cosses[0])),
                Some(unit_with_cos(cosses[1])),
                Some(unit_with_cos(cosses[2])),
            ],
        }
    }

    #[test]
    fn image_desc_compare_fieldwise() {
        // spec 与入库描述完全一致：四字段逐项比对，总分取最小值（= 1000）。
        let v = vecs_for([1.0, 1.0, 1.0]);
        let c = compare_image_desc(Some("远景"), &img_desc(), 800, ALL_FIELDS, Some(&v));
        assert_eq!(c.framing, FramingOutcome::Equal);
        assert_eq!(c.subject_permille, Some(1000));
        assert_eq!(c.action_permille, Some(1000));
        assert_eq!(c.environment_permille, Some(1000));
        assert_eq!(c.total_permille, 1000);
        assert_eq!(c.verdict, ImageCheckVerdict::Pass);
        assert!(c.reasons.is_empty());
        // 景别双字写法同样归一（远景 = 远）。
        let c = compare_image_desc(Some("远"), &img_desc(), 800, ALL_FIELDS, Some(&v));
        assert_eq!(c.framing, FramingOutcome::Equal);
    }

    #[test]
    fn image_check_threshold_calibrated_650_semantic() {
        // D103 语义度量校准（2026-12-04，Qwen3-Embedding-8B 字段余弦）：
        // 匹配 10 对总分（min 余弦）最低 0.77、跨事件不匹配 58 对最高 0.545，
        // 阈值 0.65（650‰）落在间隙 (0.545, 0.77) 正中：匹配通过 10/10、
        // 跨事件误通过 0/58。D97 的 300‰ 是 Levenshtein 分数的阈值，已作废。
        // 完整分布见 ~/workspace/clip-acceptance/u102-calibration/。
        const TH: i64 = 650;
        let fire = ImageDesc {
            scale: "远".to_string(),
            subject: "大火与浓烟".to_string(),
            action: "在街道上燃烧蔓延".to_string(),
            environment: "夜晚城市街道".to_string(),
        };
        // 同义改写（匹配）：字段余弦 [0.95, 0.94, 0.93]，总分 930 → 通过。
        let v = vecs_for([0.95, 0.94, 0.93]);
        let c = compare_image_desc(Some("远"), &fire, TH, ALL_FIELDS, Some(&v));
        assert_eq!(c.total_permille, 930);
        assert_eq!(c.verdict, ImageCheckVerdict::Pass);
        // 跨事件不匹配（火的 brief × 公交车描述）：字段余弦 [0.45, 0.48, 0.50]，
        // 总分 450 → 降级。
        let bus = ImageDesc {
            scale: "全".to_string(),
            subject: "两辆公交车".to_string(),
            action: "正面相撞停在街道上".to_string(),
            environment: "砖房街道".to_string(),
        };
        let v = vecs_for([0.45, 0.48, 0.50]);
        let c = compare_image_desc(Some("远"), &bus, TH, ALL_FIELDS, Some(&v));
        assert_eq!(c.total_permille, 450);
        assert_eq!(c.verdict, ImageCheckVerdict::Demote);
        // 度量局限已修：同义词对在字符级 Levenshtein 下动作 0‰，
        // 语义余弦 [0.88, 0.86, 0.88] → 总分 860，通过。
        let desc = ImageDesc {
            scale: "近".to_string(),
            subject: "公交车前部".to_string(),
            action: "车头损毁静止".to_string(),
            environment: "碰撞现场".to_string(),
        };
        let v = vecs_for([0.88, 0.86, 0.88]);
        let c = compare_image_desc(Some("近"), &desc, TH, ALL_FIELDS, Some(&v));
        assert_eq!(c.action_permille, Some(860));
        assert_eq!(c.total_permille, 860);
        assert_eq!(c.verdict, ImageCheckVerdict::Pass);
    }

    #[test]
    fn cosine_permille_maps_cosine_to_permille() {
        assert_eq!(cosine_permille(1.0), 1000);
        assert_eq!(cosine_permille(0.65), 650);
        assert_eq!(cosine_permille(0.0), 0);
        assert_eq!(cosine_permille(-0.5), 0);
        assert_eq!(cosine_permille(0.1234), 123);
    }

    #[test]
    fn image_desc_compare_low_score_demotes() {
        // spec 主体与入库主体完全不同：总分取最小值，低于阈值降级，
        // 理由写明低了哪一字段，候选不删除（verdict 只是 Demote）。
        let v = vecs_for([0.2, 1.0, 1.0]);
        let c = compare_image_desc(Some("远景"), &img_desc(), 800, ALL_FIELDS, Some(&v));
        assert_eq!(c.verdict, ImageCheckVerdict::Demote);
        assert!(c.total_permille < 800, "{}", c.total_permille);
        assert!(
            c.reasons.iter().any(|r| r.contains("主体")),
            "{:?}",
            c.reasons
        );
        // 只有动作跑偏：总分同样被拉低，理由只点动作（短板决定，不掩盖）。
        let v = vecs_for([1.0, 0.3, 1.0]);
        let c = compare_image_desc(Some("远景"), &img_desc(), 800, ALL_FIELDS, Some(&v));
        assert_eq!(c.verdict, ImageCheckVerdict::Demote);
        assert!(
            c.reasons.iter().any(|r| r.contains("动作")),
            "{:?}",
            c.reasons
        );
        assert!(
            !c.reasons.iter().any(|r| r.contains("主体")),
            "{:?}",
            c.reasons
        );
        // 相邻一档（远 vs 全）不硬过滤，只降级并注明。
        let v = vecs_for([1.0, 1.0, 1.0]);
        let c = compare_image_desc(Some("全景"), &img_desc(), 800, ALL_FIELDS, Some(&v));
        assert_eq!(c.framing, FramingOutcome::Adjacent);
        assert_eq!(c.verdict, ImageCheckVerdict::Demote);
        assert!(
            c.reasons.iter().any(|r| r.contains("相邻一档")),
            "{:?}",
            c.reasons
        );
        // 明确冲突（远 vs 近，超相邻一档）硬过滤。
        let c = compare_image_desc(Some("近景"), &img_desc(), 800, ALL_FIELDS, Some(&v));
        assert_eq!(c.framing, FramingOutcome::Conflict);
        assert_eq!(c.verdict, ImageCheckVerdict::HardFilter);
        assert!(
            c.reasons.iter().any(|r| r.contains("景别冲突")),
            "{:?}",
            c.reasons
        );
        // 阈值是调用方传入的测试内常量（U20）：同一输入、不同阈值，结论可变。
        let c = compare_image_desc(Some("远景"), &img_desc(), 1001, ALL_FIELDS, Some(&v));
        assert_eq!(c.verdict, ImageCheckVerdict::Demote);
        // D103：已指定字段无向量可比——不是不匹配，是没法比；降级并注明。
        let c = compare_image_desc(Some("远景"), &img_desc(), 800, ALL_FIELDS, None);
        assert_eq!(c.subject_permille, None);
        assert_eq!(c.total_permille, 0);
        assert_eq!(c.verdict, ImageCheckVerdict::Demote);
        assert!(
            c.reasons.iter().any(|r| r.contains("无语义向量")),
            "{:?}",
            c.reasons
        );
    }

    #[test]
    fn one_sentence_spec_only_scores_specified_fields() {
        // D100：只写 subject 的一句话 spec，只比主体——动作/环境未指定，
        // 不参与总分（记 None，不编 0 分），总分不再恒 0。
        let v = vecs_for([1.0, 1.0, 1.0]);
        let c = compare_image_desc(None, &img_desc(), 650, &["subject"], Some(&v));
        assert_eq!(c.subject_permille, Some(1000));
        assert_eq!(c.action_permille, None);
        assert_eq!(c.environment_permille, None);
        assert_eq!(c.total_permille, 1000);
        assert_eq!(c.verdict, ImageCheckVerdict::Pass);
        assert!(c.reasons.is_empty());
        // 同一句话 spec，主体不匹配时仍降级（只比写了的字段，写了的要过关）。
        let v = vecs_for([0.2, 1.0, 1.0]);
        let c = compare_image_desc(None, &img_desc(), 650, &["subject"], Some(&v));
        // 主体余弦 0.2 → 200‰，低于阈值 650。
        assert_eq!(c.total_permille, 200);
        assert_eq!(c.verdict, ImageCheckVerdict::Demote);
        assert!(
            c.reasons.iter().any(|r| r.contains("主体")),
            "{:?}",
            c.reasons
        );
        assert!(
            !c.reasons.iter().any(|r| r.contains("动作")),
            "未指定字段不得出现在理由里：{:?}",
            c.reasons
        );
        // 一个字段都没写：总分 0、降级并注明无可比对字段。
        let v = vecs_for([1.0, 1.0, 1.0]);
        let c = compare_image_desc(None, &img_desc(), 650, &[], Some(&v));
        assert_eq!(c.total_permille, 0);
        assert_eq!(c.verdict, ImageCheckVerdict::Demote);
        assert!(
            c.reasons.iter().any(|r| r.contains("无可比对字段")),
            "{:?}",
            c.reasons
        );
        // expand_image_brief_fields：只留 spec 写了的字段，framing 不进总分。
        let fields = expand_image_brief_fields(&["subject".to_string(), "framing".to_string()]);
        assert_eq!(fields, vec!["subject"]);
        let fields = expand_image_brief_fields(&[
            "subject".to_string(),
            "action".to_string(),
            "environment".to_string(),
            "framing".to_string(),
        ]);
        assert_eq!(fields, vec!["subject", "action", "environment"]);
    }

    #[test]
    fn music_beat_shortage_rejected_from_slot() {
        let info = MusicBeatInfo {
            bpm: 120,
            meter: 4,
            bars: 8,
        };
        assert_eq!(check_music_beats(&info, 8), MusicBeatCheck::Ok { bars: 8 });
        assert_eq!(
            check_music_beats(&info, 16),
            MusicBeatCheck::Rejected {
                required_bars: 16,
                actual_bars: 8,
                reason: "需 16 小节、实有 8 小节".to_string(),
            }
        );
    }

    #[test]
    fn music_loudness_correctable_warns() {
        // 已校准常量（U13，D96）：目标 -16 LUFS、可补 12 dB、静音下限 -60 LUFS、
        // 削波上限 +1.0 dBTP。实测 -10 LUFS（比目标响 6 dB）→ 警告并建议 level -6dB。
        let m = LoudnessMeasurement {
            integrated_lufs: -10.0,
            true_peak_db: -3.0,
        };
        assert_eq!(
            classify_loudness(
                Some(&m),
                LOUDNESS_TARGET_LUFS,
                LOUDNESS_MAX_ATTEN_DB,
                LOUDNESS_SILENCE_FLOOR_LUFS,
                LOUDNESS_CLIP_TRUE_PEAK_DB
            ),
            LoudnessVerdict::WarnCorrectable {
                suggested_level_db: -6
            }
        );
        // 实测比目标轻、但高于静音下限：通过（level 只能衰减，补不回来也不为难人）。
        let m = LoudnessMeasurement {
            integrated_lufs: -18.0,
            true_peak_db: -3.0,
        };
        assert_eq!(
            classify_loudness(
                Some(&m),
                LOUDNESS_TARGET_LUFS,
                LOUDNESS_MAX_ATTEN_DB,
                LOUDNESS_SILENCE_FLOOR_LUFS,
                LOUDNESS_CLIP_TRUE_PEAK_DB
            ),
            LoudnessVerdict::Pass
        );
        // 真实值：vibe-bgm.m4a（-13.08 LUFS / TP -0.75）→ 警告，建议 level -3dB。
        let m = LoudnessMeasurement {
            integrated_lufs: -13.08,
            true_peak_db: -0.75,
        };
        assert_eq!(
            classify_loudness(
                Some(&m),
                LOUDNESS_TARGET_LUFS,
                LOUDNESS_MAX_ATTEN_DB,
                LOUDNESS_SILENCE_FLOOR_LUFS,
                LOUDNESS_CLIP_TRUE_PEAK_DB
            ),
            LoudnessVerdict::WarnCorrectable {
                suggested_level_db: -3
            }
        );
        // 真实值：bgm-yangguan.ogg（-23.52 LUFS / TP -2.15）→ 通过。
        let m = LoudnessMeasurement {
            integrated_lufs: -23.52,
            true_peak_db: -2.15,
        };
        assert_eq!(
            classify_loudness(
                Some(&m),
                LOUDNESS_TARGET_LUFS,
                LOUDNESS_MAX_ATTEN_DB,
                LOUDNESS_SILENCE_FLOOR_LUFS,
                LOUDNESS_CLIP_TRUE_PEAK_DB
            ),
            LoudnessVerdict::Pass
        );
    }

    #[test]
    fn music_loudness_uncorrectable_rejected() {
        // 近静音：实测 -65 LUFS，低于静音下限 -60 LUFS。
        let m = LoudnessMeasurement {
            integrated_lufs: -65.0,
            true_peak_db: -70.0,
        };
        assert!(matches!(
            classify_loudness(
                Some(&m),
                LOUDNESS_TARGET_LUFS,
                LOUDNESS_MAX_ATTEN_DB,
                LOUDNESS_SILENCE_FLOOR_LUFS,
                LOUDNESS_CLIP_TRUE_PEAK_DB
            ),
            LoudnessVerdict::Reject { .. }
        ));
        // 削波：真峰 +1.5 dBTP，高于上限 +1.0 dBTP。
        let m = LoudnessMeasurement {
            integrated_lufs: -8.0,
            true_peak_db: 1.5,
        };
        let v = classify_loudness(
            Some(&m),
            LOUDNESS_TARGET_LUFS,
            LOUDNESS_MAX_ATTEN_DB,
            LOUDNESS_SILENCE_FLOOR_LUFS,
            LOUDNESS_CLIP_TRUE_PEAK_DB,
        );
        assert!(matches!(v, LoudnessVerdict::Reject { .. }), "{v:?}");
        // 校准点：真实最高真峰 +0.34 dBTP（开罗高处俯拍音轨，-14.01 LUFS）→ 警告，
        // 不是拒绝（旧 -1.0 上限会错杀它与 vibe-bgm；+1.0 留 0.66 dB 余量）。
        let m = LoudnessMeasurement {
            integrated_lufs: -14.01,
            true_peak_db: 0.34,
        };
        assert_eq!(
            classify_loudness(
                Some(&m),
                LOUDNESS_TARGET_LUFS,
                LOUDNESS_MAX_ATTEN_DB,
                LOUDNESS_SILENCE_FLOOR_LUFS,
                LOUDNESS_CLIP_TRUE_PEAK_DB
            ),
            LoudnessVerdict::WarnCorrectable {
                suggested_level_db: -2
            }
        );
        // 过响到 level 补不回来：实测 -2 LUFS，比目标高 14 dB > 可补 12 dB。
        let m = LoudnessMeasurement {
            integrated_lufs: -2.0,
            true_peak_db: -3.0,
        };
        let v = classify_loudness(
            Some(&m),
            LOUDNESS_TARGET_LUFS,
            LOUDNESS_MAX_ATTEN_DB,
            LOUDNESS_SILENCE_FLOOR_LUFS,
            LOUDNESS_CLIP_TRUE_PEAK_DB,
        );
        assert!(matches!(v, LoudnessVerdict::Reject { .. }), "{v:?}");
        // 边界探针：0 dBFS 正弦波实测 -2.95 LUFS（> -4 LUFS 拒绝线）→ 拒绝。
        let m = LoudnessMeasurement {
            integrated_lufs: -2.95,
            true_peak_db: 0.04,
        };
        let v = classify_loudness(
            Some(&m),
            LOUDNESS_TARGET_LUFS,
            LOUDNESS_MAX_ATTEN_DB,
            LOUDNESS_SILENCE_FLOOR_LUFS,
            LOUDNESS_CLIP_TRUE_PEAK_DB,
        );
        assert!(matches!(v, LoudnessVerdict::Reject { .. }), "{v:?}");
        // 边界探针：-60.05 LUFS（低于静音下限 -60）→ 拒绝。
        let m = LoudnessMeasurement {
            integrated_lufs: -60.05,
            true_peak_db: -57.06,
        };
        let v = classify_loudness(
            Some(&m),
            LOUDNESS_TARGET_LUFS,
            LOUDNESS_MAX_ATTEN_DB,
            LOUDNESS_SILENCE_FLOOR_LUFS,
            LOUDNESS_CLIP_TRUE_PEAK_DB,
        );
        assert!(matches!(v, LoudnessVerdict::Reject { .. }), "{v:?}");
        // 未测量：记 NotMeasured，不编数字（D63）。
        assert_eq!(
            classify_loudness(
                None,
                LOUDNESS_TARGET_LUFS,
                LOUDNESS_MAX_ATTEN_DB,
                LOUDNESS_SILENCE_FLOOR_LUFS,
                LOUDNESS_CLIP_TRUE_PEAK_DB
            ),
            LoudnessVerdict::NotMeasured
        );
        // 数字静音：loudnorm 给 -inf，非有限值 → NotMeasured，不进拒绝档。
        let m = LoudnessMeasurement {
            integrated_lufs: f64::NEG_INFINITY,
            true_peak_db: f64::NEG_INFINITY,
        };
        assert_eq!(
            classify_loudness(
                Some(&m),
                LOUDNESS_TARGET_LUFS,
                LOUDNESS_MAX_ATTEN_DB,
                LOUDNESS_SILENCE_FLOOR_LUFS,
                LOUDNESS_CLIP_TRUE_PEAK_DB
            ),
            LoudnessVerdict::NotMeasured
        );
    }

    #[test]
    fn loudnorm_json_parses() {
        let stderr = r#"[Parsed_loudnorm_0 @ 0x123] {
        "input_i" : "-16.12",
        "input_tp" : "-2.34",
        "input_lra" : "5.10",
        "target_offset" : "0.50"
}
"#;
        let m = parse_loudnorm_json(stderr).expect("应解析出响度");
        assert!((m.integrated_lufs - (-16.12)).abs() < 1e-9);
        assert!((m.true_peak_db - (-2.34)).abs() < 1e-9);
        assert!(parse_loudnorm_json("没有 JSON").is_none());
        assert!(parse_loudnorm_json("{ \"input_i\": \"-16.0\" }").is_none());
    }

    #[test]
    fn loudness_measured_from_generated_wav() {
        // 真实测量：ffmpeg 合成 1 秒正弦波，loudnorm 应给出有限数值。
        // ffmpeg 不可用时不断言数值，只断言错误写明原因（不编数字）。
        let dir = std::env::temp_dir().join(format!("clip-loudness-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("sine.wav");
        let gen = std::process::Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                wav.to_str().unwrap(),
            ])
            .output();
        match gen {
            Ok(o) if o.status.success() => {
                let m = measure_loudness_lufs(&wav).expect("应测出响度");
                assert!(m.integrated_lufs.is_finite());
                assert!(m.true_peak_db.is_finite());
                assert!((-70.0..0.0).contains(&m.integrated_lufs), "{m:?}");
            }
            _ => {
                let err = measure_loudness_lufs(&wav).unwrap_err();
                assert!(err.contains("ffmpeg"), "{err}");
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn chart_data_mismatch_rejected() {
        let spec = ChartData {
            values: [("2024.人口".to_string(), "14.1".to_string())]
                .into_iter()
                .collect(),
            labels: [("x".to_string(), "年份".to_string())]
                .into_iter()
                .collect(),
            units: [("y".to_string(), "亿人".to_string())]
                .into_iter()
                .collect(),
            ranges: [("x".to_string(), "2020-2024".to_string())]
                .into_iter()
                .collect(),
        };
        // 数值不等：拒绝，逐项写明。
        let mut receipt = spec.clone();
        receipt
            .values
            .insert("2024.人口".to_string(), "14.2".to_string());
        let ChartCheck::Reject { mismatches } = check_chart_data(&spec, &receipt) else {
            panic!("数值不等应拒绝");
        };
        assert!(
            mismatches.iter().any(|m| m.contains("2024.人口")),
            "{mismatches:?}"
        );
        // 标签不等同样拒绝。
        let mut receipt = spec.clone();
        receipt.labels.insert("x".to_string(), "时间".to_string());
        assert!(matches!(
            check_chart_data(&spec, &receipt),
            ChartCheck::Reject { .. }
        ));
        // 回执缺项 / 多出项同样拒绝。
        let mut receipt = spec.clone();
        receipt.units.remove("y");
        assert!(matches!(
            check_chart_data(&spec, &receipt),
            ChartCheck::Reject { .. }
        ));
        let mut receipt = spec.clone();
        receipt
            .values
            .insert("2025.人口".to_string(), "14.0".to_string());
        assert!(matches!(
            check_chart_data(&spec, &receipt),
            ChartCheck::Reject { .. }
        ));
    }

    #[test]
    fn chart_data_match_passes() {
        let spec = ChartData {
            values: [("2024.人口".to_string(), "14.1".to_string())]
                .into_iter()
                .collect(),
            labels: [("x".to_string(), "年份".to_string())]
                .into_iter()
                .collect(),
            units: [("y".to_string(), "亿人".to_string())]
                .into_iter()
                .collect(),
            ranges: [("x".to_string(), "2020-2024".to_string())]
                .into_iter()
                .collect(),
        };
        // 数值 "1.0" 与 "1" 按数字相等（去格式差异，不误判）。
        let mut receipt = spec.clone();
        receipt
            .values
            .insert("2024.人口".to_string(), "14.10".to_string());
        assert_eq!(
            check_chart_data(&spec, &receipt),
            ChartCheck::Pass { checked_items: 4 }
        );
    }

    #[test]
    fn tts_asr_below_threshold_warns_not_blocks() {
        // D59 回归断言：ASR 相似度 < 0.9 只警告并标注，不阻塞锁定。
        // 本模块只钉阈值语义（`similarity_permille` 的同一函数、同一口径）：
        // 完全一致 1000（通过带）；一词之差落进警告带（< 900）。
        assert_eq!(
            crate::resynth::similarity_permille("你好世界", "你好世界"),
            1000
        );
        let pm = crate::resynth::similarity_permille("数据出来了", "数据出来吧");
        assert_eq!(pm, 800);
        assert!((0..900).contains(&pm), "{pm}");
        // resynth 的既有测试 `asr_mismatch_warns_but_still_locks` 覆盖
        // “警告后仍锁定”的行为（锁文件里仍有 asr_permille 条目）；这里只钉
        // “< 900 是警告带”的数值语义，不重复造行为测试。
    }

    #[test]
    fn tts_asr_failure_marks_incomplete() {
        // D59 回归断言：转录失败（无文本可比）标注“反向检查未完成”，仍锁定。
        // 空转录与原文的相似度为 0——不是“不通过”，是“没完成”：
        // resynth 把 `asr_permille: None` 写进锁文件条目并继续锁定
        //（既有测试覆盖失败路径的锁行为；这里钉“空对非空 = 0”的语义）。
        assert_eq!(crate::resynth::similarity_permille("", "你好世界"), 0);
        assert_eq!(crate::resynth::similarity_permille("", ""), 1000);
    }
}

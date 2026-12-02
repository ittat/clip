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
//! 阈值说明（U13/U20）：量与阈值一律由调用方以参数传入，测试用测试内常量，
//! 本模块不冻结任何真实阈值——数值等真实库校准后再冻结成断言。
//!
//! 调用方说明：本模块的调用方是执行命令（`clip execute`，U22：锁定前跑反向检查）。
//! 图表检查（`check_chart_data`）与响度实测（`measure_loudness_lufs`）目前
//! 只有单测调用——前者等 geo-base 插件 lane（D73/D74），后者等 U13 的量与阈值
//! 定了之后再接生产调用方；两者各带窄 `allow(dead_code)`，不另起一套比对。

use std::collections::BTreeMap;
use std::path::Path;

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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageBrief {
    /// spec 的主体。
    pub subject: String,
    /// spec 的动作。
    pub action: String,
    /// spec 的环境。
    pub environment: String,
}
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageDescCheck {
    pub framing: FramingOutcome,
    /// spec subject 对入库 主体 的 `similarity_permille`。
    pub subject_permille: i64,
    /// spec subject 对入库 动作 的 `similarity_permille`。
    pub action_permille: i64,
    /// spec subject 对入库 环境 的 `similarity_permille`。
    pub environment_permille: i64,
    /// 总分 = 三字段相似度的最小值（短板决定，不用均值掩盖某一字段完全跑偏）。
    pub total_permille: i64,
    pub verdict: ImageCheckVerdict,
    /// 降级/硬过滤的理由（写明哪一字段低了多少分，原则⑧）。
    pub reasons: Vec<String>,
}

/// 库图反向检查（D66/D67/D68）：入库已存描述与 spec 的字段比对，零 token。
///
/// - `framing` 是硬项：经 `normalize_scale` 同款归一化后等值比较；
/// - 其余三字段**字段对字段**算 `similarity_permille`（spec 主体↔入库主体、
///   spec 动作↔入库动作、spec 环境↔入库环境；复用 `resynth.rs` 的同一函数、
///   同一口径，不另起一个相似度），总分取最小值；
/// - 总分低于 `threshold_permille` 时降级并注明低了哪一字段，不删除候选；
/// - 景别明确冲突（超相邻一档）时硬过滤；阈值本身用调用方传入的测试内常量，
///   不冻结真实阈值（U20）。
///
/// `spec_framing` 为 `None` 表示 spec 没写景别——不约束，记为等值。
pub fn compare_image_desc(
    spec: &ImageBrief,
    spec_framing: Option<&str>,
    desc: &ImageDesc,
    threshold_permille: i64,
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
    let subject_pm = crate::resynth::similarity_permille(&spec.subject, &desc.subject);
    let action_pm = crate::resynth::similarity_permille(&spec.action, &desc.action);
    let environment_pm = crate::resynth::similarity_permille(&spec.environment, &desc.environment);
    let total = subject_pm.min(action_pm).min(environment_pm);
    let mut reasons = Vec::new();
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
    if subject_pm < threshold_permille {
        reasons.push(format!(
            "主体相似度 {subject_pm}‰，低于阈值 {threshold_permille}‰"
        ));
    }
    if action_pm < threshold_permille {
        reasons.push(format!(
            "动作相似度 {action_pm}‰，低于阈值 {threshold_permille}‰"
        ));
    }
    if environment_pm < threshold_permille {
        reasons.push(format!(
            "环境相似度 {environment_pm}‰，低于阈值 {threshold_permille}‰"
        ));
    }
    let verdict = if framing == FramingOutcome::Conflict {
        ImageCheckVerdict::HardFilter
    } else if framing != FramingOutcome::Equal || total < threshold_permille {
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
/// 参数全由调用方传入（U13：量与阈值待定，须按真实配乐库实测校准后定；
/// 测试用测试内常量）：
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
// U13 的量与阈值未定：execute lane 不在生产路径里调它（检查只读存量，
// 但入库时根本没量，所以本次走 NotMeasured）；等量与阈值定了之后再接生产调用方。
#[allow(dead_code)]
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
// 只被 `measure_loudness_lufs` 调用（同上，等 U13 再接生产调用方）。
#[allow(dead_code)]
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

    fn spec_brief() -> ImageBrief {
        ImageBrief {
            subject: "废弃的工厂".to_string(),
            action: "静止".to_string(),
            environment: "黄昏".to_string(),
        }
    }

    #[test]
    fn image_desc_compare_fieldwise() {
        // spec 与入库描述完全一致：四字段逐项比对，总分取最小值（= 1000）。
        let c = compare_image_desc(&spec_brief(), Some("远景"), &img_desc(), 800);
        assert_eq!(c.framing, FramingOutcome::Equal);
        assert_eq!(c.subject_permille, 1000);
        assert_eq!(c.action_permille, 1000);
        assert_eq!(c.environment_permille, 1000);
        assert_eq!(c.total_permille, 1000);
        assert_eq!(c.verdict, ImageCheckVerdict::Pass);
        assert!(c.reasons.is_empty());
        // 景别双字写法同样归一（远景 = 远）。
        let c = compare_image_desc(&spec_brief(), Some("远"), &img_desc(), 800);
        assert_eq!(c.framing, FramingOutcome::Equal);
    }

    #[test]
    fn image_desc_compare_low_score_demotes() {
        // spec 主体与入库主体完全不同：总分取最小值，低于阈值降级，
        // 理由写明低了哪一字段，候选不删除（verdict 只是 Demote）。
        let mut brief = spec_brief();
        brief.subject = "繁华的夜市".to_string();
        let c = compare_image_desc(&brief, Some("远景"), &img_desc(), 800);
        assert_eq!(c.verdict, ImageCheckVerdict::Demote);
        assert!(c.total_permille < 800, "{}", c.total_permille);
        assert!(
            c.reasons.iter().any(|r| r.contains("主体")),
            "{:?}",
            c.reasons
        );
        // 只有动作跑偏：总分同样被拉低，理由只点动作（短板决定，不掩盖）。
        let mut brief = spec_brief();
        brief.action = "奔跑".to_string();
        let c = compare_image_desc(&brief, Some("远景"), &img_desc(), 800);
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
        let c = compare_image_desc(&spec_brief(), Some("全景"), &img_desc(), 800);
        assert_eq!(c.framing, FramingOutcome::Adjacent);
        assert_eq!(c.verdict, ImageCheckVerdict::Demote);
        assert!(
            c.reasons.iter().any(|r| r.contains("相邻一档")),
            "{:?}",
            c.reasons
        );
        // 明确冲突（远 vs 近，超相邻一档）硬过滤。
        let c = compare_image_desc(&spec_brief(), Some("近景"), &img_desc(), 800);
        assert_eq!(c.framing, FramingOutcome::Conflict);
        assert_eq!(c.verdict, ImageCheckVerdict::HardFilter);
        assert!(
            c.reasons.iter().any(|r| r.contains("景别冲突")),
            "{:?}",
            c.reasons
        );
        // 阈值是调用方传入的测试内常量（U20）：同一输入、不同阈值，结论可变。
        let c = compare_image_desc(&spec_brief(), Some("远景"), &img_desc(), 1001);
        assert_eq!(c.verdict, ImageCheckVerdict::Demote);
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
        // 阈值用测试内常量（U13）：目标 -16 LUFS、可补 12 dB、静音下限 -60 LUFS、
        // 削波上限 -1 dBTP。实测 -10 LUFS（比目标响 6 dB）→ 警告并建议 level -6dB。
        let m = LoudnessMeasurement {
            integrated_lufs: -10.0,
            true_peak_db: -3.0,
        };
        assert_eq!(
            classify_loudness(Some(&m), -16.0, 12.0, -60.0, -1.0),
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
            classify_loudness(Some(&m), -16.0, 12.0, -60.0, -1.0),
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
            classify_loudness(Some(&m), -16.0, 12.0, -60.0, -1.0),
            LoudnessVerdict::Reject { .. }
        ));
        // 削波：真峰 -0.2 dBTP，高于上限 -1 dBTP。
        let m = LoudnessMeasurement {
            integrated_lufs: -8.0,
            true_peak_db: -0.2,
        };
        let v = classify_loudness(Some(&m), -16.0, 12.0, -60.0, -1.0);
        assert!(matches!(v, LoudnessVerdict::Reject { .. }), "{v:?}");
        // 过响到 level 补不回来：实测 -2 LUFS，比目标高 14 dB > 可补 12 dB。
        let m = LoudnessMeasurement {
            integrated_lufs: -2.0,
            true_peak_db: -3.0,
        };
        let v = classify_loudness(Some(&m), -16.0, 12.0, -60.0, -1.0);
        assert!(matches!(v, LoudnessVerdict::Reject { .. }), "{v:?}");
        // 未测量：记 NotMeasured，不编数字（D63）。
        assert_eq!(
            classify_loudness(None, -16.0, 12.0, -60.0, -1.0),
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

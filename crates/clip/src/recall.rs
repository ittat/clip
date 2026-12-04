//! 多路召回的纯核心（阶段 6 C-M2 第一阶段，Worker B）。
//!
//! 纯函数：不读文件、不调网络、不调 embedding 模型。调用方（第二阶段适配层）
//! 负责把 `media/index.yaml` 的镜头转成 [`ShotView`]、把查询嵌成向量、
//! 把 sidecar 里的镜头向量按 id 查表传进来。
//!
//! 管线（设计 §5.3、§5.4）：硬过滤（授权 + 查询景别）→ 四路召回（向量/
//! 实体/时间/规则，按 ID 去重）→ 排序 → 截断到前 `n` 个。全部决策与原则
//! 依据见 `docs/c-m2-recall.md`。

#![allow(clippy::float_arithmetic)]
// 余弦与分数带是召回边界的数值计算，不进求解器状态；排序只用分数带
// （原则 ⑦：带内分档，带宽 0.03 的分档是确定规则），小幅浮点误差不改
// 变带位（除非分数正好落在带边界上，见 docs/c-m2-recall.md）。
#![allow(clippy::float_cmp)]
// 档位阈值比较（>= 0.55 / >= 0.40）是分档定义本身，不是相等判断。

use std::collections::{BTreeMap, BTreeSet};

/// 语义高档的余弦下限（校准来源见 `docs/c-m2-recall.md` §6；不是普适真理）。
pub const TIER_HIGH_MIN: f32 = 0.55;
/// 语义中档的余弦下限（校准来源同上）。中档带 [0.40, 0.55) 是模糊带：
/// 相关与不相关在此混杂，需要 AI/人挑，不是系统能直接判对的。
pub const TIER_MID_MIN: f32 = 0.40;
/// 向量路的召回下限（与中档下限解耦：它是一道“不明显无关”的召回底线，
/// 不是档位判断；最低的相关镜头在真实数据上为 0.372，0.30 留有余量）。
pub const VECTOR_MIN: f32 = 0.30;
/// 分数带宽：排序第一键是 `floor(余弦 / SCORE_BAND)`（带内再按证据排）。
/// 0.03 是真实数据上校准的判断值：覆盖了实测的“错排在对前面”的最大
/// 分差（0.023），同时小于最小的“对排在错前面”的有效分差（0.036），
/// 见 `docs/c-m2-recall.md` §6。
pub const SCORE_BAND: f32 = 0.03;
/// 景别硬约束的容差（序数档）：查询景别与入库景别相差 ≤ 1 档算“约等于”
/// （远 0 / 全 1 / 中 2 / 近 3 / 特写 4）。用户写的景别是近似意图，
/// 入库的景别是模型估计，两边各有一步误差，精确匹配会叠加错杀正确答案。
pub const SHOT_SIZE_TOLERANCE: usize = 1;
/// 时间/规则路的种子数上限：向量/实体路的召回结果按排序元组取前 N 个作种子。
pub const SEED_LIMIT: usize = 3;

/// 授权风险档（C-M3 §7.1，D30–D36）：文件级事实，镜头继承其 `src` 的档位。
/// `Default` 是 `Unknown`（D46：旧索引缺 provenance 时缺省 unknown）。
/// 排序里三档完全同等（D33/D34），`risk` 只进理由，不进排序元组。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Risk {
    /// 可商用、免署名。
    Clean,
    /// 可用，但必须署名。
    Attribution,
    /// 授权未判定。
    #[default]
    Unknown,
}

impl Risk {
    /// provenance 表里的字符串 → 枚举；非法值返回 None（调用方按 unknown 处理）。
    pub fn from_str(s: &str) -> Option<Risk> {
        match s {
            "clean" => Some(Risk::Clean),
            "attribution" => Some(Risk::Attribution),
            "unknown" => Some(Risk::Unknown),
            _ => None,
        }
    }

    /// 枚举 → provenance 表里的字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Risk::Clean => "clean",
            Risk::Attribution => "attribution",
            Risk::Unknown => "unknown",
        }
    }
}

/// 召回看到的一个镜头：`media/index.yaml` 的 `IndexShot` 经适配层精简而来。
/// 不带向量：向量由调用方按 id 查表，从 `recall` 的 `shot_vecs` 参数传入。
#[derive(Clone, Debug, PartialEq)]
pub struct ShotView {
    pub id: String,
    pub src: String,
    pub start_s: f64,
    /// 素材内结束秒（合同字段，与 `IndexShot` 对称；本阶段排序只用 `start_s`）。
    #[allow(dead_code)]
    pub end_s: f64,
    /// 入库描述 `{景别， 主体， 动作， 环境}`（设计 §4）。
    pub desc: BTreeMap<String, String>,
    /// ASR 词文本（按时间顺序；适配层从 `IndexWord.text` 取）。
    pub words: Vec<String>,
    /// 授权：`Some(false)` = 未授权，硬过滤（阶段 5 T0-04 口径）。
    pub authorized: Option<bool>,
    /// 授权风险档（C-M3 D30/D47）：按 `src` 查 provenance 表映射，
    /// 缺 provenance 行时缺省 `Unknown`（D46）。
    pub risk: Risk,
    /// 来源平台（D33 候选卡用，如 `pixabay`）；无来源记录时为空串。
    pub source_platform: String,
    /// 署名串原文；CC BY 类命中时理由里注明须署名。
    pub attribution: String,
    /// 画质原始指标 `Quality.blur`（拉普拉斯方差，越大越清晰；字段名是历史遗留，
    /// 值是清晰度不是模糊度）。`None` = 未测。只做数值 tiebreak，不分档
    /// （画质阈值未决，是 C-M1 遗留问题）。
    pub blur: Option<f64>,
    /// 本工程 L2 里已用过的镜头：不硬过滤，只在排序里降级并在理由里注明。
    pub used_in_project: bool,
}

/// 召回路（设计 §5.3 的四路；声明顺序 = 理由里的出现顺序）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Route {
    Vector,
    Entity,
    Time,
    Rule,
}

/// 语义匹配档（设计 §5.4 的粗分档；声明顺序 = 排序用的档位顺序，
/// 高在前、无向量在最后）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    High,
    Mid,
    Low,
    None,
}

/// 一个候选镜头：附理由，供 AI/人挑选（设计 §5.1：系统做召回排序，模型只做挑选）。
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub shot: String,
    /// 余弦相似度（有向量比对时）；无向量比对时为 0.0。排序用它的分数带
    ///（`floor(score / SCORE_BAND)`），不是档位；档位只进理由与 §5.5 的
    /// 挑选分流。
    pub score: f32,
    pub tier: Tier,
    /// 命中的路（按 `Route` 声明顺序排：向量/实体/时间/规则）。
    pub routes: Vec<Route>,
    /// 理由（顺序：语义/实体/时间/规则；已用注明在最后）。
    pub reasons: Vec<String>,
}

/// 余弦相似度。空向量、维度不等、任一零向量 → 0.0（不是错误：没法比 = 不相关）。
/// 输入假定有限（embedding 输出）；非有限输入不在本函数里特殊处理。
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || b.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for i in 0..a.len() {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom > 0.0 {
        (dot / denom).clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// 余弦 → 语义档（阈值见 `TIER_HIGH_MIN` / `TIER_MID_MIN`）。
fn tier_for(cos: f32) -> Tier {
    if cos >= TIER_HIGH_MIN {
        Tier::High
    } else if cos >= TIER_MID_MIN {
        Tier::Mid
    } else {
        Tier::Low
    }
}

fn tier_label(tier: Tier) -> &'static str {
    match tier {
        Tier::High => "高",
        Tier::Mid => "中",
        Tier::Low => "低",
        Tier::None => "无",
    }
}

/// 召回过程中的一个候选（排序前；`routes` 用集合去重，最后再定序）。
struct Acc {
    shot: String,
    score: f32,
    tier: Tier,
    routes: BTreeSet<Route>,
    /// 查询去重字符在镜头描述/词文本里的重叠数（`query_overlap`；带内
    /// tiebreak 用，不单独成路）。
    overlap: usize,
    /// 语义理由（有向量比对时才有；与 `Vector` 路是否命中无关）。
    semantic: Option<String>,
    /// 实体理由（实体路命中时才有）。
    entity: Option<String>,
    /// 使它成为时间邻居的种子 id（已排序）。
    time_seeds: BTreeSet<String>,
    /// 使它成为规则候选的种子 id（已排序）。
    rule_seeds: BTreeSet<String>,
    used_in_project: bool,
    blur: Option<f64>,
    /// 授权风险档与来源（D33/D34）：只进理由，不进排序。
    risk: Risk,
    source_platform: String,
    #[allow(dead_code)]
    attribution: String,
}

impl Acc {
    fn new(shot: &ShotView, sem: Option<&(f32, Tier, Option<String>)>, query: &str) -> Self {
        let (score, tier, semantic) = match sem {
            Some((cos, tier, reason)) => (*cos, *tier, reason.clone()),
            None => (0.0, Tier::None, None),
        };
        Acc {
            shot: shot.id.clone(),
            score,
            tier,
            routes: BTreeSet::new(),
            overlap: query_overlap(query, shot),
            semantic,
            entity: None,
            time_seeds: BTreeSet::new(),
            rule_seeds: BTreeSet::new(),
            used_in_project: shot.used_in_project,
            blur: shot.blur,
            risk: shot.risk,
            source_platform: shot.source_platform.clone(),
            attribution: shot.attribution.clone(),
        }
    }

    fn into_candidate(self) -> Candidate {
        let mut reasons: Vec<String> = Vec::new();
        if let Some(s) = self.semantic {
            reasons.push(s);
        }
        if let Some(e) = self.entity {
            reasons.push(e);
        }
        if !self.time_seeds.is_empty() {
            let seeds: Vec<&str> = self.time_seeds.iter().map(String::as_str).collect();
            reasons.push(format!("时间：与 {} 同源相邻", seeds.join("、")));
        }
        if !self.rule_seeds.is_empty() {
            let seeds: Vec<&str> = self.rule_seeds.iter().map(String::as_str).collect();
            reasons.push(format!("规则：与 {} 同场景另一角度", seeds.join("、")));
        }
        if self.used_in_project {
            reasons.push("已用：本工程已用过，排序降级".to_string());
        }
        // 来源与授权档（D33/D34）：clean 不另注（候选卡由适配层统一写
        // `来源：<平台> · clean`）；attribution 注明须署名，unknown 注明风险。
        // recall() 本体不滤 risk（过滤在适配层，D47 接线），理由只作标注。
        let platform = if self.source_platform.is_empty() {
            "未知"
        } else {
            self.source_platform.as_str()
        };
        match self.risk {
            Risk::Attribution => {
                reasons.push(format!("来源：{platform} · attribution（须署名）"));
            }
            Risk::Unknown => {
                reasons.push(format!("来源：{platform} · risk=unknown"));
            }
            Risk::Clean => {}
        }
        Candidate {
            shot: self.shot,
            score: self.score,
            tier: self.tier,
            routes: self.routes.into_iter().collect(),
            reasons,
        }
    }
}

/// 排序元组（设计 §5.4；每键的依据见 `docs/c-m2-recall.md`）：
/// 分数带（`floor(余弦 / 0.03)` 降序）→ 查询证据路数（向量/实体，只计
/// 这两路）降序 → 查询字符重叠数降序 → 总命中路数降序 → 未用优先 →
/// blur 降序（未测排最后）→ ID 升序。
/// 时间/规则路是种子派生的连续性证据，不是查询相关性的独立证据，所以
/// 不进查询证据路数，只在总路数里作最后的 tiebreak。
fn cmp_candidates(a: &Acc, b: &Acc) -> std::cmp::Ordering {
    score_band(b.score)
        .cmp(&score_band(a.score))
        .then_with(|| query_route_count(b).cmp(&query_route_count(a)))
        .then_with(|| b.overlap.cmp(&a.overlap))
        .then_with(|| b.routes.len().cmp(&a.routes.len()))
        .then_with(|| a.used_in_project.cmp(&b.used_in_project))
        .then_with(|| blur_key(b.blur).total_cmp(&blur_key(a.blur)))
        .then_with(|| a.shot.cmp(&b.shot))
}

/// 余弦 → 分数带（带宽 `SCORE_BAND`）。带内分差视为模型噪声，用证据排；
/// 带间分差视为真实差距，分数说了算。无向量（0.0）落在 0 带，沉底。
/// `clip find` 的镜头/图片合并也用同一分数带（D105）。
pub fn score_band(score: f32) -> i32 {
    (score / SCORE_BAND).floor() as i32
}

/// 查询证据路数：向量路 + 实体路（与查询直接相关的两路）。时间/规则路
/// 不计入（它们从种子派生，与查询本身无关）。
fn query_route_count(acc: &Acc) -> usize {
    acc.routes
        .iter()
        .filter(|r| matches!(r, Route::Vector | Route::Entity))
        .count()
}

/// blur 数值 tiebreak：未测（`None`）排在已测之后（不知道 ≠ 好）。
fn blur_key(blur: Option<f64>) -> f64 {
    blur.unwrap_or(f64::NEG_INFINITY)
}

/// 景别 token 表：双字写法 → 规范景别（单字远/全/中/近，特写本身就是双字）。
const SHOT_SIZE_TOKENS: [(&str, &str); 5] = [
    ("远景", "远"),
    ("全景", "全"),
    ("中景", "中"),
    ("近景", "近"),
    ("特写", "特写"),
];
/// 景别 token 表：单字写法 → 规范景别。
const SHOT_SIZE_CHARS: [(&str, &str); 4] = [("远", "远"), ("全", "全"), ("中", "中"), ("近", "近")];

/// 景别序数（远→特写，由宽到紧）；相邻一档内算“约等于”。
fn shot_size_ord(size: &str) -> Option<usize> {
    match size {
        "远" => Some(0),
        "全" => Some(1),
        "中" => Some(2),
        "近" => Some(3),
        "特写" => Some(4),
        _ => None,
    }
}

/// 查询景别与入库景别是否“约等于”（相差 ≤ `SHOT_SIZE_TOLERANCE` 档）。
/// 未知景别返回 false（无法验证 ≠ 通过；实体路用）。
fn size_within(wanted: &str, actual: &str) -> bool {
    match (shot_size_ord(wanted), shot_size_ord(actual)) {
        (Some(w), Some(a)) => w.abs_diff(a) <= SHOT_SIZE_TOLERANCE,
        _ => false,
    }
}

/// 景别硬约束是否排除该镜头：只有景别已知且超出容差时才排除；未写景别
/// 的不排除（无法证伪 ≠ 排除，与授权 `None` 不排除同款口径）。
fn size_excluded(wanted: &str, shot: &ShotView) -> bool {
    match desc_shot_size(&shot.desc) {
        None => false,
        Some(actual) => !size_within(wanted, actual),
    }
}

/// 从查询里抽第一个景别 token，返回（规范景别， token 原文）。
/// 逐字符位置从左向右扫，同一位置双字优先于单字；只取最左边的第一个。
/// 已知局限：单字 token 可能误伤含该字的普通词（如“中国”的“中”），见文档。
fn extract_shot_size(query: &str) -> Option<(&'static str, &'static str)> {
    for (i, _) in query.char_indices() {
        let rest = &query[i..];
        for (token, size) in SHOT_SIZE_TOKENS {
            if rest.starts_with(token) {
                return Some((size, token));
            }
        }
        for (token, size) in SHOT_SIZE_CHARS {
            if rest.starts_with(token) {
                return Some((size, token));
            }
        }
    }
    None
}

/// 硬约束用的景别抽取：只认双字 token（远景/全景/中景/近景/特写）。
/// 单字 token 太容易误伤（“中国”的“中”），不能触发破坏性过滤；双字
/// 才是用户写景别的自然形式。
fn extract_shot_size_strict(query: &str) -> Option<(&'static str, &'static str)> {
    for (i, _) in query.char_indices() {
        let rest = &query[i..];
        for (token, size) in SHOT_SIZE_TOKENS {
            if rest.starts_with(token) {
                return Some((size, token));
            }
        }
    }
    None
}

/// 入库描述的景别值 → 规范景别。值是单字时直接对应；含双字写法（“近景”）时也认。
/// 找不到（未写景别）返回 `None`：此时景别要求无法验证，不算命中。
fn desc_shot_size(desc: &BTreeMap<String, String>) -> Option<&'static str> {
    let v = desc.get("景别")?;
    if v.contains("特写") {
        return Some("特写");
    }
    ["远", "全", "中", "近"]
        .into_iter()
        .find(|&size| v.contains(size))
}

/// 文本归一化（实体匹配与查询重叠共用）：转小写、只留字母数字。
/// 中文无影响（汉字是字母数字），ASCII 大小写不敏感，空格标点不改变结果。
fn norm_text(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// 查询去重字符（去景别 token、归一化后）在镜头描述（主体/动作/环境）
/// 或 ASR 词文本里出现过几个。中文单字多为完整词，单字重叠是弱证据，
/// 只做带内 tiebreak，不单独成路（成路会把它抬成与实体路同级的证据，
/// 单字噪声担不起）。
fn query_overlap(query: &str, shot: &ShotView) -> usize {
    let q = match extract_shot_size(query) {
        Some((_, token)) => query.replace(token, ""),
        None => query.to_string(),
    };
    let qchars: BTreeSet<char> = norm_text(&q).chars().collect();
    if qchars.is_empty() {
        return 0;
    }
    let desc_text = ["主体", "动作", "环境"]
        .iter()
        .filter_map(|k| shot.desc.get(*k))
        .cloned()
        .collect::<Vec<_>>()
        .concat();
    let hay = norm_text(&format!("{}{}", desc_text, shot.words.concat()));
    qchars.iter().filter(|c| hay.contains(**c)).count()
}

/// `text` 里所有长度 ≥ 2（字符数）的子串，在任一 `haystacks` 里出现过哪些。
/// 双方先归一化（转小写、只留字母数字，中文无影响）。返回去重后的最大匹配
/// （一个匹配是另一个的真子串时只留长的），按（长度降、字典升）排，理由稳定可读。
fn matched_substrings(text: &str, haystacks: &[String]) -> Vec<String> {
    let text = norm_text(text);
    let hay: Vec<String> = haystacks.iter().map(|h| norm_text(h)).collect();
    let chars: Vec<char> = text.chars().collect();
    let mut found: BTreeSet<String> = BTreeSet::new();
    for start in 0..chars.len() {
        for end in start + 2..=chars.len() {
            let sub: String = chars[start..end].iter().collect();
            if hay.iter().any(|h| h.contains(sub.as_str())) {
                found.insert(sub);
            }
        }
    }
    let mut maximal: Vec<String> = found
        .iter()
        .filter(|s| !found.iter().any(|o| o != *s && o.contains(s.as_str())))
        .cloned()
        .collect();
    maximal.sort_by(|a, b| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| a.cmp(b))
    });
    maximal
}

/// 实体路对一个镜头的判定：返回 `Some((景别要求， 实际景别， 命中的子串）)`。
/// - 查询含景别 token：要求 desc 景别与之一档内相符（`size_within`；用户写
///   的景别是近似意图，入库的景别是模型估计，精确匹配会叠加错杀正确答案，
///   见 `docs/c-m2-recall.md`）；剩余文本非空时还要求子串命中。
/// - 查询只剩景别词（剩余文本为空）：景别相符即命中，子串列表为空。
/// - 查询无景别 token：剩余文本（即查询本身）有子串命中即命中。
/// - desc 没写景别时景别要求无法验证，不算命中（D6：无法验证 ≠ 通过）。
///
/// 子串在（主体/动作/环境连起来的文本）或 ASR 词文本里出现即命中。
fn entity_match(
    query: &str,
    shot: &ShotView,
) -> Option<(Option<&'static str>, Option<&'static str>, Vec<String>)> {
    let size = extract_shot_size(query);
    let remainder: String = match size {
        Some((_, token)) => query.replace(token, ""),
        None => query.to_string(),
    };
    let remainder_is_empty = remainder.chars().all(|c| !c.is_alphanumeric());
    let desc_text = ["主体", "动作", "环境"]
        .iter()
        .filter_map(|k| shot.desc.get(*k))
        .cloned()
        .collect::<Vec<_>>()
        .concat();
    let words_text = shot.words.concat();
    let hits = matched_substrings(&remainder, &[desc_text, words_text]);
    match size {
        Some((wanted, _)) => {
            let actual = desc_shot_size(&shot.desc)?;
            if !size_within(wanted, actual) {
                return None;
            }
            if remainder_is_empty {
                Some((Some(wanted), Some(actual), Vec::new()))
            } else if hits.is_empty() {
                None
            } else {
                Some((Some(wanted), Some(actual), hits))
            }
        }
        None => {
            if hits.is_empty() {
                None
            } else {
                Some((None, None, hits))
            }
        }
    }
}

/// 多路召回的完整管线（设计 §5.3、§5.4；纯函数，不读文件、不调网络）。
///
/// 顺序：硬过滤最先（`authorized == Some(false)` 的镜头绝不出现；查询明确
/// 写出景别时，再滤掉景别已知且超出相邻一档的镜头）→ 向量路 + 实体路 →
/// 取前 3 名作种子 → 时间路 + 规则路 → 按 ID 去重 → 按排序元组排 →
/// 只返回前 `n` 个。
///
/// `risk` 不在这里过滤（C-M3 D47 接线取舍：`--include-unknown` 不进 `recall()`
/// 的签名，过滤发生在适配层 `load_find_inputs` / `recall_candidates`；
/// D35 由适配层前置过滤自然满足——unknown 镜头进不了 `recall()`，
/// 也就成不了时间/规则路种子）。`recall()` 只把 `risk` 写进候选理由
///（D33/D34：attribution 注明须署名，unknown 注明 `risk=unknown`），
/// 与 `authorized` 的 AND 叠加由适配层保证（D36）。
///
/// `query_vec` 是查询的语义向量（调用方嵌好传进来）；`shot_vecs` 以镜头 id
/// 查向量（调用方将来从 sidecar 传入），缺失即该镜头无向量。
/// 排序、阈值、理由文案的全部决策见 `docs/c-m2-recall.md`。
pub fn recall(
    shots: &[ShotView],
    query: &str,
    query_vec: Option<&[f32]>,
    shot_vecs: &BTreeMap<String, Vec<f32>>,
    n: usize,
) -> Vec<Candidate> {
    if n == 0 {
        return Vec::new();
    }
    // ① 硬过滤最先做（设计 §5.3；阶段 5 T0-04 口径）：未授权的镜头绝不出现，
    //    之后任何一路都见不到它。
    let shots: Vec<&ShotView> = shots
        .iter()
        .filter(|s| s.authorized != Some(false))
        .collect();
    // ①b 景别硬过滤（设计 §5.3；查询明确写出景别时）：景别已知且超出相邻
    //    一档的镜头不出现。只认双字 token（`extract_shot_size_strict`），
    //    单字 token 太容易误伤；未写景别的不排除（无法证伪 ≠ 排除）。
    //    没有景别 token 的查询不过滤——语义召回不退化成关键词匹配。
    let wanted_size = extract_shot_size_strict(query).map(|(size, _)| size);
    let shots: Vec<&ShotView> = match wanted_size {
        None => shots,
        Some(wanted) => shots
            .into_iter()
            .filter(|s| !size_excluded(wanted, s))
            .collect(),
    };

    // ② 语义比对（全量算一次，供向量路、档位、理由共用）：有查询向量且该镜头
    //    有向量时才有比对；没有 = 无档（`Tier::None`）。
    let mut sem: BTreeMap<String, (f32, Tier, Option<String>)> = BTreeMap::new();
    if let Some(qv) = query_vec {
        for shot in &shots {
            if let Some(sv) = shot_vecs.get(&shot.id) {
                let cos = cosine(qv, sv);
                let tier = tier_for(cos);
                sem.insert(
                    shot.id.clone(),
                    (
                        cos,
                        tier,
                        Some(format!("语义 {cos:.2}（{}）", tier_label(tier))),
                    ),
                );
            }
        }
    }

    // ③ 向量路 + 实体路。
    let mut acc: BTreeMap<String, Acc> = BTreeMap::new();
    for shot in &shots {
        let mut a = Acc::new(shot, sem.get(&shot.id), query);
        if let Some((cos, _, _)) = sem.get(&shot.id) {
            // 向量路：余弦 ≥ 召回下限（`VECTOR_MIN`，与中档下限解耦）才召回；
            // 低于此只留档位，不进向量路。
            if *cos >= VECTOR_MIN {
                a.routes.insert(Route::Vector);
            }
        }
        if let Some((wanted, actual, hits)) = entity_match(query, shot) {
            a.routes.insert(Route::Entity);
            let size_note = match (wanted, actual) {
                (Some(w), Some(a)) if a == w => format!("景别{w}"),
                (Some(w), Some(a)) => format!("景别{a}≈{w}"),
                _ => String::new(),
            };
            a.entity = Some(if hits.is_empty() {
                format!("实体：{size_note}")
            } else if size_note.is_empty() {
                format!("实体：命中「{}」", hits.join("/"))
            } else {
                format!("实体：{size_note}＋命中「{}」", hits.join("/"))
            });
        }
        if !a.routes.is_empty() {
            acc.insert(shot.id.clone(), a);
        }
    }

    // ④ 种子：向量/实体路的召回结果按排序元组取前 3 个（`SEED_LIMIT`）。
    let mut seeded: Vec<&Acc> = acc.values().collect();
    seeded.sort_by(|a, b| cmp_candidates(a, b));
    let seed_ids: Vec<String> = seeded
        .iter()
        .take(SEED_LIMIT)
        .map(|a| a.shot.clone())
        .collect();

    // ⑤ 时间路 + 规则路：从种子出发，在同 src 内按 start 排。
    //    start 相等时 id 定先后（原则 ⑦：可预测）。
    let mut by_src: BTreeMap<&str, Vec<&ShotView>> = BTreeMap::new();
    for shot in &shots {
        by_src.entry(shot.src.as_str()).or_default().push(shot);
    }
    for list in by_src.values_mut() {
        list.sort_by(|a, b| {
            a.start_s
                .total_cmp(&b.start_s)
                .then_with(|| a.id.cmp(&b.id))
        });
    }
    for seed_id in &seed_ids {
        let Some(seed) = shots.iter().find(|s| s.id == *seed_id) else {
            continue;
        };
        let Some(list) = by_src.get(seed.src.as_str()) else {
            continue;
        };
        let Some(pos) = list.iter().position(|s| s.id == *seed_id) else {
            continue;
        };
        let mut neighbors: Vec<(&ShotView, Route)> = Vec::new();
        if pos > 0 {
            neighbors.push((list[pos - 1], Route::Time));
        }
        if pos + 1 < list.len() {
            neighbors.push((list[pos + 1], Route::Time));
        }
        for (i, other) in list.iter().enumerate() {
            if i == pos || (pos > 0 && i == pos - 1) || i == pos + 1 {
                continue;
            }
            neighbors.push((other, Route::Rule));
        }
        for (other, route) in neighbors {
            let entry = acc
                .entry(other.id.clone())
                .or_insert_with(|| Acc::new(other, sem.get(&other.id), query));
            entry.routes.insert(route);
            if route == Route::Time {
                entry.time_seeds.insert(seed_id.clone());
            } else {
                entry.rule_seeds.insert(seed_id.clone());
            }
        }
    }

    // ⑥ 组装理由、排序、截断到前 n 个。
    let mut out: Vec<Acc> = acc.into_values().collect();
    out.sort_by(cmp_candidates);
    out.truncate(n);
    out.into_iter().map(Acc::into_candidate).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(id: &str, src: &str, start: f64) -> ShotView {
        ShotView {
            id: id.to_string(),
            src: src.to_string(),
            start_s: start,
            end_s: start + 4.0,
            desc: BTreeMap::new(),
            words: Vec::new(),
            authorized: None,
            // 夹具缺省 unknown（D46 口径）：recall() 本体不过滤 risk，
            // 候选理由末尾会多一条 `来源：未知 · risk=unknown` 标注；
            // 干净库行为（默认过滤）由适配层测，不在这里测。
            risk: Risk::Unknown,
            source_platform: String::new(),
            attribution: String::new(),
            blur: None,
            used_in_project: false,
        }
    }

    fn desc_of(
        shot_size: &str,
        subject: &str,
        action: &str,
        env: &str,
    ) -> BTreeMap<String, String> {
        [
            ("景别".to_string(), shot_size.to_string()),
            ("主体".to_string(), subject.to_string()),
            ("动作".to_string(), action.to_string()),
            ("环境".to_string(), env.to_string()),
        ]
        .into_iter()
        .collect()
    }

    fn approx_eq(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn cosine_basics() {
        assert!(approx_eq(cosine(&[1.0, 0.0], &[1.0, 0.0]), 1.0));
        assert!(approx_eq(cosine(&[1.0, 0.0], &[0.0, 1.0]), 0.0));
        assert!(approx_eq(cosine(&[1.0, 0.0], &[-1.0, 0.0]), -1.0));
        assert!(approx_eq(cosine(&[3.0, 4.0], &[3.0, 4.0]), 1.0));
        assert_eq!(cosine(&[], &[]), 0.0);
        assert_eq!(cosine(&[], &[1.0]), 0.0);
        assert_eq!(cosine(&[1.0, 2.0], &[1.0]), 0.0);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
    }

    #[test]
    fn tier_boundaries() {
        // 精确边界直接测 tier_for：从 f32 向量构造逐位精确的余弦不稳定，
        // 边界值本身是分档定义，见 docs/c-m2-recall.md。
        assert_eq!(tier_for(0.55), Tier::High);
        assert_eq!(tier_for(0.5499), Tier::Mid);
        assert_eq!(tier_for(0.40), Tier::Mid);
        assert_eq!(tier_for(0.3999), Tier::Low);
        assert_eq!(tier_for(0.0), Tier::Low);
        assert_eq!(tier_for(-1.0), Tier::Low);
        assert_eq!(tier_for(1.0), Tier::High);
    }

    #[test]
    fn tier_via_recall_with_clear_margins() {
        // 查询 [1,0,0]；余弦 0.9/0.45 各离阈值 0.05 以上，f32 误差不影响档位。
        let q = [1.0f32, 0.0, 0.0];
        let mut shots = vec![
            shot("shot:H.1", "a.mp4", 0.0),
            shot("shot:M.1", "a.mp4", 4.0),
        ];
        shots[0].desc = desc_of("近", "主持人", "说话", "演播室");
        shots[1].desc = desc_of("近", "主持人", "说话", "演播室");
        let mut vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        vecs.insert("shot:H.1".to_string(), vec![0.9, 0.435_889_9, 0.0]);
        vecs.insert("shot:M.1".to_string(), vec![0.45, 0.893_028, 0.0]);
        let out = recall(&shots, "近景说话", Some(&q), &vecs, 10);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].tier, Tier::High);
        assert_eq!(out[1].tier, Tier::Mid);
        assert!(
            out[0].reasons[0].starts_with("语义 0.90（高）"),
            "{:?}",
            out[0].reasons
        );
        assert!(
            out[1].reasons[0].starts_with("语义 0.45（中）"),
            "{:?}",
            out[1].reasons
        );
    }

    #[test]
    fn authorized_false_is_filtered_everywhere() {
        // A：向量满分但未授权；B：实体命中但未授权；C：未授权的时间邻居；
        // D：正常种子；E：正常时间邻居。A/B/C 必须一个都不出现。
        let q = [1.0f32, 0.0, 0.0];
        let mut a = shot("shot:A.1", "a.mp4", 0.0);
        a.authorized = Some(false);
        let mut b = shot("shot:B.1", "a.mp4", 4.0);
        b.authorized = Some(false);
        b.desc = desc_of("近", "主持人", "说话", "演播室");
        let mut c = shot("shot:C.1", "a.mp4", 8.0);
        c.authorized = Some(false);
        let mut d = shot("shot:D.1", "a.mp4", 12.0);
        d.desc = desc_of("近", "主持人", "说话", "演播室");
        let e = shot("shot:E.1", "a.mp4", 16.0);
        let shots = vec![a, b, c, d, e];
        let mut vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        vecs.insert("shot:A.1".to_string(), vec![1.0, 0.0, 0.0]);
        vecs.insert("shot:D.1".to_string(), vec![1.0, 0.0, 0.0]);
        let out = recall(&shots, "近景说话", Some(&q), &vecs, 10);
        let ids: Vec<&str> = out.iter().map(|c| c.shot.as_str()).collect();
        assert!(!ids.contains(&"shot:A.1"), "{ids:?}");
        assert!(!ids.contains(&"shot:B.1"), "{ids:?}");
        assert!(!ids.contains(&"shot:C.1"), "{ids:?}");
        assert!(ids.contains(&"shot:D.1"), "{ids:?}");
        assert!(ids.contains(&"shot:E.1"), "{ids:?}");
        // E 是 D 的时间邻居（C 被滤掉后不占位置），理由写 D。
        let e_out = out.iter().find(|c| c.shot == "shot:E.1").unwrap();
        assert_eq!(e_out.routes, vec![Route::Time]);
        assert_eq!(
            e_out.reasons,
            vec!["时间：与 shot:D.1 同源相邻", "来源：未知 · risk=unknown"]
        );
    }

    #[test]
    fn entity_closeup_speaking() {
        let mut near_speaking = shot("shot:N.1", "a.mp4", 0.0);
        near_speaking.desc = desc_of("近", "主持人", "说话", "演播室");
        let mut far_speaking = shot("shot:F.1", "b.mp4", 0.0);
        far_speaking.desc = desc_of("远", "主持人", "说话", "演播室");
        let mut near_walking = shot("shot:N.2", "c.mp4", 0.0);
        near_walking.desc = desc_of("近", "行人", "走路", "街道");
        let shots = vec![near_speaking, far_speaking, near_walking];
        let out = recall(&shots, "近景说话", None, &BTreeMap::new(), 10);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].shot, "shot:N.1");
        assert_eq!(out[0].routes, vec![Route::Entity]);
        assert_eq!(out[0].tier, Tier::None);
        assert_eq!(
            out[0].reasons,
            vec!["实体：景别近＋命中「说话」", "来源：未知 · risk=unknown"]
        );
    }

    #[test]
    fn entity_city_night_empty_shot() {
        let mut city = shot("shot:C.1", "a.mp4", 0.0);
        city.desc = desc_of("远", "城市", "车流", "夜景");
        let mut desert = shot("shot:D.1", "c.mp4", 0.0);
        desert.desc = desc_of("远", "沙漠", "风吹", "白天");
        let mut words_only = shot("shot:W.1", "b.mp4", 0.0);
        words_only.desc = desc_of("中", "路人", "行走", "街头");
        words_only.words = vec!["夜景".to_string(), "很美".to_string()];
        let shots = vec![city, desert, words_only];
        let out = recall(&shots, "城市夜景空镜", None, &BTreeMap::new(), 10);
        let ids: Vec<&str> = out.iter().map(|c| c.shot.as_str()).collect();
        assert_eq!(ids, vec!["shot:C.1", "shot:W.1"], "{out:?}");
        let city_out = &out[0];
        assert_eq!(
            city_out.reasons,
            vec!["实体：命中「城市/夜景」", "来源：未知 · risk=unknown"]
        );
        assert_eq!(
            out[1].reasons,
            vec!["实体：命中「夜景」", "来源：未知 · risk=unknown"]
        );
    }

    #[test]
    fn entity_shot_size_only_query() {
        let mut near1 = shot("shot:N.1", "a.mp4", 0.0);
        near1.desc = desc_of("近", "手", "拧紧", "车间");
        let mut near2 = shot("shot:N.2", "b.mp4", 0.0);
        near2.desc = desc_of("近景", "手", "松开", "车间");
        let mut far = shot("shot:F.1", "c.mp4", 0.0);
        far.desc = desc_of("远", "工厂", "运转", "车间");
        let mut nodesc = shot("shot:U.1", "d.mp4", 0.0);
        nodesc.desc = desc_of("", "手", "拧紧", "车间");
        let shots = vec![near1, near2, far, nodesc];
        let out = recall(&shots, "近景", None, &BTreeMap::new(), 10);
        let ids: Vec<&str> = out.iter().map(|c| c.shot.as_str()).collect();
        // 只剩景别词：该景别全部镜头；没写景别的不算（无法验证）。
        assert_eq!(ids, vec!["shot:N.1", "shot:N.2"], "{out:?}");
        assert_eq!(
            out[0].reasons,
            vec!["实体：景别近", "来源：未知 · risk=unknown"]
        );
    }

    #[test]
    fn time_and_rule_routes() {
        let q = [1.0f32, 0.0, 0.0];
        let mut seed = shot("shot:A.3", "a.mp4", 8.0);
        seed.desc = desc_of("中", "主持人", "说话", "演播室");
        let shots = vec![
            shot("shot:A.1", "a.mp4", 0.0),
            shot("shot:A.2", "a.mp4", 4.0),
            seed,
            shot("shot:A.4", "a.mp4", 12.0),
            shot("shot:A.5", "a.mp4", 16.0),
            shot("shot:B.1", "b.mp4", 0.0),
        ];
        let mut vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        vecs.insert("shot:A.3".to_string(), vec![1.0, 0.0, 0.0]);
        let out = recall(&shots, "无关查询词", Some(&q), &vecs, 10);
        let by_id = |id: &str| out.iter().find(|c| c.shot == id).unwrap();
        assert_eq!(by_id("shot:A.3").routes, vec![Route::Vector]);
        assert_eq!(by_id("shot:A.2").routes, vec![Route::Time]);
        assert_eq!(by_id("shot:A.4").routes, vec![Route::Time]);
        // A.2 没有向量：只有时间理由，没有语义理由（档为无）。
        assert_eq!(
            by_id("shot:A.2").reasons,
            vec!["时间：与 shot:A.3 同源相邻", "来源：未知 · risk=unknown"]
        );
        assert_eq!(by_id("shot:A.2").tier, Tier::None);
        assert_eq!(by_id("shot:A.1").routes, vec![Route::Rule]);
        assert_eq!(by_id("shot:A.5").routes, vec![Route::Rule]);
        assert_eq!(
            by_id("shot:A.1").reasons,
            vec![
                "规则：与 shot:A.3 同场景另一角度",
                "来源：未知 · risk=unknown"
            ]
        );
        assert!(out.iter().all(|c| c.shot != "shot:B.1"), "{out:?}");
    }

    #[test]
    fn dedupe_multi_route_hit_appears_once() {
        // s1、s2 同 src 相邻，各自向量满分、实体命中，又互为时间邻居：
        // 每个都应只出现一次，带三路。
        let q = [1.0f32, 0.0, 0.0];
        let mut s1 = shot("shot:S.1", "a.mp4", 0.0);
        s1.desc = desc_of("近", "主持人", "说话", "演播室");
        let mut s2 = shot("shot:S.2", "a.mp4", 4.0);
        s2.desc = desc_of("近", "主持人", "说话", "演播室");
        let shots = vec![s1, s2];
        let mut vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        vecs.insert("shot:S.1".to_string(), vec![1.0, 0.0, 0.0]);
        vecs.insert("shot:S.2".to_string(), vec![1.0, 0.0, 0.0]);
        let out = recall(&shots, "近景说话", Some(&q), &vecs, 10);
        assert_eq!(out.len(), 2, "{out:?}");
        for c in &out {
            assert_eq!(c.routes, vec![Route::Vector, Route::Entity, Route::Time]);
            assert_eq!(c.reasons.len(), 4, "{:?}", c.reasons);
        }
        assert_eq!(
            out[0].reasons,
            vec![
                "语义 1.00（高）",
                "实体：景别近＋命中「说话」",
                "时间：与 shot:S.2 同源相邻",
                "来源：未知 · risk=unknown",
            ]
        );
    }

    #[test]
    fn sort_order_and_used_demotion() {
        // 分数带 > 查询路数 > 重叠 > 总路数 > 未用 > blur 降序 > ID；已用注明并降级。
        // 每个镜头单独一个 src：种子没有同源邻居，时间/规则路不干扰排序断言。
        let q = [1.0f32, 0.0, 0.0];
        let mut h3 = shot("shot:H3", "s3.mp4", 0.0);
        h3.desc = desc_of("近", "主持人", "说话", "演播室");
        let mut h4 = shot("shot:H4", "s4.mp4", 0.0);
        h4.blur = Some(100.0);
        let mut h5 = shot("shot:H5", "s5.mp4", 0.0);
        h5.blur = Some(50.0);
        let h1 = shot("shot:H1", "s1.mp4", 0.0);
        let mut h2 = shot("shot:H2", "s2.mp4", 0.0);
        h2.used_in_project = true;
        let m = shot("shot:M1", "s6.mp4", 0.0);
        let mut l = shot("shot:L1", "s7.mp4", 0.0);
        l.desc = desc_of("近", "主持人", "说话", "演播室");
        let mut n = shot("shot:N1", "s8.mp4", 0.0);
        n.desc = desc_of("近", "主持人", "说话", "演播室");
        let shots = vec![h1, h2, h3, h4, h5, m, l, n];
        let mut vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        for id in ["shot:H1", "shot:H2", "shot:H3", "shot:H4", "shot:H5"] {
            vecs.insert(id.to_string(), vec![0.9, 0.435_889_9, 0.0]);
        }
        vecs.insert("shot:M1".to_string(), vec![0.4, 0.916_515_1, 0.0]);
        vecs.insert("shot:L1".to_string(), vec![0.2, 0.979_795_9, 0.0]);
        let out = recall(&shots, "近景说话", Some(&q), &vecs, 10);
        let ids: Vec<&str> = out.iter().map(|c| c.shot.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "shot:H3", "shot:H4", "shot:H5", "shot:H1", "shot:H2", "shot:M1", "shot:L1",
                "shot:N1",
            ],
            "{out:?}"
        );
        assert_eq!(out[0].routes, vec![Route::Vector, Route::Entity]);
        assert_eq!(out[4].tier, Tier::High);
        assert!(
            out[4].reasons.iter().any(|r| r.contains("已用")),
            "{:?}",
            out[4].reasons
        );
        assert_eq!(out[6].tier, Tier::Low);
        assert_eq!(out[6].reasons[0], "语义 0.20（低）");
        assert_eq!(out[7].tier, Tier::None);
        assert!(
            out[7].reasons.iter().all(|r| !r.contains("语义")),
            "{:?}",
            out[7].reasons
        );
        assert!(approx_eq(out[0].score, 0.9));
    }

    #[test]
    fn score_band_beats_route_count() {
        // 2026-12-01 真实验收的根因：种子 S（0.47 分，只有向量一路，
        // 独占一个 src）被邻居 N（0.32 分，向量+时间+规则三路）顶下去——
        // 旧排序里两者同档（中），路数说了算。分数带优先：带不同时路数
        // 不翻盘，N 路再多也排在 S 后面。
        let q = [1.0f32, 0.0, 0.0];
        let s = shot("shot:S.1", "a.mp4", 0.0);
        let p = shot("shot:P.1", "b.mp4", 0.0);
        let n = shot("shot:N.1", "b.mp4", 4.0);
        let x = shot("shot:X.1", "b.mp4", 8.0);
        let qq = shot("shot:Q.1", "b.mp4", 12.0);
        let shots = vec![s, p, n, x, qq];
        let mut vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        vecs.insert("shot:S.1".to_string(), vec![0.47, 0.882_66, 0.0]);
        vecs.insert("shot:P.1".to_string(), vec![0.4, 0.916_515_1, 0.0]);
        vecs.insert("shot:N.1".to_string(), vec![0.32, 0.947_37, 0.0]);
        vecs.insert("shot:Q.1".to_string(), vec![0.38, 0.924_98, 0.0]);
        let out = recall(&shots, "无关查询词", Some(&q), &vecs, 10);
        let ids: Vec<&str> = out.iter().map(|c| c.shot.as_str()).collect();
        assert_eq!(
            ids,
            vec!["shot:S.1", "shot:P.1", "shot:Q.1", "shot:N.1", "shot:X.1",],
            "{out:?}"
        );
        // N 确实攒到了三路，S 只有一路——但分数带差 5 档，路数不翻盘。
        let n_out = out.iter().find(|c| c.shot == "shot:N.1").unwrap();
        assert_eq!(n_out.routes, vec![Route::Vector, Route::Time, Route::Rule]);
        let s_out = out.iter().find(|c| c.shot == "shot:S.1").unwrap();
        assert_eq!(s_out.routes, vec![Route::Vector]);
        // 分数是手算向量拼出来的近似余弦（0.47 ± 0.001），断言只验量级。
        assert!((out[0].score - 0.47).abs() < 0.01, "{}", out[0].score);
    }

    #[test]
    fn size_filter_blocks_far_shots() {
        // 查询明确写出“近景”：远景镜头即使语义 0.9 也被硬过滤；中景（相邻
        // 一档）保留；未写景别的保留（无法证伪 ≠ 排除）。
        let q = [1.0f32, 0.0, 0.0];
        let mut far = shot("shot:F.1", "a.mp4", 0.0);
        far.desc = desc_of("远", "主持人", "说话", "演播室");
        let mut near = shot("shot:N.1", "b.mp4", 0.0);
        near.desc = desc_of("近", "主持人", "说话", "演播室");
        let mut mid = shot("shot:M.1", "c.mp4", 0.0);
        mid.desc = desc_of("中", "主持人", "说话", "演播室");
        let mut unknown = shot("shot:U.1", "d.mp4", 0.0);
        unknown.desc = desc_of("", "主持人", "说话", "演播室");
        let shots = vec![far, near, mid, unknown];
        let mut vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        vecs.insert("shot:F.1".to_string(), vec![0.9, 0.435_889_9, 0.0]);
        vecs.insert("shot:N.1".to_string(), vec![0.45, 0.893_028, 0.0]);
        vecs.insert("shot:M.1".to_string(), vec![0.4, 0.916_515_1, 0.0]);
        vecs.insert("shot:U.1".to_string(), vec![0.35, 0.936_75, 0.0]);
        let out = recall(&shots, "近景说话", Some(&q), &vecs, 10);
        let ids: Vec<&str> = out.iter().map(|c| c.shot.as_str()).collect();
        assert_eq!(ids, vec!["shot:N.1", "shot:M.1", "shot:U.1"], "{out:?}");
        // 中景命中实体路，理由写实际景别与“≈”（相邻一档，不是精确匹配）。
        let mid_out = out.iter().find(|c| c.shot == "shot:M.1").unwrap();
        assert_eq!(mid_out.routes, vec![Route::Vector, Route::Entity]);
        assert_eq!(
            mid_out.reasons[1], "实体：景别中≈近＋命中「说话」",
            "{:?}",
            mid_out.reasons
        );
        assert_eq!(
            out[0].reasons[1], "实体：景别近＋命中「说话」",
            "{:?}",
            out[0].reasons
        );
    }

    #[test]
    fn size_filter_strict_token_only() {
        // 单字景别 token 不触发硬过滤：“中国”的“中”是普通词，不是景别要求。
        // 双字 token 才触发。
        let q = [1.0f32, 0.0, 0.0];
        let mut far = shot("shot:F.1", "a.mp4", 0.0);
        far.desc = desc_of("远", "城市", "车流", "夜景");
        let mut mid = shot("shot:M.1", "b.mp4", 0.0);
        mid.desc = desc_of("中", "城市", "车流", "夜景");
        let shots = vec![far, mid];
        let mut vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        vecs.insert("shot:F.1".to_string(), vec![0.9, 0.435_889_9, 0.0]);
        vecs.insert("shot:M.1".to_string(), vec![0.4, 0.916_515_1, 0.0]);
        let out = recall(&shots, "中国城市夜景", Some(&q), &vecs, 10);
        let ids: Vec<&str> = out.iter().map(|c| c.shot.as_str()).collect();
        assert_eq!(ids, vec!["shot:F.1", "shot:M.1"], "{out:?}");
        // 同一对镜头，查询写“近景”时远景被滤掉，只剩中景。
        let out = recall(&shots, "近景说话", Some(&q), &vecs, 10);
        let ids: Vec<&str> = out.iter().map(|c| c.shot.as_str()).collect();
        assert_eq!(ids, vec!["shot:M.1"], "{out:?}");
    }

    #[test]
    fn entity_tolerant_size_reason() {
        // 实体路的景别要求也是相邻一档：中景镜头命中“近景说话”，理由写
        // 实际景别与“≈”，不谎称它是近景。
        let mut mid = shot("shot:M.1", "a.mp4", 0.0);
        mid.desc = desc_of("中", "主持人", "说话", "演播室");
        let out = recall(&[mid], "近景说话", None, &BTreeMap::new(), 10);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].routes, vec![Route::Entity]);
        assert_eq!(out[0].tier, Tier::None);
        assert_eq!(
            out[0].reasons,
            vec!["实体：景别中≈近＋命中「说话」", "来源：未知 · risk=unknown"]
        );
    }

    #[test]
    fn overlap_breaks_near_tie() {
        // 2026-12-01 真实验收的另一根因：公交车镜头（0.477）与夜间大火
        // 镜头（0.456）同在 0.03 分数带、都只有向量一路，语义分差 0.021
        // 是模型噪声；查询字符重叠（夜）让大火镜头翻到前面。
        let q = [1.0f32, 0.0, 0.0];
        let mut fire = shot("shot:C.1", "a.mp4", 0.0);
        fire.desc = desc_of("远", "大火与烟雾", "燃烧并蔓延", "夜间街道");
        let mut bus = shot("shot:B.1", "b.mp4", 0.0);
        bus.desc = desc_of("全", "公交车", "车门敞开停在路边", "街道路面");
        let shots = vec![fire, bus];
        let mut vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        vecs.insert("shot:C.1".to_string(), vec![0.456, 0.889_98, 0.0]);
        vecs.insert("shot:B.1".to_string(), vec![0.477, 0.878_9, 0.0]);
        let out = recall(&shots, "城市夜景空镜", Some(&q), &vecs, 10);
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(out[0].shot, "shot:C.1");
        assert_eq!(out[1].shot, "shot:B.1");
        // 分数上公交车更高（0.477 > 0.456），是重叠翻过来的，不是分数。
        assert!(out[0].score < out[1].score);
        assert_eq!(out[0].routes, vec![Route::Vector]);
        assert_eq!(out[1].routes, vec![Route::Vector]);
    }

    #[test]
    fn recall_truncates_to_n() {
        let q = [1.0f32, 0.0, 0.0];
        let mut shots = Vec::new();
        let mut vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        for i in 0..5 {
            let id = format!("shot:T.{i}");
            shots.push(shot(&id, "a.mp4", f64::from(i) * 4.0));
            vecs.insert(id, vec![1.0, 0.0, 0.0]);
        }
        let out = recall(&shots, "查询", Some(&q), &vecs, 2);
        assert_eq!(out.len(), 2);
        assert_eq!(recall(&shots, "查询", Some(&q), &vecs, 0).len(), 0);
        assert_eq!(recall(&[], "查询", Some(&q), &vecs, 5).len(), 0);
    }

    #[test]
    fn no_query_vec_means_no_vector_route() {
        let mut s = shot("shot:E.1", "a.mp4", 0.0);
        s.desc = desc_of("近", "主持人", "说话", "演播室");
        let mut vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        vecs.insert("shot:E.1".to_string(), vec![1.0, 0.0, 0.0]);
        let out = recall(&[s], "近景说话", None, &vecs, 10);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].routes, vec![Route::Entity]);
        assert_eq!(out[0].tier, Tier::None);
        assert_eq!(out[0].score, 0.0);
    }

    #[test]
    fn seed_at_src_edge_has_one_time_neighbor() {
        // 种子是同 src 第一个镜头：只有后一个是时间邻居，其余是规则。
        let q = [1.0f32, 0.0, 0.0];
        let shots = vec![
            shot("shot:E.1", "a.mp4", 0.0),
            shot("shot:E.2", "a.mp4", 4.0),
            shot("shot:E.3", "a.mp4", 8.0),
        ];
        let mut vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        vecs.insert("shot:E.1".to_string(), vec![1.0, 0.0, 0.0]);
        let out = recall(&shots, "无关", Some(&q), &vecs, 10);
        let by_id = |id: &str| out.iter().find(|c| c.shot == id).unwrap();
        assert_eq!(by_id("shot:E.2").routes, vec![Route::Time]);
        assert_eq!(by_id("shot:E.3").routes, vec![Route::Rule]);
    }

    #[test]
    fn risk_attribution_reason_flags_attribution_duty() {
        // D33：attribution 候选的理由须注明档位与署名义务。
        let mut s = shot("shot:A.1", "a.mp4", 0.0);
        s.desc = desc_of("近", "主持人", "说话", "演播室");
        s.risk = Risk::Attribution;
        s.source_platform = "incompetech".to_string();
        s.attribution = "Kevin MacLeod".to_string();
        let out = recall(&[s], "近景说话", None, &BTreeMap::new(), 10);
        assert_eq!(out.len(), 1);
        assert!(
            out[0]
                .reasons
                .iter()
                .any(|r| r == "来源：incompetech · attribution（须署名）"),
            "{:?}",
            out[0].reasons
        );
    }

    #[test]
    fn risk_unknown_reason_flagged_and_clean_adds_no_reason() {
        // D34：unknown 候选注明 risk=unknown；clean 不另注理由
        //（候选卡的 `来源：<平台> · clean` 由适配层统一写）。
        let mut u = shot("shot:U.1", "a.mp4", 0.0);
        u.desc = desc_of("近", "主持人", "说话", "演播室");
        u.risk = Risk::Unknown;
        u.source_platform = "x".to_string();
        let mut c = shot("shot:C.1", "b.mp4", 0.0);
        c.desc = desc_of("近", "主持人", "说话", "演播室");
        c.risk = Risk::Clean;
        c.source_platform = "pixabay".to_string();
        let out = recall(&[u, c], "近景说话", None, &BTreeMap::new(), 10);
        assert_eq!(out.len(), 2);
        let u_out = out.iter().find(|x| x.shot == "shot:U.1").unwrap();
        assert!(
            u_out.reasons.iter().any(|r| r == "来源：x · risk=unknown"),
            "{:?}",
            u_out.reasons
        );
        let c_out = out.iter().find(|x| x.shot == "shot:C.1").unwrap();
        assert!(
            c_out.reasons.iter().all(|r| !r.contains("来源")),
            "{:?}",
            c_out.reasons
        );
    }

    #[test]
    fn risk_does_not_change_sort_order() {
        // D33：clean 与 attribution 排序完全同等，不分档、不降级。
        // 两镜头同分同 desc，只有 risk 不同：顺序只由 ID 定。
        let q = [1.0f32, 0.0, 0.0];
        let mut a = shot("shot:A.1", "a.mp4", 0.0);
        a.desc = desc_of("近", "主持人", "说话", "演播室");
        a.risk = Risk::Attribution;
        a.source_platform = "incompetech".to_string();
        let mut b = shot("shot:B.1", "b.mp4", 0.0);
        b.desc = desc_of("近", "主持人", "说话", "演播室");
        b.risk = Risk::Clean;
        b.source_platform = "pixabay".to_string();
        let shots = vec![b, a];
        let mut vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        vecs.insert("shot:A.1".to_string(), vec![1.0, 0.0, 0.0]);
        vecs.insert("shot:B.1".to_string(), vec![1.0, 0.0, 0.0]);
        let out = recall(&shots, "近景说话", Some(&q), &vecs, 10);
        let ids: Vec<&str> = out.iter().map(|c| c.shot.as_str()).collect();
        assert_eq!(ids, vec!["shot:A.1", "shot:B.1"], "{out:?}");
    }

    #[test]
    fn risk_from_str_round_trips() {
        assert_eq!(Risk::from_str("clean"), Some(Risk::Clean));
        assert_eq!(Risk::from_str("attribution"), Some(Risk::Attribution));
        assert_eq!(Risk::from_str("unknown"), Some(Risk::Unknown));
        assert_eq!(Risk::from_str("bogus"), None);
        assert_eq!(Risk::Clean.as_str(), "clean");
        assert_eq!(Risk::default(), Risk::Unknown);
    }
}

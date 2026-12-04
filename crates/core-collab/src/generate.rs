//! C-M3 生成管线：通用管线与 provider 包抽象。
//!
//! 依据：`docs/c-m3-design.md` §2（五步通用管线）、§3（包抽象）、§5（锁定）、
//! §6（占位卡与成本预估）；`docs/design.md` §1 九条第一性原理、§8 生成管线。
//!
//! 本模块只放**类型、静态注册表与纯函数**，不实现任何读写、不调网络、不碰密钥：
//! - 指纹是纯函数（原则⑦：同一输入同一指纹；原则④：哈希由程序算，不靠模型猜）；
//! - 注册表是程序内的静态表（设计 §3.1：包的新增、删除走代码评审，不走运行时配置）；
//! - `LockRecord` 只有类型定义，读写另由实现阶段定（原则⑤：锁事实的主人只有一个，
//!   不在本模块先造第二个读写入口）；
//! - reserved 包只有注册表记录，没有调用代码（设计 D14；原则⑦：接入点是待验证的声明，
//!   不是已验证的事实）。
//!
//! 与 `resynth.rs` 的关系（D3/D4/D11）：本模块的 [`fingerprint`] 是从 resynth 的
//! TTS 指纹里抽出的通用版；resynth 的 `fingerprint` 改成调它。注意一个如实写出的出入：
//! 旧 TTS 指纹把 `rate_bits.to_be_bytes()`（8 个原始字节）直接混入 FNV-1a，而通用签名的
//! `params` 是 `&str`、装不下非 UTF-8 原始字节，所以 TTS 的哈希**值**与抽取前不同
//! （`params` 里 rate 改为十进制文本）。不变的是：输出格式仍是 `"{model}:{h:016x}"`、
//! model 段仍是模型 id、同一输入仍得同一指纹、锁文件字段顺序与 `gen/<id>.wav` 路径、
//! `price: null` 的 dry-run 口径。仓库里没有任何测试或夹具钉死旧哈希值
//! （`golden/fixtures/min_explainer` 的锁哈希全是 `"stub-unverified"`；缓存往返测试
//! 都是同一函数写读、自洽），所以这次值变不破坏任何回归；但真实工程里已有的旧锁文件
//! 会有一次指纹失配、触发一次重新合成，之后即稳定——这是抽取的已知代价，不是静默漂移。

use serde::{Deserialize, Serialize};

/// 来源元数据快照（设计 §5.2 D24、U22 已定）：锁记录里存的 8 字段全量 +
/// 有 `content_id` 时带上。快照的主人是 provenance 表（原则⑤），锁里只存
/// 快照、不复制文件；缺行时拒绝锁定、不编造（见 `clip execute`）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceSnapshot {
    pub source_url: String,
    pub source_platform: String,
    pub author: String,
    pub license: String,
    pub license_url: String,
    pub attribution: String,
    pub risk: String,
    pub fetched_at: String,
    /// Content ID 注册标记（设计 D56）：有值时带上，缺字段 = 未核查。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_id: Option<bool>,
}

impl ProvenanceSnapshot {
    /// 从 `core_model::Provenance` 行原样快照（字段一一对应，不推导、不补值）。
    pub fn from_provenance(p: &core_model::Provenance) -> Self {
        ProvenanceSnapshot {
            source_url: p.source_url.clone(),
            source_platform: p.source_platform.clone(),
            author: p.author.clone(),
            license: p.license.clone(),
            license_url: p.license_url.clone(),
            attribution: p.attribution.clone(),
            risk: p.risk.clone(),
            fetched_at: p.fetched_at.clone(),
            content_id: p.content_id,
        }
    }
}

/// 本次反向检查的记录（设计 §8 总口径、U22 已定）：检查结果写进锁记录
/// （锁定成功时）或条目的 `check` 字段（拒绝锁定时），不只打印在终端上。
/// `kind` 与结论、数值、理由四项齐全；各 kind 专用的数值字段只在相关 kind
/// 出现时写（`skip_serializing_if`），不编无关字段。
/// 注意：U13 起 `music` 的响度实测值是 `f64`，故本 struct 只派生 `PartialEq`
/// 不派生 `Eq`（浮点无全等语义；`LockRecord` 同款处理）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LockCheck {
    /// kind：`image` / `video` / `music`。
    pub kind: String,
    /// 结论：`pass`（通过）/ `warn`（警告后继续锁定）/ `incomplete`
    /// （未完成，标注后继续锁定）/ `refused`（拒绝锁定）。
    pub verdict: String,
    /// 理由（多条用 `；` 连接；拒绝时写明拒绝原因）。
    pub note: String,
    /// image：比对阈值（已校准 300‰，U20，D97）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold_permille: Option<i64>,
    /// image：总分（三字段 `similarity_permille` 的最小值，D67）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_permille: Option<i64>,
    /// image：spec 主体对入库主体的相似度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_permille: Option<i64>,
    /// image：spec 动作对入库动作的相似度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_permille: Option<i64>,
    /// image：spec 环境对入库环境的相似度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_permille: Option<i64>,
    /// image：景别比对结果（`equal` / `adjacent`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framing: Option<String>,
    /// image：spec 提供了哪些字段（供人分辨“未指定”与“不匹配”，不编造未写字段）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spec_fields: Vec<String>,
    /// music：所需小节数（D62）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_bars: Option<u32>,
    /// music：实有小节数（D62）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_bars: Option<u32>,
    /// music：响度处置（`"pass"` / `"warn"` / `"reject"` / `"not_measured"`，U13，D64）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudness: Option<String>,
    /// music：入库实测的综合响度（LUFS，U13，D63）；旧库无此字段时不写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudness_lufs: Option<f64>,
    /// music：入库实测的真峰（dBTP，U13，D63）；旧库无此字段时不写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub true_peak_db: Option<f64>,
    /// music：可纠正档的建议 `level`（dB，U13，D64；只在警告档写）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_level_db: Option<i32>,
}

/// 锁模式（设计 §3.1、§5）：产出本身 / 引用 / 只存源描述。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LockMode {
    /// 随机型：锁产出本身（如 TTS 的 `gen/<id>.wav`、将来的生图/生视频/AI 配乐）。
    Output,
    /// 库查找：锁库条目引用，不复制文件（设计 D24；原则⑤：库条目是事实，锁只是引用）。
    Reference,
    /// 确定型：锁就是源描述本身，产出是可丢弃的缓存（设计 D25；原则②③）。
    Description,
}

/// 包的接通状态（设计 §3.1）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageStatus {
    /// 已接通。
    Connected,
    /// 替身：明确拒绝真实调用的占位实现。
    Stub,
    /// 槽位：连实现都没有、只有接入点记录的未来包。
    Reserved,
}

/// 一个 provider 包的注册表条目（设计 §3.1 的注册表形态；本模块只取静态声明部分）。
///
/// `caps` / `resolve` / `produce` / `reverse_check` / `estimate_cost` / `limits`
/// 是行为，不是静态数据，不进本 struct——注册表只声明“包是谁、管哪种 kind、锁什么、
/// 密钥从哪来、成本怎么算”，行为由各包的实现方另行提供（原则④：管线只按声明调用，不猜）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Package {
    /// 包唯一标识，写进锁记录与来源元数据，永久有效、不复用（设计 §3.1）。
    pub id: &'static str,
    /// 支持的 kind 列表（如 `["tts"]`、`["music", "bgm", "soundtrack"]`）。
    pub kinds: &'static [&'static str],
    /// 锁模式（见 [`LockMode`]）。
    pub lock_mode: LockMode,
    /// 接通状态（见 [`PackageStatus`]）。
    pub status: PackageStatus,
    /// 密钥来源：环境变量名，只声明名字，不存值；本地库包为 `None`。
    pub key_env: Option<&'static str>,
    /// 成本公式（文本）：已接通的库包为零费用公式；reserved 包为调研文档的公式；
    /// 单价未知时为 `None`（不编单价，设计 D28）。
    pub cost_formula: Option<&'static str>,
}

/// 包注册表：静态表，不是配置文件（设计 §3.1）。
///
/// 顺序即优先级：同一 kind 有多个包时，先列出的先命中——库查找包在生成包之前
/// （原则②：库内命中零 token，库优先于生成；设计 §1.1 的推导链）。
pub static PACKAGES: &[Package] = &[
    Package {
        id: "tts-mimo",
        kinds: &["tts"],
        lock_mode: LockMode::Output,
        status: PackageStatus::Connected,
        key_env: Some("MIMO_API_KEY"),
        // MiMo 限时免费、官方未公布单价：cost_formula 为 None，不编单价
        //（resynth `dry_run()` 的 `price: null` 口径，设计 D28）。
        cost_formula: None,
    },
    Package {
        id: "lib-image",
        kinds: &["image"],
        lock_mode: LockMode::Reference,
        status: PackageStatus::Connected,
        key_env: None,
        cost_formula: Some("库内命中零 token、零费用"),
    },
    Package {
        id: "lib-video",
        kinds: &["video"],
        lock_mode: LockMode::Reference,
        status: PackageStatus::Connected,
        key_env: None,
        cost_formula: Some("库内命中零 token、零费用"),
    },
    Package {
        id: "lib-music",
        kinds: &["music", "bgm", "soundtrack"],
        lock_mode: LockMode::Reference,
        status: PackageStatus::Connected,
        key_env: None,
        cost_formula: Some("库内命中零 token、零费用"),
    },
    // --- 以下三个是 reserved 槽位（设计 §3.4、D14）：只记四项接入点——
    // 模型 id、端点形态、密钥环境变量名、成本公式；没有任何调用代码、重试策略、默认值。
    // 接通前须按四项逐项实测，实测推翻哪项就改哪项。
    Package {
        // 模型 id：`black-forest-labs/flux-3-image-klein`。
        // 端点形态：OpenRouter Image API，`POST /v1/images/generations`。
        id: "gen-flux3-klein",
        kinds: &["image"],
        lock_mode: LockMode::Output,
        status: PackageStatus::Reserved,
        key_env: Some("OPENROUTER_API_KEY"),
        cost_formula: Some(
            "单价（768 $0.008 / 1K $0.009 / 1.5K $0.011 / 2K $0.014 / 4K $0.036）× 张数 × variants",
        ),
    },
    Package {
        // 模型 id：`alibaba/wan-3.0`。
        // 端点形态：OpenRouter 视频 API（异步），`POST /api/v1/videos`，轮询取结果。
        id: "gen-wan3",
        kinds: &["video"],
        lock_mode: LockMode::Output,
        status: PackageStatus::Reserved,
        key_env: Some("OPENROUTER_API_KEY"),
        cost_formula: Some(
            "单价（480p $0.03/秒 / 720p $0.06/秒 / 1080p $0.12/秒，含原生音频）× 秒数 × 重抽系数 2 + 购 credit 5.5% 手续费",
        ),
    },
    Package {
        // 模型 id：`google/lyria-3-pro-preview`（30 秒片段用 `lyria-3-clip-preview`）。
        // 端点形态：OpenRouter chat completions + 音频模态，请求体加
        // `"modalities": ["text", "audio"]`，必须开流式（`stream: true`），SSE 流回 base64 音频。
        id: "gen-lyria3-pro",
        kinds: &["music"],
        lock_mode: LockMode::Output,
        status: PackageStatus::Reserved,
        key_env: Some("OPENROUTER_API_KEY"),
        cost_formula: Some("预览期 $0；正式价 $0.08/首 × 首数"),
    },
];

/// 按 kind 找包：返回注册表里第一个支持该 kind 的包（即优先级最高的包）。
///
/// 未知 kind 返回 `None`。同一 kind 有库包与生成槽位时，库包在前、总先命中
/// （原则②：库优先；`PACKAGES` 的顺序就是这条优先级的声明）。
pub fn package_for_kind(kind: &str) -> Option<&'static Package> {
    PACKAGES.iter().find(|p| p.kinds.contains(&kind))
}

/// FNV-1a 64：缓存指纹用，确定性哈希，不依赖 Rust 版本（从 resynth.rs 抽出）。
pub fn fnv_mix(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// 通用缓存指纹（设计 §2.3、D5）：`H(kind, 源描述, 参数, 服务商包 + 模型版本, 种子)`。
///
/// 五项构成固定，任一项变则旧缓存失效；种子只在包接受种子参数时出现（`Some` 时混入，
/// `None` 时缺席，不补默认值——缺席不是缺陷，是包能力的诚实记录）。
/// 字段间以 `"\n"` 分隔（沿用 resynth 的分隔口径）；输出格式沿用
/// `"{model}:{h:016x}"` 的两段式，`model` 段就是 `provider_model`。
/// 指纹不包含调用时间、调用次数、操作者、本地路径（指纹是内容的函数，不是过程的函数）。
///
/// TTS 特化：`fingerprint("tts", spoken, "{voice}\n{rate_bits}", model, None)`，
/// 即 `resynth::fingerprint` 的委托目标（见该函数的注释：哈希值与抽取前不同，格式不变）。
pub fn fingerprint(
    kind: &str,
    desc: &str,
    params: &str,
    provider_model: &str,
    seed: Option<&str>,
) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    h = fnv_mix(h, kind.as_bytes());
    h = fnv_mix(h, b"\n");
    h = fnv_mix(h, desc.as_bytes());
    h = fnv_mix(h, b"\n");
    h = fnv_mix(h, params.as_bytes());
    h = fnv_mix(h, b"\n");
    h = fnv_mix(h, provider_model.as_bytes());
    if let Some(seed) = seed {
        h = fnv_mix(h, b"\n");
        h = fnv_mix(h, seed.as_bytes());
    }
    format!("{provider_model}:{h:016x}")
}

/// 锁记录（设计 §5.1、§5.2 D24、U22 已定）：每条锁记生产者（包 id + 模型）
/// 与指纹；库查找锁再记引用、内容哈希、库版本、pick、来源快照与本次检查记录。
///
/// 只定义类型，不实现读写——读写的主人是 `clip execute`（原则⑤：锁事实只有
/// 一个主人）。注意：这不是 resynth 的 TTS 锁条目（那条目另有词级时间与反向
/// 检查结果，形态不同，见 `resynth.rs` 的注释）；两者各有主人，不强行合一。
/// TTS 锁形态套不上的地方（U22 已定）：TTS 锁的是产出字节（audio 路径 + dur +
/// hash + 词级时间），库引用锁的是引用（entry_ref + entry_hash +
/// library_version + 快照），所以只复用文件级形状（`{entries, format}` +
/// pretty JSON），不复用条目形状；本 struct 的扩展字段就是为此加的。
/// 注意：`check` 含 `f64` 响度实测值（U13），故只派生 `PartialEq` 不派生 `Eq`。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LockRecord {
    /// 生产者：包 id（如 `tts-mimo`、`lib-image`）。
    pub provider: String,
    /// 模型 id + 版本（如 `mimo-v2.5-tts`）；库查找包取条目 `fingerprint` 的
    /// model 段，即包 id（如 `lib-image`；lib-music 无模型，生产者就是确定性
    /// 筛选本身，不编一个模型名）。
    pub model: String,
    /// 指纹（[`fingerprint`] 的输出）。
    pub fingerprint: String,
    /// kind（如 `tts`、`image`）。
    pub kind: String,
    /// 锁定的槽位（如旁白 id、节拍 visual 槽位）。
    pub slot: String,
    /// 库查找的引用（`reference` 锁模式的条目 id；`output` 模式为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_ref: Option<String>,
    /// 创建者（设计 §3.1 的 by 口径：`human` 或 `ai:<name>`）。
    pub created_by: String,
    /// 条目内容哈希（U22）：FNV-1a hex，对条目索引记录 + 其 src 内容哈希
    /// （`media.sources` 表）做规范化哈希；漂移只看它（原则⑦：确定性可算）。
    #[serde(default)]
    pub entry_hash: String,
    /// 锁定时 src 的内容哈希（D115，U6 跨工程重找的键）：`media.sources`
    /// 表里的值；旧锁无此字段（None），无法重找、如实报。只在有值时序列化。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src_hash: Option<String>,
    /// 锁定时视频窗口（D115）：同一文件多镜头时 src_hash alone 有歧义，
    /// 用 src_in/src_out（flicks）消歧；非视频条目为 None。只在有值时序列化。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src_in: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src_out: Option<i64>,
    /// 库版本（U22）：FNV-1a hex，对 `media/index.yaml` 字节 + 有
    /// `media/images.yaml` 时其字节做哈希；只作审计，不做漂移判定。
    #[serde(default)]
    pub library_version: String,
    /// 锁定的 pick（1-based，条目的一级字段；原则⑦：选过的就是事实）。
    #[serde(default)]
    pub pick: u32,
    /// 来源元数据快照（8 字段全量 + 有 `content_id` 时带上；见 [`ProvenanceSnapshot`]）。
    #[serde(default)]
    pub provenance: ProvenanceSnapshot,
    /// 本次反向检查记录（见 [`LockCheck`]）。
    #[serde(default)]
    pub check: LockCheck,
}

/// 占位卡状态（设计 §6.1）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaceholderState {
    /// `Generate` 已接受，生成/查找还没跑完。
    Generating,
    /// `Generate` 已接受，库查找已跑完但没命中。
    LibraryMiss,
    /// 已锁定的引用漂移/丢失（库条目被删或哈希变了）。
    StaleRef,
}

/// 成本预估的置信度（设计 §6.2）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CostConfidence {
    /// 确定的数（零就是零，不是估算）。
    Exact,
    /// 仅预估（未接通的生成包，`executable` 须为 false，不计入可执行总价）。
    EstimateOnly,
}

/// 成本预估（设计 §6.2）：`{amount, currency, formula, confidence}`。
///
/// 不知道单价时 `amount` 为 `None` 并明说，不编单价（resynth `dry_run()` 的
/// `price: null` 口径，设计 D28）。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CostEstimate {
    /// 金额；`None` 表示未知单价、无法预估。
    pub amount: Option<f64>,
    /// 币种（如 `"USD"`）。
    pub currency: &'static str,
    /// 成本公式（文本，如 `"单价 1K $0.009 × 1 张 × variants 3"`）。
    pub formula: String,
    /// 置信度（见 [`CostConfidence`]）。
    pub confidence: CostConfidence,
    /// 是否可执行：未接通的生成包为 false，不计入可执行总价（设计 D28）。
    pub executable: bool,
}

/// 库查找的零成本预估：amount 0、USD、“库内命中零 token、零费用”、Exact、可执行
/// （设计 §6.2：库查找 hit 与 miss 都是 0——查找本身免费，花掉的只是本地向量检索）。
pub fn zero_cost() -> CostEstimate {
    CostEstimate {
        amount: Some(0.0),
        currency: "USD",
        formula: "库内命中零 token、零费用".to_string(),
        confidence: CostConfidence::Exact,
        executable: true,
    }
}

/// 占位卡（设计 §6.1）：与正式资产共用同一个 `gen:` id，生成完后原地替换，id 不变
/// （设计 D26；原则⑤：ID 永久有效、不复用）。
///
/// 脚本视图与时间线视图共用同一份数据，渲染各异。`fallback` 必须写人下一步能干什么，
/// 不许只写“等待”（原则⑧：人的注意力贵，占位卡要一次说清还能干什么）。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Placeholder {
    /// 与正式资产同一 id（如 `gen:img.S2.1`）。
    pub id: String,
    /// kind（如 `image`）。
    pub kind: String,
    /// 状态（见 [`PlaceholderState`]）。
    pub state: PlaceholderState,
    /// 源描述的一句话，供人一眼认出这是什么。
    pub spec_summary: String,
    /// 正在跑（或已跑过）的是哪个包（如 `lib-image`、`gen-flux3-klein`）。
    pub package: String,
    /// variants 进度（已完成数，总数）；库查找时总数为 1（一次召回）。
    pub progress: Option<(u32, u32)>,
    /// 成本预估（见 [`CostEstimate`]）。
    pub est_cost: CostEstimate,
    /// 详细原因：`library_miss` / `stale_ref` 时含召回统计。
    pub reason: String,
    /// 创建者（设计 §3.1 的 by 口径：`human` 或 `ai:<name>`）。
    pub created_by: String,
    /// 人下一步能干什么（如 `"继续剪辑其他部分"`）。
    pub fallback: String,
}

/// 反向检查的结果（设计 §3.1、D10；供 C 路的反向检查用）。
///
/// 只有三态加一个例外，没有第四种“失败即丢弃”：检查的目的是让人看见问题，
/// 不是让程序替人决定产出能不能用（原则⑧；resynth 先例：相似度 < 0.9 只警告并标注）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckOutcome {
    /// 通过。
    Pass,
    /// 警告：标注后继续锁定。
    Warn {
        /// 警告内容（含数值与后果，如相似度低于 0.9）。
        note: String,
    },
    /// 未完成：标注后继续锁定（如转录失败）。
    Incomplete {
        /// 未完成的原因。
        note: String,
    },
    /// 例外（D10）：产出与源描述完全无关时记此态并进待决队列；
    /// “完全无关”的阈值待实现阶段按真实失败样本校准（设计 U7），此处只定形态。
    FailedCheck {
        /// 失败的证据。
        note: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_seven_packages() {
        assert_eq!(PACKAGES.len(), 7);
        let ids: Vec<&str> = PACKAGES.iter().map(|p| p.id).collect();
        for want in [
            "tts-mimo",
            "lib-image",
            "lib-video",
            "lib-music",
            "gen-flux3-klein",
            "gen-wan3",
            "gen-lyria3-pro",
        ] {
            assert!(ids.contains(&want), "注册表缺 {want}：{ids:?}");
        }
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "包 id 须唯一、不复用：{ids:?}");
    }

    #[test]
    fn package_for_kind_maps() {
        assert_eq!(package_for_kind("tts").unwrap().id, "tts-mimo");
        // 同一 kind 有库包与生成槽位时，库包在前、先命中（库优先，原则②）。
        assert_eq!(package_for_kind("image").unwrap().id, "lib-image");
        assert_eq!(package_for_kind("video").unwrap().id, "lib-video");
        assert_eq!(package_for_kind("music").unwrap().id, "lib-music");
        assert_eq!(package_for_kind("bgm").unwrap().id, "lib-music");
        assert_eq!(package_for_kind("soundtrack").unwrap().id, "lib-music");
        assert_eq!(package_for_kind("chart"), None);
        assert_eq!(package_for_kind("hologram"), None);
        assert_eq!(package_for_kind(""), None);
    }

    #[test]
    fn reserved_packages_have_no_callable_entry() {
        // reserved 包只有接入点记录：状态是 Reserved、成本公式存在、密钥只声明名字；
        // 且按 kind 分发永远到不了它们（库包在前），即没有任何调用入口能走到 reserved 包。
        for p in PACKAGES
            .iter()
            .filter(|p| p.status == PackageStatus::Reserved)
        {
            assert_eq!(p.status, PackageStatus::Reserved, "{}", p.id);
            assert!(p.cost_formula.is_some(), "{} 缺成本公式", p.id);
            assert_eq!(p.key_env, Some("OPENROUTER_API_KEY"), "{}", p.id);
            assert_eq!(p.lock_mode, LockMode::Output, "{}", p.id);
            let routed = package_for_kind(p.kinds[0]).unwrap();
            assert_ne!(
                routed.id, p.id,
                "{} 不应成为 kind {} 的分发目标",
                p.id, p.kinds[0]
            );
        }
        // 三个 reserved 包都在注册表里（D14 的四项缺一不可，见各条目注释）。
        assert_eq!(
            PACKAGES
                .iter()
                .filter(|p| p.status == PackageStatus::Reserved)
                .count(),
            3
        );
    }

    #[test]
    fn fingerprint_is_stable_and_sensitive() {
        let a = fingerprint(
            "tts",
            "你好",
            "茉莉\n4607182418800017408",
            "mimo-v2.5-tts",
            None,
        );
        let b = fingerprint(
            "tts",
            "你好",
            "茉莉\n4607182418800017408",
            "mimo-v2.5-tts",
            None,
        );
        assert_eq!(a, b);
        assert!(a.starts_with("mimo-v2.5-tts:"), "{a}");
        assert_eq!(a.len(), "mimo-v2.5-tts:".len() + 16);
        assert!(a["mimo-v2.5-tts:".len()..]
            .chars()
            .all(|c| c.is_ascii_hexdigit()));
        // 五项任一变，指纹必变（D5）。
        assert_ne!(
            a,
            fingerprint(
                "image",
                "你好",
                "茉莉\n4607182418800017408",
                "mimo-v2.5-tts",
                None
            )
        );
        assert_ne!(
            a,
            fingerprint(
                "tts",
                "你好吗",
                "茉莉\n4607182418800017408",
                "mimo-v2.5-tts",
                None
            )
        );
        assert_ne!(
            a,
            fingerprint(
                "tts",
                "你好",
                "小吴\n4607182418800017408",
                "mimo-v2.5-tts",
                None
            )
        );
        assert_ne!(
            a,
            fingerprint(
                "tts",
                "你好",
                "茉莉\n4607182418800017408",
                "other-model",
                None
            )
        );
        // 种子缺席与出现是两种指纹（种子当且仅当包接受时出现，D5）。
        assert_ne!(
            a,
            fingerprint(
                "tts",
                "你好",
                "茉莉\n4607182418800017408",
                "mimo-v2.5-tts",
                Some("42")
            )
        );
        let s1 = fingerprint(
            "image",
            "废弃的工厂",
            "framing=远景",
            "lib-image",
            Some("7"),
        );
        let s2 = fingerprint(
            "image",
            "废弃的工厂",
            "framing=远景",
            "lib-image",
            Some("7"),
        );
        assert_eq!(s1, s2);
        assert_ne!(
            s1,
            fingerprint(
                "image",
                "废弃的工厂",
                "framing=远景",
                "lib-image",
                Some("8")
            )
        );
    }

    #[test]
    fn placeholder_fields_are_complete() {
        let ph = Placeholder {
            id: "gen:img.S2.1".to_string(),
            kind: "image".to_string(),
            state: PlaceholderState::LibraryMiss,
            spec_summary: "废弃的工厂，远景".to_string(),
            package: "lib-image".to_string(),
            progress: Some((1, 1)),
            est_cost: zero_cost(),
            reason: "库里没有匹配的图片：top-5 里没有可用的，2 条被授权过滤拦下".to_string(),
            created_by: "human".to_string(),
            fallback: "继续剪辑其他部分".to_string(),
        };
        let v = serde_json::to_value(&ph).unwrap();
        for key in [
            "id",
            "kind",
            "state",
            "spec_summary",
            "package",
            "progress",
            "est_cost",
            "reason",
            "created_by",
            "fallback",
        ] {
            assert!(v.get(key).is_some(), "占位卡缺字段 {key}：{v}");
        }
        assert_eq!(v["state"], "library_miss");
        assert_eq!(v["progress"], serde_json::json!([1, 1]));
        assert_eq!(v["est_cost"]["amount"], 0.0);
        // 三种状态都能序列化（脚本视图与时间线视图共用同一份数据）。
        for state in [
            PlaceholderState::Generating,
            PlaceholderState::LibraryMiss,
            PlaceholderState::StaleRef,
        ] {
            let mut p = ph.clone();
            p.state = state;
            assert!(serde_json::to_value(&p).is_ok());
        }
    }

    #[test]
    fn zero_cost_values() {
        let c = zero_cost();
        assert_eq!(c.amount, Some(0.0));
        assert_eq!(c.currency, "USD");
        assert_eq!(c.formula, "库内命中零 token、零费用");
        assert_eq!(c.confidence, CostConfidence::Exact);
        assert!(c.executable);
    }

    #[test]
    fn lock_record_serializes_in_field_order() {
        let rec = LockRecord {
            provider: "lib-image".to_string(),
            model: "openrouter/qwen/qwen3-embedding-8b".to_string(),
            fingerprint: "lib-image:0123456789abcdef".to_string(),
            kind: "image".to_string(),
            slot: "S2.b1.visual[1]".to_string(),
            entry_ref: Some("shot:B.12".to_string()),
            created_by: "human".to_string(),
            entry_hash: "0123456789abcdef".to_string(),
            src_hash: Some("deadbeefdeadbeef".to_string()),
            src_in: None,
            src_out: None,
            library_version: "fedcba9876543210".to_string(),
            pick: 1,
            provenance: ProvenanceSnapshot {
                source_url: "https://pixabay.com/photos/factory".to_string(),
                source_platform: "pixabay".to_string(),
                author: "Someone".to_string(),
                license: "pixabay".to_string(),
                license_url: "https://pixabay.com/service/license/".to_string(),
                attribution: String::new(),
                risk: "clean".to_string(),
                fetched_at: "2026-12-02T00:00:00+08:00".to_string(),
                content_id: None,
            },
            check: LockCheck {
                kind: "image".to_string(),
                verdict: "pass".to_string(),
                note: "总分 1000‰，阈值 300‰".to_string(),
                threshold_permille: Some(300),
                total_permille: Some(1000),
                ..LockCheck::default()
            },
        };
        let text = serde_json::to_string(&rec).unwrap();
        // 字段顺序即 struct 声明顺序（provider、model、fingerprint、kind、slot、
        // entry_ref、created_by、entry_hash、src_hash、library_version、pick、
        // provenance、check；src_in/src_out 为 None 时不序列化）。
        let order = [
            "\"provider\"",
            "\"model\"",
            "\"fingerprint\"",
            "\"kind\"",
            "\"slot\"",
            "\"entry_ref\"",
            "\"created_by\"",
            "\"entry_hash\"",
            "\"src_hash\"",
            "\"library_version\"",
            "\"pick\"",
            "\"provenance\"",
            "\"check\"",
        ];
        let mut pos = 0;
        for key in order {
            let i = text[pos..]
                .find(key)
                .unwrap_or_else(|| panic!("锁记录缺字段 {key}：{text}"));
            pos += i + key.len();
        }
        // output 模式的 entry_ref 为 None 时不序列化（不留空字段）。
        let rec2 = LockRecord {
            entry_ref: None,
            ..rec
        };
        let text2 = serde_json::to_string(&rec2).unwrap();
        assert!(!text2.contains("entry_ref"), "{text2}");
    }

    #[test]
    fn check_outcome_variants() {
        let cases = [
            CheckOutcome::Pass,
            CheckOutcome::Warn {
                note: "相似度 0.85，低于 0.9".to_string(),
            },
            CheckOutcome::Incomplete {
                note: "反向检查未完成".to_string(),
            },
            CheckOutcome::FailedCheck {
                note: "产出与源描述完全无关".to_string(),
            },
        ];
        for c in &cases {
            assert!(serde_json::to_value(c).is_ok());
        }
        assert!(matches!(cases[0], CheckOutcome::Pass));
        assert!(matches!(cases[1], CheckOutcome::Warn { .. }));
        assert!(matches!(cases[2], CheckOutcome::Incomplete { .. }));
        assert!(matches!(cases[3], CheckOutcome::FailedCheck { .. }));
    }
}

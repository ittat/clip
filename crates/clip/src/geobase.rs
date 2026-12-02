//! geo-base 确定型生成插件的接缝（C-M3 §9，分枝 B：只写接口形态，
//! 不决定接不接、不实现插件本身、不调用）。
//!
//! 本模块只放 D76–D79 的 trait/类型定义：纯渲染函数签名 + 版本号 +
//! `cache_key` 规则。插件本身（geo-base 基座的渲染实现）不在本模块、
//! 不在本仓库的本次改动里——接不接等用户定（U1），确认前一律按分支 B
//! 写代码（D18）：chart kind 直接按 D82 文案拒绝，不产生任何产物文件与缓存。
//!
//! 接口要点（D76/D77/D78/D79）:
//! - 输入 `{spec, style_pack, plugin_version}`：没有随机种子、没有时钟、
//!   没有网络——确定型生成不需要种子；
//! - 输出 `{artifact, cache_key, rendered_data, plugin_version}`：
//!   `rendered_data` 是 D74 要求的数据回执（插件实际画了什么数），
//!   比对是 spec 与回执的逐项等值；
//! - 确定性：同一输入 → 同一字节的产物；插件不得读时钟、不得用随机数、
//!   不得调网络；版本号写进缓存键，插件升级后旧缓存不悄悄复用；
//! - 风格与内容分离：`spec` 只写内容与数据，风格只由 `style_pack` 传入，
//!   插件不得为迁就风格改数据；同一 `spec` 换 `style_pack` 只换
//!   `cache_key` 与产物，不改 `rendered_data`；
//! - 产出落在管线“生成”步（命中缓存就复用），锁定步只存源描述，
//!   入库步把产物当可丢弃缓存登记；
//! - 缓存失效只认三样东西：`spec`、`style_pack`、`plugin_version`
//!   任一变了，缓存失效重算；其余任何东西都不影响缓存。

#![allow(dead_code)]

use std::collections::BTreeMap;

/// 插件接口的版本号（接口形态本身的版本，与插件实现版本区分开；
/// 接口改了，版本号升）。
pub const PLUGIN_INTERFACE_VERSION: u32 = 1;

/// 渲染产物：文件路径或字节（D76：`artifact` 是渲染产物，文件路径或字节）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Artifact {
    /// 渲染产物的文件路径（工程内相对路径，如 `build/chart-….png`）。
    Path(String),
    /// 渲染产物的字节（小产物可直接带字节；大产物走路径）。
    Bytes(Vec<u8>),
}

/// 插件渲染的输入（D76）：源描述 + 风格包引用 + 插件版本号。
/// 输入里没有随机种子——确定型生成不需要种子；没有时钟、没有网络。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderInput {
    /// 源描述（含 chart kind、数据表、标题/标签）；只写内容与数据，
    /// 不写风格（D77：风格归风格包、数据归 spec，各只有一个主人）。
    pub spec: BTreeMap<String, String>,
    /// 风格包引用（如 `@theme`）；配色、字体、字号、布局只由它传入。
    pub style_pack: String,
    /// 插件版本号（调用方要求的版本；实际渲染的版本见输出的同名字段）。
    pub plugin_version: String,
}

/// 插件渲染的输出（D76）：产物 + 缓存键 + 数据回执 + 实际渲染的插件版本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderOutput {
    /// 渲染产物（文件路径或字节）。
    pub artifact: Artifact,
    /// 缓存键：输入的哈希（见 [`cache_key`] 的规则）。
    pub cache_key: String,
    /// 数据回执：插件实际画了什么数（D74：比对是 spec 与回执的逐项等值；
    /// 不一致时拒绝入库，不静默接受）。
    pub rendered_data: BTreeMap<String, String>,
    /// 实际渲染的插件版本（与输入要求的版本一致时才可复用缓存）。
    pub plugin_version: String,
}

/// 插件调用失败的原因（接口形态的一部分：渲染是确定性程序，失败要说清，
/// 不静默接受——与 D74“不一致就报错，不猜哪边对”同款）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GeobaseError {
    /// spec 不合法（如数据缺项、标签缺失）：写清缺什么。
    InvalidSpec(String),
    /// 插件版本不匹配（要求的版本与实际可用的版本不一致）。
    VersionMismatch { wanted: String, available: String },
    /// 渲染失败（写清原因，不编一个假产物顶上去）。
    RenderFailed(String),
}

/// geo-base 确定型生成插件（D76）：一个纯渲染函数 + 版本号。
///
/// 实现方（若用户确认接入）须保证：
/// - 同一输入 → 同一字节的产物（确定性，原则⑦）；
/// - 不读时钟、不用随机数、不调网络（接口里不留模型自由发挥的口子，原则④）；
/// - `rendered_data` 必须与输入 `spec` 的数据逐项对应（D74），
///   风格变化不改 `rendered_data`（D77）。
pub trait GeobasePlugin {
    /// 纯渲染：输入 spec + 风格包 + 插件版本 → 产物 + 缓存键 + 数据回执。
    fn render(&self, input: &RenderInput) -> Result<RenderOutput, GeobaseError>;
    /// 插件实现的版本号（如 `"0.8.0"`）；写进缓存键（D79）。
    fn version(&self) -> &str;
}

/// FNV-1a 64（确定性哈希，不依赖 Rust 版本；与 `core_collab::generate`
/// 的指纹同款算法、不同混合顺序——缓存键是插件接口自己的规则，
/// 不与生成指纹混用）。
fn fnv_mix(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// 缓存键规则（D79）的可执行形态：键只认三样东西——`spec`、`style_pack`、
/// `plugin_version`；任一变了，键就变、缓存失效重算；其余任何东西
///（包括上次产物的字节、调用时间）都不影响缓存。
///
/// 键格式：`"geobase:{h:016x}"`。`spec` 按 BTreeMap 的键序逐项混入
///（同一 spec 只有一种写法，原则⑦）。
pub fn cache_key(
    spec: &BTreeMap<String, String>,
    style_pack: &str,
    plugin_version: &str,
) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (k, v) in spec {
        h = fnv_mix(h, k.as_bytes());
        h = fnv_mix(h, b"=");
        h = fnv_mix(h, v.as_bytes());
        h = fnv_mix(h, b"\n");
    }
    h = fnv_mix(h, b"\n");
    h = fnv_mix(h, style_pack.as_bytes());
    h = fnv_mix(h, b"\n");
    h = fnv_mix(h, plugin_version.as_bytes());
    format!("geobase:{h:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_key_is_deterministic_and_covers_inputs() {
        // 同一输入 → 同一键（D76 的确定性要求；分支 A 的
        // `geobase_cache_key_covers_inputs` 在分支 B 不验，这里只钉
        // 接口规则本身：键由且仅由三样输入决定）。
        let spec: BTreeMap<String, String> = [
            ("kind".to_string(), "chart".to_string()),
            ("2024.人口".to_string(), "14.1".to_string()),
        ]
        .into_iter()
        .collect();
        let a = cache_key(&spec, "@theme", "0.8.0");
        let b = cache_key(&spec, "@theme", "0.8.0");
        assert_eq!(a, b);
        assert!(a.starts_with("geobase:"), "{a}");
        assert_eq!(a.len(), "geobase:".len() + 16);
        // 三样任一变，键必变（D79：失效只认这三样）。
        let mut spec2 = spec.clone();
        spec2.insert("2024.人口".to_string(), "14.2".to_string());
        assert_ne!(a, cache_key(&spec2, "@theme", "0.8.0"));
        assert_ne!(a, cache_key(&spec, "@other", "0.8.0"));
        assert_ne!(a, cache_key(&spec, "@theme", "0.9.0"));
        // spec 的键顺序不影响键（BTreeMap 已排过序；同一事实只有一种写法）。
        let spec3: BTreeMap<String, String> = [
            ("2024.人口".to_string(), "14.1".to_string()),
            ("kind".to_string(), "chart".to_string()),
        ]
        .into_iter()
        .collect();
        assert_eq!(a, cache_key(&spec3, "@theme", "0.8.0"));
    }

    #[test]
    fn plugin_interface_types_compile() {
        // 接口形态自洽：输入无种子字段、输出有数据回执与版本号字段。
        let input = RenderInput {
            spec: BTreeMap::new(),
            style_pack: "@theme".to_string(),
            plugin_version: "0.8.0".to_string(),
        };
        let out = RenderOutput {
            artifact: Artifact::Path("build/chart.png".to_string()),
            cache_key: cache_key(&input.spec, &input.style_pack, &input.plugin_version),
            rendered_data: BTreeMap::new(),
            plugin_version: "0.8.0".to_string(),
        };
        assert_eq!(out.plugin_version, input.plugin_version);
        assert_eq!(PLUGIN_INTERFACE_VERSION, 1);
        let _ = GeobaseError::InvalidSpec("缺数据".to_string());
    }
}

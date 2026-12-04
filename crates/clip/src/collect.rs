//! 素材收集（C-M3 §7.3，D48–D53、D57）：`clip collect`。
//!
//! 统一形态（D48）：收集器只产两样东西——文件 + `provenance` sidecar
//!（JSON，8 字段 + 可选 `content_id`/`tags`），不直接写 `media/index.yaml`；
//! `run_ingest` 是来源事实唯一的落盘入口（视频/音频走它；图片见 U3 过渡口径）。
//!
//! Sidecar 约定（U14 定夺）：
//! - 文件名：`<下载文件>.provenance.json`，与下载文件同目录；
//! - 暂存（staging）：`std::env::temp_dir()/clip-collect-<pid>/`，每次 `collect`
//!   运行建一个，成功入库后删除，失败时留着供人检查（路径打印在输出里）；
//! - `run_ingest` 入库时读输入文件旁边的同名 sidecar（见 `ingest::read_sidecar`
//!   的实现约定），`risk` 按 D31 映射重算，不信任 sidecar 手写的 risk；
//! - 图片（U3）：静帧不进 `media/index.yaml` 的 shots 表（另建 `media/images.yaml`，
//!   待 C 路落地）。图片收集把文件落到 `media/<平台>/`，provenance 行经
//!   `merge_provenance` 进入索引的 provenance 表（shots 表不动），sidecar JSON
//!   随文件保存在同一目录备查。
//!
//! 四路（D49–D53）：
//! - 用户上传：零改动，走现有 `clip ingest`（D49），不在本文件；
//! - AI 搜索→下载：yt-dlp（X / YouTube 帖子链接）或 curl（直链）；搜索本身不在
//!   CLI 里做——低频场景走 `browser.search` 人工给链接（D50）。DRM 内容不碰
//!   （yt-dlp 失败即该条失败，不写半条 provenance）；判不了授权的默认
//!   `risk=unknown`；下载先到暂存，`probe` 能读出媒体流才进 ingest；
//! - Pixabay：同一免费 key 走官方 API（图片 `/api/`、视频 `/api/videos/`），
//!   key 只从环境变量 `PIXABAY_API_KEY` 读（D42：绝不进索引、不进日志）；
//!   视频竖屏靠返回宽高后过滤（`height > width`）；下载直链 24 小时过期，
//!   必须立即存到暂存再入库；图片标准 key 最高 1280px 的限制如实记录、不绕过；
//!   音乐走非官方 API（见 `pixabay_music_search_url`，公开共享 key 从环境变量
//!   `PIXABAY_MUSIC_API_KEY` 读），停服时退路是官网手动下载再走上传口径入库
//!   （D52：退路只写进文档/帮助文本，不另写代码）；
//! - Openverse 图片：CC0 直筛、无 key、署名串照抄进 `attribution`；匿名限速
//!   超限即停、记 warning，不自动重试（D53）。
//!
//! 密钥口径（D42）：任何密钥只从环境变量读，只出现在 curl 参数里，不打印、
//! 不进索引、不进日志。测试一律不跑真实网络（见本文件 `#[cfg(test)]`：
//! 只测解析与过滤逻辑，用本地文件/假 HTTP 响应）。
//!
//! 原则（设计 §1）：④ 映射、过滤、校验全是确定函数；⑤ 来源事实只有一个主人
//!（`run_ingest` 落盘，`provenance` 表）；⑦ 超限即停、不重试风暴，失败说清
//! 原因；⑧ 判不了的记 unknown、默认不可见，风险摆出来由人决定。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use crate::ingest::index::{merge_provenance, Provenance};
use crate::ingest::segments::probe;
use crate::ingest::{run_ingest, IngestOptions};

/// Pixabay 官方 API 根地址。
pub const PIXABAY_API_BASE: &str = "https://pixabay.com/api";
/// Pixabay 音乐非官方 API 根地址（第三方，见设计 §7.3.3；公开共享 key）。
pub const PIXABAY_MUSIC_API_BASE: &str =
    "https://92g9yktme1.execute-api.us-east-1.amazonaws.com/prod";
/// Openverse API 根地址（无 key）。
pub const OPENVERSE_API_BASE: &str = "https://api.openverse.org/v1";
/// 单次 curl 超时秒数（与 `emb.rs` 的 240 秒同量级）。
const CURL_MAX_TIME_SECS: u64 = 120;
// Pixabay 官方 API 速率：100 次/分钟；Openverse 匿名：20 次/分钟、200 次/天。

/// 一条收集到的素材（下载前）：文件直链 + 待写的 provenance 行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectedItem {
    /// 下载直链（Pixabay 24 小时过期直链只作一次性下载输入，不存盘，D42）。
    pub download_url: String,
    /// 原始页面链接（存进 `source_url`）。
    pub page_url: String,
    /// 待写进 provenance 行的字段（`risk` 由落盘时按 D31 重算，这里只填初值）。
    pub provenance: Provenance,
    /// 建议文件名（不含目录）；入库时仍按 `run_ingest` 的同名规则处理。
    pub file_name: String,
}

/// Pixabay 图片/视频搜索 URL（纯函数，方便单测）：`kind` 为 `image` 或 `video`。
/// 图片标准 key 最高 1280px（D51：如实记录、不绕过）。
pub fn pixabay_search_url(kind: &str, query: &str, per_page: u32) -> String {
    let path = if kind == "video" { "/videos/" } else { "/" };
    // key 只作占位：真实调用时由 `pixabay_get` 从环境变量读 key 拼上，
    // URL 本身不进日志（D42）。
    format!(
        "{PIXABAY_API_BASE}{path}?key={{KEY}}&q={}&per_page={}&safesearch=true",
        url_encode(query),
        per_page.min(200)
    )
}

/// Pixabay 音乐非官方 API 搜索 URL（纯函数）：`duration` 只认
/// `0-30` / `30-120` / `120-240` / `240-480` 四档，其余按 API 缺省处理。
pub fn pixabay_music_search_url(query: &str, genre: &str, mood: &str, duration: &str) -> String {
    let mut url = format!("{PIXABAY_MUSIC_API_BASE}/v1/search?q={}", url_encode(query));
    if !genre.is_empty() {
        url.push_str(&format!("&genre={}", url_encode(genre)));
    }
    if !mood.is_empty() {
        url.push_str(&format!("&mood={}", url_encode(mood)));
    }
    if matches!(duration, "0-30" | "30-120" | "120-240" | "240-480") {
        url.push_str(&format!("&duration={duration}"));
    }
    url
}

/// Openverse 图片搜索 URL（纯函数）：CC0 直筛（D53），无 key。
pub fn openverse_search_url(query: &str, page_size: u32) -> String {
    format!(
        "{OPENVERSE_API_BASE}/images/?q={}&license=cc0&page_size={}",
        url_encode(query),
        page_size.min(50)
    )
}

/// 最小 URL 编码：只编空格与 `&`/`=`/`?`/`#`/`%` 等查询串危险字符，
/// 其余原样（中文查询词保持可读，确定函数）。
pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b' ' => out.push_str("%20"),
            b'%' => out.push_str("%25"),
            b'&' => out.push_str("%26"),
            b'=' => out.push_str("%3D"),
            b'?' => out.push_str("%3F"),
            b'#' => out.push_str("%23"),
            b'+' => out.push_str("%2B"),
            _ => out.push(b as char),
        }
    }
    out
}

fn get_str(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

fn get_u32(v: &Value, key: &str) -> u32 {
    v.get(key).and_then(|x| x.as_u64()).unwrap_or(0) as u32
}

/// Pixabay 图片搜索响应 → 候选条目（纯函数，不调网络）。
/// 取 `webformatURL`（标准 key 最高 1280px，D51）；`pageURL` 存 `source_url`。
pub fn parse_pixabay_images(body: &str) -> Result<Vec<CollectedItem>, String> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| format!("Pixabay 图片响应解析失败：{e}"))?;
    let hits = v
        .get("hits")
        .and_then(|h| h.as_array())
        .ok_or_else(|| "Pixabay 图片响应里没有 hits 数组".to_string())?;
    let mut out = Vec::new();
    for h in hits {
        let url = get_str(h, "webformatURL");
        if url.is_empty() {
            continue;
        }
        let tags = get_str(h, "tags");
        let first_tag = tags.split(',').next().unwrap_or("pixabay").trim();
        let file_name = format!(
            "pixabay-{}.{}",
            get_u32(h, "id"),
            url.rsplit('.').next().unwrap_or("jpg")
        );
        out.push(CollectedItem {
            download_url: url,
            page_url: get_str(h, "pageURL"),
            provenance: Provenance {
                source_url: get_str(h, "pageURL"),
                source_platform: "pixabay".to_string(),
                author: get_str(h, "user"),
                license: "pixabay".to_string(),
                license_url: "https://pixabay.com/service/license/".to_string(),
                attribution: String::new(),
                risk: "clean".to_string(),
                fetched_at: String::new(),
                content_id: None,
                tags: vec![first_tag.to_string()],
            },
            file_name,
        });
    }
    Ok(out)
}

/// Pixabay 视频搜索响应 → 候选条目（纯函数，不调网络）。
/// 竖屏过滤（D51）：只留 `height > width` 的文件；一条命中取第一个竖屏文件。
/// `videos` 数组里每项是 `{large, medium, small, tiny}`，各带 `url/width/height`。
pub fn parse_pixabay_videos(body: &str) -> Result<Vec<CollectedItem>, String> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| format!("Pixabay 视频响应解析失败：{e}"))?;
    let hits = v
        .get("hits")
        .and_then(|h| h.as_array())
        .ok_or_else(|| "Pixabay 视频响应里没有 hits 数组".to_string())?;
    let mut out = Vec::new();
    for h in hits {
        let videos = h.get("videos").and_then(|x| x.as_object());
        let Some(videos) = videos else { continue };
        // 按画质从高到低找第一个竖屏文件。
        let mut picked: Option<(String, u32, u32)> = None;
        for key in ["large", "medium", "small", "tiny"] {
            let Some(f) = videos.get(key) else { continue };
            let (w, ht) = (get_u32(f, "width"), get_u32(f, "height"));
            if ht > w && w > 0 {
                picked = Some((get_str(f, "url"), w, ht));
                break;
            }
        }
        let Some((url, _, _)) = picked else { continue };
        if url.is_empty() {
            continue;
        }
        let tags = get_str(h, "tags");
        let first_tag = tags.split(',').next().unwrap_or("pixabay").trim();
        out.push(CollectedItem {
            download_url: url,
            page_url: get_str(h, "pageURL"),
            provenance: Provenance {
                source_url: get_str(h, "pageURL"),
                source_platform: "pixabay".to_string(),
                author: get_str(h, "user"),
                license: "pixabay".to_string(),
                license_url: "https://pixabay.com/service/license/".to_string(),
                attribution: String::new(),
                risk: "clean".to_string(),
                fetched_at: String::new(),
                content_id: None,
                tags: vec![first_tag.to_string()],
            },
            file_name: format!("pixabay-{}.mp4", get_u32(h, "id")),
        });
    }
    Ok(out)
}

/// Pixabay 音乐非官方 API 搜索响应 → 候选条目（纯函数，不调网络）。
/// 行结构按该 API 的 README：`results`（或 `tracks`）数组，每行含
/// `audio_url`、`page_url`/`url`、`title`、`username`、`duration`、`tags`。
/// 响应形状未经 live 核对（测试不跑真实网络），首跑 live 时须先核对字段——
/// 字段对不上时本函数返回空列表并记 warning，不编数据。
pub fn parse_pixabay_music(body: &str) -> Result<Vec<CollectedItem>, String> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| format!("Pixabay 音乐响应解析失败：{e}"))?;
    let rows: Vec<&Value> = match v.get("results").and_then(|r| r.as_array()) {
        Some(a) => a.iter().collect(),
        None => match v.get("tracks").and_then(|r| r.as_array()) {
            Some(a) => a.iter().collect(),
            None => {
                if let Some(a) = v.as_array() {
                    a.iter().collect()
                } else {
                    return Err("Pixabay 音乐响应里没有 results/tracks 数组".to_string());
                }
            }
        },
    };
    let mut out = Vec::new();
    for r in rows {
        let url = get_str(r, "audio_url");
        if url.is_empty() {
            continue;
        }
        let tags: Vec<String> = r
            .get("tags")
            .and_then(|t| t.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_else(|| {
                let g = get_str(r, "genre");
                let m = get_str(r, "mood");
                [g, m].into_iter().filter(|s| !s.is_empty()).collect()
            });
        let page = get_str(r, "page_url");
        let page = if page.is_empty() {
            get_str(r, "url")
        } else {
            page
        };
        out.push(CollectedItem {
            download_url: url,
            page_url: page.clone(),
            provenance: Provenance {
                source_url: page,
                source_platform: "pixabay".to_string(),
                author: get_str(r, "username"),
                license: "pixabay".to_string(),
                license_url: "https://pixabay.com/service/license/".to_string(),
                attribution: String::new(),
                risk: "clean".to_string(),
                fetched_at: String::new(),
                content_id: None,
                tags,
            },
            file_name: format!("pixabay-{}.mp3", get_str(r, "id")),
        });
    }
    Ok(out)
}

/// Openverse 图片搜索响应 → 候选条目（纯函数，不调网络）。
/// 只收 `license == "cc0"` 的行（D53 直筛）；署名串照抄 API 返回的
/// `attribution`（CC0 本不强制署名，串留着备查）；直链取 `url`。
pub fn parse_openverse_images(body: &str) -> Result<Vec<CollectedItem>, String> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| format!("Openverse 图片响应解析失败：{e}"))?;
    let results = v
        .get("results")
        .and_then(|r| r.as_array())
        .ok_or_else(|| "Openverse 图片响应里没有 results 数组".to_string())?;
    let mut out = Vec::new();
    for r in results {
        if get_str(r, "license") != "cc0" {
            continue;
        }
        let url = get_str(r, "url");
        if url.is_empty() {
            continue;
        }
        let ext = url
            .rsplit('?')
            .next()
            .unwrap_or("")
            .rsplit('.')
            .next()
            .unwrap_or("jpg")
            .to_string();
        let ext = if ext.len() <= 4 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            ext
        } else {
            "jpg".to_string()
        };
        out.push(CollectedItem {
            download_url: url,
            page_url: get_str(r, "foreign_landing_url"),
            provenance: Provenance {
                source_url: get_str(r, "foreign_landing_url"),
                source_platform: "openverse".to_string(),
                author: get_str(r, "creator"),
                license: "cc0".to_string(),
                license_url: "https://creativecommons.org/publicdomain/zero/1.0/".to_string(),
                attribution: get_str(r, "attribution"),
                risk: "clean".to_string(),
                fetched_at: String::new(),
                content_id: None,
                tags: Vec::new(),
            },
            file_name: format!("openverse-{}.{}", get_str(r, "id"), ext),
        });
    }
    Ok(out)
}

/// 图片魔数嗅探（纯函数）：入库前校验下载到的是图片文件，不是错误页。
/// 支持 JPEG / PNG / GIF / WebP；未知返回 `None`。
pub fn sniff_image_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF] {
        Some("jpg")
    } else if bytes.len() >= 8 && bytes[..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
        Some("png")
    } else if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && bytes[..4] == *b"RIFF" && bytes[8..12] == *b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// curl GET（与 `emb.rs` 同款子进程形态）：返回 `(http 状态码, 正文)`。
/// 密钥只出现在参数里，不打印。429/5xx 由调用方决定停不停（不自动重试风暴）。
fn curl_get(url: &str, headers: &[String]) -> Result<(u16, String), String> {
    let mut args: Vec<String> = vec![
        "-sS".to_string(),
        "--max-time".to_string(),
        CURL_MAX_TIME_SECS.to_string(),
        "-w".to_string(),
        "\n%{http_code}".to_string(),
    ];
    for h in headers {
        args.push("-H".to_string());
        args.push(h.clone());
    }
    args.push(url.to_string());
    let output = Command::new("curl")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("调 curl 失败：{e}"))?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (body, code) = match text.rsplit_once('\n') {
        Some((b, c)) => (b.to_string(), c.trim().parse::<u16>().unwrap_or(0)),
        None => (text, 0),
    };
    if !output.status.success() && body.is_empty() {
        return Err(format!(
            "调 curl 失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok((code, body))
}

/// curl 下载到文件：直链 24 小时过期（D51），下载即存暂存，不存链接。
fn curl_download(url: &str, dest: &Path) -> Result<(), String> {
    let status = Command::new("curl")
        .args([
            "-sS",
            "-L",
            "--max-time",
            &CURL_MAX_TIME_SECS.to_string(),
            "-o",
            &dest.to_string_lossy(),
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("调 curl 下载失败：{e}"))?;
    if status.status.success() {
        Ok(())
    } else {
        Err(format!(
            "下载 {} 失败：{}",
            url,
            String::from_utf8_lossy(&status.stderr).trim()
        ))
    }
}

/// Pixabay 官方 API key：只从环境变量 `PIXABAY_API_KEY` 读（D42）。
fn pixabay_key() -> Result<String, String> {
    std::env::var("PIXABAY_API_KEY")
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "缺 PIXABAY_API_KEY（环境变量，Pixabay 免费 key）".to_string())
}

/// Pixabay 音乐非官方 API 的公开共享 key：只从环境变量读（D42）。
/// 该 key 是第三方 API 公开的共享 key（见其 README），仍不写进代码与索引。
fn pixabay_music_key() -> Result<String, String> {
    std::env::var("PIXABAY_MUSIC_API_KEY")
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "缺 PIXABAY_MUSIC_API_KEY（环境变量，非官方音乐 API 的公开共享 key）".to_string()
        })
}

/// 收集一次搜索的结果：调 API → 解析 → 逐条下载到暂存 → 写 sidecar。
/// 429/超限即停、记 warning，不自动重试（D51/D53）；单条下载失败跳过该条。
/// 返回 `(成功条目数, warnings)`；成功条目是 `(暂存文件, sidecar 路径)`。
fn collect_search_items(
    staging: &Path,
    items: Vec<CollectedItem>,
    limit: usize,
) -> (Vec<(PathBuf, PathBuf)>, Vec<String>) {
    let mut done = Vec::new();
    let mut warnings = Vec::new();
    for item in items.into_iter().take(limit) {
        let dest = staging.join(&item.file_name);
        if let Err(e) = curl_download(&item.download_url, &dest) {
            warnings.push(format!("下载 {} 失败（{e}），跳过该条", item.page_url));
            continue;
        }
        let mut prov = item.provenance.clone();
        prov.fetched_at = crate::ingest::now_iso8601();
        let sidecar = PathBuf::from(format!("{}.provenance.json", dest.display()));
        let sidecar_json = json!({
            "source_url": prov.source_url,
            "source_platform": prov.source_platform,
            "author": prov.author,
            "license": prov.license,
            "license_url": prov.license_url,
            "attribution": prov.attribution,
            "risk": prov.risk,
            "fetched_at": prov.fetched_at,
            "tags": prov.tags,
        });
        match std::fs::write(
            &sidecar,
            serde_json::to_string_pretty(&sidecar_json).unwrap(),
        ) {
            Ok(()) => done.push((dest, sidecar)),
            Err(e) => warnings.push(format!(
                "写 sidecar {} 失败（{e}），跳过该条",
                sidecar.display()
            )),
        }
    }
    (done, warnings)
}

/// 判断一条已下载文件是视频/音频还是图片（按扩展名 + 内容嗅探）：
/// 图片走 U3 过渡口径（落 `media/<平台>/` + provenance 行），其余走 `run_ingest`。
fn is_image_file(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ["jpg", "jpeg", "png", "gif", "webp"].contains(&ext.as_str()) {
        return true;
    }
    std::fs::read(path)
        .map(|b| sniff_image_kind(&b).is_some())
        .unwrap_or(false)
}

/// 落盘一批已下载文件：图片走 U3 过渡口径，视频/音频走 `run_ingest`。
/// 返回 `(入库成功数, warnings)`；`run_ingest` 的汇总 warnings 也并入。
fn land_downloads(
    dir: &Path,
    files: &[(PathBuf, PathBuf)],
    opts: &IngestOptions,
) -> (usize, Vec<String>) {
    let mut warnings = Vec::new();
    let mut landed = 0usize;
    let mut ingest_files: Vec<PathBuf> = Vec::new();
    for (file, sidecar) in files {
        if is_image_file(file) {
            // 图片（U3 过渡口径）：魔数校验 + 落 media/<平台>/ + provenance 行。
            let bytes = match std::fs::read(file) {
                Ok(b) => b,
                Err(e) => {
                    warnings.push(format!("读 {} 失败（{e}），跳过", file.display()));
                    continue;
                }
            };
            if sniff_image_kind(&bytes).is_none() {
                warnings.push(format!("{} 不是可识别的图片文件，跳过", file.display()));
                continue;
            }
            let prov: Provenance = match std::fs::read_to_string(sidecar)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            {
                Some(v) => Provenance {
                    source_url: v
                        .get("source_url")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    source_platform: v
                        .get("source_platform")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    author: v
                        .get("author")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    license: v
                        .get("license")
                        .and_then(|x| x.as_str())
                        .unwrap_or("unknown")
                        .to_string(),
                    license_url: v
                        .get("license_url")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    attribution: v
                        .get("attribution")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    risk: v
                        .get("risk")
                        .and_then(|x| x.as_str())
                        .unwrap_or("unknown")
                        .to_string(),
                    fetched_at: v
                        .get("fetched_at")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    content_id: v.get("content_id").and_then(|x| x.as_bool()),
                    tags: v
                        .get("tags")
                        .and_then(|x| x.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|t| t.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                },
                None => {
                    warnings.push(format!("{} 缺 sidecar，跳过", file.display()));
                    continue;
                }
            };
            let platform = if prov.source_platform.is_empty() {
                "unknown".to_string()
            } else {
                prov.source_platform.clone()
            };
            let target_dir = dir.join("media").join(&platform);
            if let Err(e) = std::fs::create_dir_all(&target_dir) {
                warnings.push(format!("创建 {} 失败（{e}），跳过", target_dir.display()));
                continue;
            }
            let name = file
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let target = target_dir.join(&name);
            if let Err(e) = std::fs::copy(file, &target) {
                warnings.push(format!("复制到 {} 失败（{e}），跳过", target.display()));
                continue;
            }
            // sidecar 随文件保存在同一目录备查（images.yaml 落地后由它读取）。
            let target_sidecar = target_dir.join(format!("{name}.provenance.json"));
            if let Err(e) = std::fs::copy(sidecar, &target_sidecar) {
                warnings.push(format!(
                    "复制 sidecar 到 {} 失败（{e}）",
                    target_sidecar.display()
                ));
            }
            let src_rel = format!("media/{platform}/{name}");
            match merge_provenance(dir, &src_rel, prov) {
                Ok(()) => landed += 1,
                Err(e) => warnings.push(format!("写 provenance 行失败（{e}）")),
            }
        } else {
            ingest_files.push(file.clone());
        }
    }
    if !ingest_files.is_empty() {
        match run_ingest(dir, &ingest_files, opts) {
            Ok(summary) => {
                landed += summary["shots"].as_u64().unwrap_or(0) as usize
                    + summary["music"].as_u64().unwrap_or(0) as usize;
                for w in summary["warnings"].as_array().into_iter().flatten() {
                    if let Some(w) = w.as_str() {
                        warnings.push(w.to_string());
                    }
                }
            }
            Err(e) => warnings.push(format!("入库失败：{e}")),
        }
    }
    (landed, warnings)
}

/// `clip collect` 的来源（D48–D53）。
#[derive(Clone, Debug)]
pub enum CollectSource {
    /// Pixabay：`kind` 为 image/video/music。
    Pixabay {
        query: String,
        kind: String,
        genre: String,
        mood: String,
        duration: String,
        limit: usize,
    },
    /// Openverse 图片：CC0 直筛。
    Openverse { query: String, limit: usize },
    /// 直接下载：给定直链（FxTwitter 的 `video.twimg.com` 直链、任意 mp4/mp3 直链）。
    /// 授权判不了时默认 `risk=unknown`（D50）。`page_url` 是原始页面/帖子链接
    ///（存进 `source_url`；直链本身不存进索引，D42）；缺省时为空串并记 warning。
    Direct {
        url: String,
        platform: String,
        page_url: String,
    },
    /// yt-dlp 下载：X 帖子链接或 YouTube watch 页（D50）。
    /// 授权判不了时默认 `risk=unknown`；DRM/地区限制导致 yt-dlp 失败即该条失败。
    YtDlp { url: String, platform: String },
}

/// `clip collect <工程> --from <来源> ...` 的执行入口。
/// 返回人类可读的汇总（成功数、warnings、暂存路径），失败时返回 Err。
/// 暂存（D111）：成功时删除，失败时保留、路径写进 Err 供人检查（检查完人手动删）；
/// 暂存目录后缀：进程 id + 毫秒时间戳（只在收集边界上读时钟，不进求解器状态，
/// 与 `ingest::now_iso8601` 同款 allow 口径）。
#[allow(clippy::disallowed_methods)]
fn staging_suffix() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{}-{ms}", std::process::id())
}

/// 暂存清理（D111）：成功删、失败留现场。失败原因已在 Err 里，暂存路径也写进
/// Err（检查完请手动删除暂存目录）。
pub fn run_collect(
    dir: &Path,
    source: &CollectSource,
    opts: &IngestOptions,
) -> Result<String, String> {
    let staging = std::env::temp_dir().join(format!("clip-collect-{}", staging_suffix()));
    std::fs::create_dir_all(&staging)
        .map_err(|e| format!("创建暂存 {} 失败：{e}", staging.display()))?;
    finish_collect(&staging, run_collect_inner(dir, source, opts, &staging))
}

/// 暂存收尾（D111 的可测部分）：Ok 时删暂存；Err 时留暂存、路径写进 Err。
fn finish_collect(staging: &Path, out: Result<String, String>) -> Result<String, String> {
    match out {
        Ok(s) => {
            std::fs::remove_dir_all(staging).ok();
            Ok(s)
        }
        Err(e) => Err(format!(
            "{e}（暂存保留在 {}，检查完请手动删除）",
            staging.display()
        )),
    }
}

fn run_collect_inner(
    dir: &Path,
    source: &CollectSource,
    opts: &IngestOptions,
    staging: &Path,
) -> Result<String, String> {
    let mut warnings: Vec<String> = Vec::new();
    let mut files: Vec<(PathBuf, PathBuf)> = Vec::new();
    match source {
        CollectSource::Pixabay {
            query,
            kind,
            genre,
            mood,
            duration,
            limit,
        } => {
            let (items, mut w) = pixabay_search(query, kind, genre, mood, duration)?;
            warnings.append(&mut w);
            let (done, mut w2) = collect_search_items(staging, items, *limit);
            warnings.append(&mut w2);
            files = done;
        }
        CollectSource::Openverse { query, limit } => {
            let (items, mut w) = openverse_search(query)?;
            warnings.append(&mut w);
            let (done, mut w2) = collect_search_items(staging, items, *limit);
            warnings.append(&mut w2);
            files = done;
        }
        CollectSource::Direct {
            url,
            platform,
            page_url,
        } => {
            let name = direct_file_name(url);
            let dest = staging.join(&name);
            curl_download(url, &dest)?;
            if page_url.is_empty() {
                warnings.push(
                    "直链下载未给原始页面链接（--page-url），source_url 记为空串，请在入库后补"
                        .to_string(),
                );
            }
            let (mut done, mut w) = land_one_direct(&dest, url, platform, page_url);
            warnings.append(&mut w);
            files.append(&mut done);
        }
        CollectSource::YtDlp { url, platform } => {
            let (mut done, mut w) = ytdlp_download(staging, url, platform)?;
            warnings.append(&mut w);
            files.append(&mut done);
        }
    }
    let (landed, mut w) = land_downloads(dir, &files, opts);
    warnings.append(&mut w);
    let mut out = format!("收集完成：入库 {landed} 个文件");
    if !warnings.is_empty() {
        out.push_str("\n警告：");
        for w in &warnings {
            out.push_str(&format!("\n- {w}"));
        }
    }
    Ok(out)
}

/// Pixabay 搜索（图片/视频走官方 API，音乐走非官方 API）。
/// 返回 `(候选条目, warnings)`；429/超限即停、记 warning，不重试（D51）。
fn pixabay_search(
    query: &str,
    kind: &str,
    genre: &str,
    mood: &str,
    duration: &str,
) -> Result<(Vec<CollectedItem>, Vec<String>), String> {
    let mut warnings = Vec::new();
    match kind {
        "music" => {
            let key = pixabay_music_key()?;
            let url = pixabay_music_search_url(query, genre, mood, duration);
            let (code, body) = curl_get(&url, &[format!("x-api-key: {key}")])?;
            if code == 429 {
                warnings.push("Pixabay 音乐 API 超限（429），停下不重试".to_string());
                return Ok((Vec::new(), warnings));
            }
            if !(200..300).contains(&code) {
                return Err(format!(
                    "Pixabay 音乐 API 返回 {code}：{}",
                    truncate(&body, 200)
                ));
            }
            let items = parse_pixabay_music(&body)?;
            if items.is_empty() {
                warnings.push(
                    "Pixabay 音乐搜索无结果（响应字段可能与预期不符，未编数据；见 collect.rs 的 parse 注释）"
                        .to_string(),
                );
            }
            Ok((items, warnings))
        }
        "image" | "video" => {
            let key = pixabay_key()?;
            let url = pixabay_search_url(kind, query, 20).replace("{KEY}", &key);
            let (code, body) = curl_get(&url, &[])?;
            if code == 429 {
                warnings.push("Pixabay API 超限（429），停下不重试".to_string());
                return Ok((Vec::new(), warnings));
            }
            if !(200..300).contains(&code) {
                return Err(format!("Pixabay API 返回 {code}：{}", truncate(&body, 200)));
            }
            let items = if kind == "video" {
                parse_pixabay_videos(&body)?
            } else {
                parse_pixabay_images(&body)?
            };
            Ok((items, warnings))
        }
        other => Err(format!(
            "Pixabay kind `{other}` 不合法，应为 image / video / music"
        )),
    }
}

/// Openverse 图片搜索（D53）：无 key；429 即停、记 warning，不重试。
fn openverse_search(query: &str) -> Result<(Vec<CollectedItem>, Vec<String>), String> {
    let url = openverse_search_url(query, 20);
    let (code, body) = curl_get(&url, &[])?;
    if code == 429 {
        return Ok((
            Vec::new(),
            vec!["Openverse 限速超限（429），停下不重试".to_string()],
        ));
    }
    if !(200..300).contains(&code) {
        return Err(format!(
            "Openverse API 返回 {code}：{}",
            truncate(&body, 200)
        ));
    }
    Ok((parse_openverse_images(&body)?, Vec::new()))
}

/// 直链文件名：取 URL 最后一段，去查询串；空时用 `download` + 扩展名推断。
fn direct_file_name(url: &str) -> String {
    // 注意：`rsplit('?')` 从右往左迭代，`.next()` 会先拿到查询串；
    // 问号前的部分须用 `split('?').next()` 取第一段。
    let base = url
        .split('?')
        .next()
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    if base.is_empty() || !base.contains('.') {
        "download.bin".to_string()
    } else {
        base
    }
}

/// 直链/yt-dlp 下载后的 sidecar：授权判不了默认 `risk=unknown`（D50）。
/// `source_url` 记原始页面/帖子链接（yt-dlp 入口传帖子链接，直链入口传
/// `--page-url`）；下载直链本身不存进索引（D42）。
fn land_one_direct(
    dest: &Path,
    url: &str,
    platform: &str,
    page_url: &str,
) -> (Vec<(PathBuf, PathBuf)>, Vec<String>) {
    let mut warnings = Vec::new();
    // probe 校验（D50）：读不出媒体流不进 ingest。
    match probe(dest) {
        Ok(p) => {
            if !p.has_video && !p.has_audio {
                warnings.push(format!("{url} 既无视频流又无音频流，跳过"));
                return (Vec::new(), warnings);
            }
        }
        Err(e) => {
            // 图片直链 probe 读不出流是预期的（ffprobe 不读图片时长），
            // 由 land_downloads 的图片分支再校验；其余文件这里先放行，
            // run_ingest 的 probe 会再判一次。
            let _ = e;
        }
    }
    let prov = Provenance {
        source_url: page_url.to_string(),
        source_platform: platform.to_string(),
        author: String::new(),
        license: "unknown".to_string(),
        license_url: String::new(),
        attribution: String::new(),
        risk: "unknown".to_string(),
        fetched_at: crate::ingest::now_iso8601(),
        content_id: None,
        tags: Vec::new(),
    };
    let sidecar = PathBuf::from(format!("{}.provenance.json", dest.display()));
    let sidecar_json = json!({
        "source_url": prov.source_url,
        "source_platform": prov.source_platform,
        "author": prov.author,
        "license": prov.license,
        "license_url": prov.license_url,
        "attribution": prov.attribution,
        "risk": prov.risk,
        "fetched_at": prov.fetched_at,
        "tags": prov.tags,
    });
    match std::fs::write(
        &sidecar,
        serde_json::to_string_pretty(&sidecar_json).unwrap(),
    ) {
        Ok(()) => (vec![(dest.to_path_buf(), sidecar)], warnings),
        Err(e) => {
            warnings.push(format!("写 sidecar 失败（{e}），跳过"));
            (Vec::new(), warnings)
        }
    }
}

/// yt-dlp 一次下载的结果：已下载的 (源文件, 目标文件) 对 + 警告行。
type DownloadedFiles = Vec<(PathBuf, PathBuf)>;
type YtDlpOutcome = (DownloadedFiles, Vec<String>);

/// yt-dlp 下载（D50）：`yt-dlp -o <暂存>/%(id)s.%(ext)s <url>`。
/// 未安装 yt-dlp 时报清楚；失败（DRM/地区限制/已删除）即该条失败，
/// 不写半条 provenance、不进库。授权判不了默认 `risk=unknown`。
fn ytdlp_download(staging: &Path, url: &str, platform: &str) -> Result<YtDlpOutcome, String> {
    let output = Command::new("yt-dlp")
        .args([
            "--no-playlist",
            "-o",
            &format!("{}/%(id)s.%(ext)s", staging.display()),
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "未安装 yt-dlp（请先安装 yt-dlp 再收集 X / YouTube 链接）".to_string()
            } else {
                format!("调 yt-dlp 失败：{e}")
            }
        })?;
    if !output.status.success() {
        return Err(format!(
            "yt-dlp 下载失败（DRM/地区限制/已删除都可能）：{}",
            truncate(&String::from_utf8_lossy(&output.stderr), 300)
        ));
    }
    // 暂存里新出现的文件即下载产物（yt-dlp 按 id 命名，确定性差但只作本次运行用）。
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    let mut entries: Vec<PathBuf> = std::fs::read_dir(staging)
        .map_err(|e| format!("读暂存 {} 失败：{e}", staging.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && !p.to_string_lossy().ends_with(".provenance.json"))
        .collect();
    entries.sort();
    for file in entries {
        // yt-dlp 的输入链接本身就是原始页面/帖子链接，记进 source_url。
        let (mut done, mut w) = land_one_direct(&file, url, platform, url);
        warnings.append(&mut w);
        out.append(&mut done);
    }
    if out.is_empty() {
        return Err("yt-dlp 退出成功但暂存里没有下载到的文件".to_string());
    }
    Ok((out, warnings))
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        s.chars().take(n).collect()
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixabay_urls_carry_kind_and_query() {
        let u = pixabay_search_url("video", "sea waves", 20);
        assert!(u.contains("/api/videos/?"), "{u}");
        assert!(u.contains("q=sea%20waves"), "{u}");
        let u = pixabay_search_url("image", "cat", 5);
        assert!(u.contains("/api/?"), "{u}");
        assert!(u.contains("per_page=5"), "{u}");
        let u = pixabay_music_search_url("calm", "ambient", "relaxing", "30-120");
        assert!(u.contains("/v1/search?q=calm"), "{u}");
        assert!(u.contains("genre=ambient"), "{u}");
        assert!(u.contains("duration=30-120"), "{u}");
        // 非法 duration 档不进 URL（API 缺省处理，不编一个假档）。
        let u = pixabay_music_search_url("calm", "", "", "10-20");
        assert!(!u.contains("duration="), "{u}");
        let u = openverse_search_url("sea", 20);
        assert!(u.contains("license=cc0"), "{u}");
    }

    #[test]
    fn parse_pixabay_images_picks_webformat_and_page_url() {
        let body = r#"{"total": 1, "hits": [
            {"id": 123, "pageURL": "https://pixabay.com/photos/sea-123/", "webformatURL": "https://cdn.pixabay.com/photo/sea_640.jpg", "user": "Someone", "tags": "sea, ocean, waves"}
        ]}"#;
        let items = parse_pixabay_images(body).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].download_url,
            "https://cdn.pixabay.com/photo/sea_640.jpg"
        );
        assert_eq!(items[0].page_url, "https://pixabay.com/photos/sea-123/");
        assert_eq!(items[0].provenance.source_platform, "pixabay");
        assert_eq!(items[0].provenance.license, "pixabay");
        assert_eq!(items[0].provenance.risk, "clean");
        assert_eq!(items[0].provenance.author, "Someone");
    }

    #[test]
    fn parse_pixabay_videos_keeps_only_vertical() {
        // large 横屏、medium 竖屏 → 取 medium；全横屏的命中整条跳过。
        let body = r#"{"total": 2, "hits": [
            {"id": 1, "pageURL": "https://pixabay.com/videos/a-1/", "user": "A", "tags": "sea", "videos": {
                "large": {"url": "https://cdn/large.mp4", "width": 1920, "height": 1080},
                "medium": {"url": "https://cdn/med.mp4", "width": 720, "height": 1280},
                "small": {"url": "https://cdn/small.mp4", "width": 480, "height": 854},
                "tiny": {"url": "https://cdn/tiny.mp4", "width": 240, "height": 426}}},
            {"id": 2, "pageURL": "https://pixabay.com/videos/b-2/", "user": "B", "tags": "city", "videos": {
                "large": {"url": "https://cdn/l2.mp4", "width": 1920, "height": 1080}}}
        ]}"#;
        let items = parse_pixabay_videos(body).unwrap();
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].download_url, "https://cdn/med.mp4");
        assert_eq!(items[0].file_name, "pixabay-1.mp4");
    }

    #[test]
    fn parse_pixabay_music_reads_rows() {
        let body = r#"{"results": [
            {"id": "t1", "title": "Calm Sea", "username": "Someone", "audio_url": "https://cdn.pixabay.com/audio/calm.mp3", "page_url": "https://pixabay.com/music/calm-1/", "genre": "ambient", "mood": "relaxing", "tags": ["calm", "piano"]}
        ]}"#;
        let items = parse_pixabay_music(body).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].download_url,
            "https://cdn.pixabay.com/audio/calm.mp3"
        );
        assert_eq!(
            items[0].provenance.tags,
            vec!["calm".to_string(), "piano".to_string()]
        );
        assert_eq!(items[0].provenance.risk, "clean");
    }

    #[test]
    fn parse_openverse_images_cc0_only_and_copies_attribution() {
        let body = r#"{"results": [
            {"id": "a1", "url": "https://live.staticflickr.com/a.jpg", "foreign_landing_url": "https://flickr.com/photos/x/1", "license": "cc0", "creator": "Someone", "attribution": "\"Sea\" by Someone is marked with CC0 1.0"},
            {"id": "a2", "url": "https://example.com/b.jpg", "foreign_landing_url": "https://example.com/b", "license": "cc-by", "creator": "Other", "attribution": "x"}
        ]}"#;
        let items = parse_openverse_images(body).unwrap();
        assert_eq!(items.len(), 1, "非 CC0 的行须筛掉：{items:?}");
        assert_eq!(items[0].provenance.license, "cc0");
        assert_eq!(items[0].provenance.risk, "clean");
        assert!(
            items[0].provenance.attribution.contains("CC0"),
            "署名串照抄"
        );
    }

    #[test]
    fn sniff_image_kind_recognizes_magic_bytes() {
        assert_eq!(sniff_image_kind(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(
            sniff_image_kind(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]),
            Some("png")
        );
        assert_eq!(sniff_image_kind(b"GIF89aXXXX"), Some("gif"));
        assert_eq!(
            sniff_image_kind(b"RIFF\x00\x00\x00\x00WEBPxxxx"),
            Some("webp")
        );
        assert_eq!(sniff_image_kind(b"not an image at all"), None);
        assert_eq!(sniff_image_kind(b""), None);
    }

    #[test]
    fn direct_file_name_strips_query() {
        assert_eq!(
            direct_file_name(
                "https://video.twimg.com/ext_tw_video/123/pu/vid/720x1280/abc.mp4?tag=12"
            ),
            "abc.mp4"
        );
        assert_eq!(direct_file_name("https://example.com/"), "download.bin");
    }

    #[test]
    fn finish_collect_deletes_staging_on_success_and_keeps_it_on_failure() {
        // D111：成功删暂存、失败留现场且 Err 里带路径。
        let staging =
            std::env::temp_dir().join(format!("clip-collect-test-finish-{}", std::process::id()));
        std::fs::create_dir_all(&staging).unwrap();
        let out = finish_collect(&staging, Ok("ok".to_string()));
        assert!(out.is_ok());
        assert!(!staging.exists(), "成功时暂存应删除");
        std::fs::create_dir_all(&staging).unwrap();
        let out = finish_collect(&staging, Err("下载失败".to_string()));
        let e = out.unwrap_err();
        assert!(e.contains("下载失败"), "{e}");
        assert!(e.contains("暂存保留在"), "{e}");
        assert!(e.contains(&staging.display().to_string()), "{e}");
        assert!(staging.exists(), "失败时暂存应保留供检查");
        std::fs::remove_dir_all(&staging).ok();
    }

    #[test]
    fn collect_search_items_skips_failed_downloads() {
        // 不跑真实网络：直链指向本地不存在的地址，下载失败 → 跳过、记 warning，
        // 不写半条 provenance、不进库。
        let staging =
            std::env::temp_dir().join(format!("clip-collect-test-a-{}", std::process::id()));
        std::fs::create_dir_all(&staging).unwrap();
        let items = vec![CollectedItem {
            download_url: "http://127.0.0.1:9/nope.mp4".to_string(),
            page_url: "https://example.com/page".to_string(),
            provenance: Provenance {
                source_platform: "pixabay".to_string(),
                license: "pixabay".to_string(),
                risk: "clean".to_string(),
                ..Default::default()
            },
            file_name: "nope.mp4".to_string(),
        }];
        let (done, warnings) = collect_search_items(&staging, items, 5);
        assert!(done.is_empty());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("跳过"), "{warnings:?}");
        std::fs::remove_dir_all(&staging).ok();
    }
}

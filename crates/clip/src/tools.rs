//! 读取命令：onboard · view · query · queue。都只读源文件；`queue sync` 只写 queue.yaml。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::ExitCode;

use core_collab::queue::{build, sync_text, QUEUE};
use core_collab::read::{inspect, onboard, query, view};
use core_model::Project;
use core_store::{list_history, load, write_edited};
use serde_json::{json, Map, Value};

use crate::ask::{close_question, list_questions};
use crate::change::{internal, print_value, reject_exit};
use crate::ingest::emb::{EmbProvider, EMB_DIM, EMB_MODEL_ID};
use crate::ingest::index::{read_existing, IndexShot, Provenance};
use crate::ingest::vectors::read_store;
use crate::recall::{recall, Candidate, Risk, Route, ShotView, Tier};
use crate::{read_src, EXIT_FORMAT, EXIT_INTERNAL};

pub fn onboard_cmd(dir: &Path, json_out: bool) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    let pending = match list_history(dir, "pending") {
        Ok(l) => l.len(),
        Err(e) => return internal(e),
    };
    match onboard(&src, pending) {
        Ok(t) => {
            print_value(&json!({ "text": t }), json_out, &t);
            ExitCode::SUCCESS
        }
        Err(r) => reject_exit(&r, json_out),
    }
}

pub fn view_cmd(dir: &Path, section: Option<&str>, max_chars: usize, json_out: bool) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    match view(&src, section, max_chars) {
        Ok(t) => {
            print_value(&json!({ "text": t }), json_out, &t);
            ExitCode::SUCCESS
        }
        Err(r) => reject_exit(&r, json_out),
    }
}

pub fn query_cmd(dir: &Path, slot: &str, n: usize, json_out: bool) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    let q = match query(&src, slot, n) {
        Ok(q) => q,
        Err(r) => return reject_exit(&r, json_out),
    };
    let mut h = format!(
        "{slot} 当前是 {}，候选：\n",
        q["current"].as_str().unwrap_or("?")
    );
    for c in q["candidates"].as_array().into_iter().flatten() {
        let reuse: Vec<&str> = c["reuse"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let reuse = if reuse.is_empty() {
            String::new()
        } else {
            format!("，重复用素材（{}）", reuse.join("；"))
        };
        let role = c["role"]
            .as_str()
            .map(|r| format!("，在工程里用作 {r}"))
            .unwrap_or_default();
        h.push_str(&format!(
            "  {}  {}，描述相同 {} 项{role}{reuse}\n    swap {slot} {}\n",
            c["shot"].as_str().unwrap_or("?"),
            c["fit"].as_str().unwrap_or("?"),
            c["similar"],
            c["shot"].as_str().unwrap_or("?")
        ));
    }
    print_value(&q, json_out, &h);
    ExitCode::SUCCESS
}

/// `IndexShot` → `ShotView`（纯函数，方便单测）：`blur` 取 `quality.blur`；
/// `words` 取 `IndexWord.text` 并按 `at_s` 排成时间顺序；
/// `used_in_project` 由调用方从工程已用集合算好传进来。
/// `risk` / `source_platform` / `attribution` 按 `shot.src` 查 provenance 表映射
///（D47）：`provenance` 为 `None`（该 `src` 缺行）时 `risk` 缺省 `Unknown`（D46）。
pub fn shot_view(
    shot: &IndexShot,
    used_in_project: bool,
    provenance: Option<&Provenance>,
) -> ShotView {
    let mut words: Vec<_> = shot.words.iter().collect();
    words.sort_by(|a, b| a.at_s.total_cmp(&b.at_s));
    ShotView {
        id: shot.id.clone(),
        src: shot.src.clone(),
        start_s: shot.start_s,
        end_s: shot.end_s,
        desc: shot.desc.clone(),
        words: words.into_iter().map(|w| w.text.clone()).collect(),
        authorized: shot.authorized,
        risk: provenance
            .map(|p| Risk::from_str(&p.risk).unwrap_or(Risk::Unknown))
            .unwrap_or(Risk::Unknown),
        source_platform: provenance
            .map(|p| p.source_platform.clone())
            .unwrap_or_default(),
        attribution: provenance
            .map(|p| p.attribution.clone())
            .unwrap_or_default(),
        blur: shot.quality.as_ref().map(|q| q.blur),
        used_in_project,
    }
}

/// 从已加载工程里收集全部已用镜头 id（各节拍 `visual` 的 `shot`）。
/// 纯函数：只读 beats 表（`read.rs` 的 `query` 收集 `uses` 的同款遍历，
/// 这里没有当前槽位要排除，全部节拍都算）。
pub fn used_shots(project: &Project) -> BTreeSet<String> {
    project
        .beats
        .values()
        .flat_map(|b| {
            b.visual
                .iter()
                .filter_map(|v| v.shot.as_ref().map(|s| s.as_str().to_string()))
        })
        .collect()
}

/// 工程已用镜头集合：工程读不进来（缺文件/格式错）时当全部未用，
/// 不让 `find` 失败（主流程是召回，L2 只是降级信息）。
fn used_from_dir(dir: &Path) -> BTreeSet<String> {
    match read_src(dir) {
        Ok(src) => match load(&src) {
            Ok(p) => used_shots(&p),
            Err(_) => BTreeSet::new(),
        },
        Err(_) => BTreeSet::new(),
    }
}

/// `clip find` 的输入：镜头视图 + 可用向量表 + 读盘时产生的警告。
#[derive(Debug)]
pub struct FindInputs {
    pub shots: BTreeMap<String, ShotView>,
    pub shot_vecs: BTreeMap<String, Vec<f32>>,
    pub warnings: Vec<String>,
}

/// 读 `media/index.yaml` 与 `media/vectors.bin`，映射成 `ShotView`。
/// 向量只认同模型同维度（`EMB_MODEL_ID` / `EMB_DIM`），否则当无向量处理
/// 并在警告里注明；`vectors.bin` 损坏报 Err，不静默当空库。
///
/// 风险过滤（C-M3 D32/D36/D47，接线位置：适配层，不进 `recall()` 签名）：
/// 默认（`include_unknown == false`）只留 `clean` / `attribution` 两档，
/// `unknown` 在调 `recall()` 之前就被滤掉——所以默认模式下 unknown 镜头
/// 不能成为时间/规则路种子（D35）；显式包含时才放行 unknown。
/// `authorized == Some(false)` 的过滤仍在 `recall()` 内部（与 risk AND 叠加，
/// `--include-unknown` 永远不解除它）。
/// D46：`src` 缺 provenance 行的镜头在默认模式下被隐藏，隐藏个数写进 warning。
pub fn load_find_inputs(dir: &Path, include_unknown: bool) -> Result<FindInputs, String> {
    let index = read_existing(dir)?;
    let store = read_store(dir)?;
    let used = used_from_dir(dir);
    let mut warnings = Vec::new();
    let mut shots: BTreeMap<String, ShotView> = BTreeMap::new();
    let mut hidden_missing_provenance = 0usize;
    for shot in index.shots.values() {
        let prov = index.provenance.get(&shot.src);
        if prov.is_none() {
            hidden_missing_provenance += 1;
        }
        let view = shot_view(shot, used.contains(&shot.id), prov);
        if !include_unknown && view.risk == Risk::Unknown {
            continue;
        }
        shots.insert(view.id.clone(), view);
    }
    if !include_unknown && hidden_missing_provenance > 0 {
        warnings.push(format!(
            "因缺来源记录隐藏了 {hidden_missing_provenance} 个镜头（risk 缺省为 unknown；用 --include-unknown 可查看）"
        ));
    }
    let mut shot_vecs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
    if store.model == EMB_MODEL_ID && store.dim == EMB_DIM {
        for (id, entry) in &store.entries {
            shot_vecs.insert(id.clone(), entry.vec.clone());
        }
    } else if !store.entries.is_empty() {
        warnings.push(format!(
            "向量库模型/维度不符（库：{} / {} 维，当前：{EMB_MODEL_ID} / {EMB_DIM} 维），向量路不可用",
            store.model, store.dim
        ));
    }
    Ok(FindInputs {
        shots,
        shot_vecs,
        warnings,
    })
}

/// 输入 + 查询向量 → 候选（纯组装，方便单测）。
/// 风险过滤与 `load_find_inputs` 同款（D32/D36）：默认只留 clean/attribution，
/// 显式包含才放行 unknown；`authorized == Some(false)` 仍由 `recall()` 内部过滤。
/// 过滤发生在调 `recall()` 之前，所以 unknown 镜头默认成不了时间/规则路种子（D35）。
pub fn recall_candidates(
    inputs: &FindInputs,
    query: &str,
    query_vec: Option<&[f32]>,
    n: usize,
    include_unknown: bool,
) -> Vec<Candidate> {
    let views: Vec<ShotView> = inputs
        .shots
        .values()
        .filter(|v| include_unknown || v.risk != Risk::Unknown)
        .cloned()
        .collect();
    recall(&views, query, query_vec, &inputs.shot_vecs, n)
}

fn tier_label(tier: Tier) -> &'static str {
    match tier {
        Tier::High => "高",
        Tier::Mid => "中",
        Tier::Low => "低",
        Tier::None => "无",
    }
}

fn route_label(route: Route) -> &'static str {
    match route {
        Route::Vector => "vector",
        Route::Entity => "entity",
        Route::Time => "time",
        Route::Rule => "rule",
    }
}

/// 候选卡里的描述简述：四字段按 景别/主体/动作/环境 顺序，用 `/` 连接，
/// 跳过空字段（与 `vectors::desc_text` 同口径，展示用 `/` 分隔）。
fn desc_line(desc: &BTreeMap<String, String>) -> String {
    ["景别", "主体", "动作", "环境"]
        .iter()
        .filter_map(|k| desc.get(*k))
        .map(String::as_str)
        .filter(|v| !v.trim().is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// 展示用时长（秒）：只进候选卡文本与 JSON，不进排序/求解（工作区禁浮点
/// 运算，这里窄 allow，同 resynth.rs 的口径）。
#[allow(clippy::float_arithmetic)]
fn duration_s(view: &ShotView) -> f64 {
    view.end_s - view.start_s
}

pub fn find_cmd(
    dir: &Path,
    query: &str,
    n: usize,
    json_out: bool,
    include_unknown: bool,
) -> ExitCode {
    let mut inputs = match load_find_inputs(dir, include_unknown) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    };
    // 查询向量：只有镜头向量表非空时才值得嵌查询（没有可比的向量就不花
    // 一次 embedding 调用）；无密钥 / 调用失败都记 warning 后降级跑其余
    // 三路，不直接退出。
    let mut query_vec: Option<Vec<f32>> = None;
    if inputs.shot_vecs.is_empty() {
        if inputs.warnings.is_empty() {
            if EmbProvider::available() {
                inputs
                    .warnings
                    .push("向量库为空（缺 media/vectors.bin 或无条目），向量路不可用".to_string());
            } else {
                inputs.warnings.push(
                    "语义向量不可用（缺 MAGPIE_API_KEY），只用实体/时间/规则召回".to_string(),
                );
            }
        }
    } else if EmbProvider::available() {
        match EmbProvider::from_env().and_then(|p| p.embed(&[query.to_string()])) {
            Ok(mut vecs) => query_vec = vecs.pop(),
            Err(e) => inputs
                .warnings
                .push(format!("查询向量失败（{e}），只用实体/时间/规则召回")),
        }
    } else {
        inputs
            .warnings
            .push("语义向量不可用（缺 MAGPIE_API_KEY），只用实体/时间/规则召回".to_string());
    }
    let candidates = recall_candidates(&inputs, query, query_vec.as_deref(), n, include_unknown);
    let mut human = String::new();
    for w in &inputs.warnings {
        human.push_str(&format!("{w}\n"));
    }
    if candidates.is_empty() {
        human.push_str("没有找到候选镜头\n");
    } else {
        human.push_str(&format!("“{query}” 候选（top {}）\n", candidates.len()));
        for (i, c) in candidates.iter().enumerate() {
            let view = inputs.shots.get(&c.shot);
            let dur = view.map(duration_s).unwrap_or(0.0);
            let desc = view.map(|v| desc_line(&v.desc)).unwrap_or_default();
            let desc = if desc.is_empty() {
                String::new()
            } else {
                format!(" {desc}")
            };
            // 来源档位（D33）：clean 的在候选卡这里写，attribution/unknown
            // 的已由 recall() 写进理由，不重复。
            let source = match view.map(|v| v.risk) {
                Some(Risk::Clean) => {
                    let platform = view
                        .map(|v| v.source_platform.as_str())
                        .unwrap_or("")
                        .to_string();
                    let platform = if platform.is_empty() {
                        "未知"
                    } else {
                        &platform
                    };
                    format!("；来源：{platform} · clean")
                }
                _ => String::new(),
            };
            human.push_str(&format!(
                "[{}] {}{} | 匹配{} | {dur:.1}s | {}{}\n",
                i + 1,
                c.shot,
                desc,
                tier_label(c.tier),
                c.reasons.join("；"),
                source,
            ));
        }
    }
    let json_candidates: Vec<Value> = candidates
        .iter()
        .map(|c| {
            let view = inputs.shots.get(&c.shot);
            json!({
                "shot": c.shot,
                "tier": tier_label(c.tier),
                "score": c.score,
                "routes": c.routes.iter().map(|r| route_label(*r)).collect::<Vec<_>>(),
                "reasons": c.reasons,
                "duration_s": view.map(duration_s),
                "desc": view.map(|v| &v.desc),
                "risk": view.map(|v| v.risk.as_str()),
                "source_platform": view.map(|v| &v.source_platform),
                "attribution": view.map(|v| &v.attribution),
            })
        })
        .collect();
    print_value(
        &json!({
            "query": query,
            "warnings": inputs.warnings,
            "candidates": json_candidates,
        }),
        json_out,
        &human,
    );
    ExitCode::SUCCESS
}

fn item_text(id: &str, it: &Value) -> String {
    let blocking = if it["blocking"] == true {
        "（阻塞）"
    } else {
        ""
    };
    let mut h = format!(
        "{id}{blocking}  {}  指派 {}\n",
        it["decidable"].as_str().unwrap_or("?"),
        it["assignee"].as_str().unwrap_or("?")
    );
    if let Some(n) = it["note"].as_str() {
        h.push_str(&format!("  {n}\n"));
    }
    for o in it["options"].as_array().into_iter().flatten() {
        let status = o["status"].as_str().unwrap_or("?");
        let mut tail = match status {
            "ok" => format!("可以做，{}风险", risk_text(o["risk"].as_str())),
            "manual" => "要人手动处理".to_string(),
            other => format!("不能直接做（{other}）"),
        };
        if o["resolves"] == true {
            tail.push_str("，能消除这个冲突");
        }
        let adds: Vec<&str> = o["adds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !adds.is_empty() {
            tail.push_str(&format!("，但会新增冲突 {}", adds.join("、")));
        }
        let rec = if it["recommend"] == o["id"] {
            " ★推荐"
        } else {
            ""
        };
        h.push_str(&format!(
            "  {}. {}{rec}  [{tail}]\n",
            o["id"].as_str().unwrap_or("?"),
            o["summary"].as_str().unwrap_or("")
        ));
        if let Some(w) = o["why"].as_str() {
            h.push_str(&format!("     {w}\n"));
        }
    }
    if let Some(f) = it["forced"].as_str() {
        h.push_str(&format!(
            "  规则可判定：选 {f}（{}）\n",
            it["why"].as_str().unwrap_or("")
        ));
    }
    if let Some(hint) = it["hint"].as_str() {
        h.push_str(&format!("  怎么办：{hint}\n"));
    }
    h
}

fn risk_text(r: Option<&str>) -> &'static str {
    match r {
        Some("low") => "低",
        Some("medium") => "中",
        Some("high") => "高",
        _ => "?",
    }
}

pub fn queue_cmd(dir: &Path, action: Option<&str>, id: Option<&str>, json_out: bool) -> ExitCode {
    if action == Some("close") {
        let Some(id) = id else {
            eprintln!("用法：clip queue <工程> close <提问 ID>");
            return ExitCode::from(EXIT_FORMAT);
        };
        return match close_question(dir, id) {
            Ok(()) => {
                print_value(
                    &json!({"status": "closed", "id": id}),
                    json_out,
                    &format!("已关闭 {id}\n"),
                );
                ExitCode::SUCCESS
            }
            Err(r) => reject_exit(&r, json_out),
        };
    }
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    match action {
        Some("sync") => match sync_text(&src) {
            Ok(Some(text)) => match write_edited(dir, QUEUE, &text) {
                Ok(()) => {
                    print_value(
                        &json!({"status": "synced"}),
                        json_out,
                        "已同步 queue.yaml（工程版本随之改变，旧提案要重新 propose）\n",
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => internal(e),
            },
            Ok(None) => {
                print_value(
                    &json!({"status": "up_to_date"}),
                    json_out,
                    "queue.yaml 已是最新\n",
                );
                ExitCode::SUCCESS
            }
            Err(r) => reject_exit(&r, json_out),
        },
        Some(other) => {
            eprintln!("未知动作 `{other}`：可选 sync、close");
            ExitCode::from(EXIT_FORMAT)
        }
        None => {
            let items = match build(&src) {
                Ok(i) => i,
                Err(r) => return reject_exit(&r, json_out),
            };
            let synced = matches!(sync_text(&src), Ok(None));
            let mut h = String::new();
            let mut m = Map::new();
            for (id, it) in &items {
                h.push_str(&item_text(id, it));
                m.insert(id.clone(), it.clone());
            }
            let questions = list_questions(dir).unwrap_or_default();
            for q in &questions {
                h.push_str(&format!(
                    "{}（{} 提问）{}\n",
                    q["id"].as_str().unwrap_or("?"),
                    q["by"].as_str().unwrap_or("?"),
                    q["question"].as_str().unwrap_or("")
                ));
                for o in q["options"].as_array().into_iter().flatten() {
                    h.push_str(&format!("  - {}\n", o.as_str().unwrap_or("")));
                }
            }
            if items.is_empty() && questions.is_empty() {
                h.push_str("没有待决项\n");
            } else if !items.is_empty() {
                h.push_str(&format!(
                    "回答：clip answer {} <ID> <选项> --by <作者>\n",
                    dir.display()
                ));
            }
            if !synced {
                h.push_str(&format!(
                    "注意：queue.yaml 还没同步，运行 clip queue {} sync\n",
                    dir.display()
                ));
            }
            print_value(
                &json!({"items": Value::Object(m), "questions": questions, "synced": synced}),
                json_out,
                &h,
            );
            ExitCode::SUCCESS
        }
    }
}

pub fn inspect_cmd(dir: &Path, target: &str) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    match inspect(&src, target) {
        Ok(v) => {
            match v["text"].as_str() {
                Some(t) => print!("{t}"),
                None => println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default()),
            }
            ExitCode::SUCCESS
        }
        Err(r) => reject_exit(&r, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::index::{write_index, IndexWord, Provenance};
    use crate::ingest::vectors::{desc_hash, write_store, VectorEntry, VectorStore};
    use crate::ingest::Quality;

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("clip-find-test-{tag}-{}", std::process::id()))
    }

    fn desc(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn index_shot(
        id: &str,
        src: &str,
        start: f64,
        end: f64,
        desc: BTreeMap<String, String>,
    ) -> IndexShot {
        IndexShot {
            id: id.to_string(),
            src: src.to_string(),
            start_s: start,
            end_s: end,
            desc,
            cut_points_s: Vec::new(),
            focus: None,
            authorized: None,
            quality: None,
            words: Vec::new(),
            events: Vec::new(),
        }
    }

    /// 两镜头索引 + canned 向量库（同模型同维度）：近景说话 / 远景城市。
    fn two_shot_dir(tag: &str) -> std::path::PathBuf {
        let dir = tmp_dir(tag);
        let mut shots = BTreeMap::new();
        let mut near = index_shot(
            "shot:N.1",
            "media/a.mp4",
            0.0,
            4.0,
            desc(&[
                ("景别", "近"),
                ("主体", "主持人"),
                ("动作", "说话"),
                ("环境", "演播室"),
            ]),
        );
        near.quality = Some(Quality {
            blur: 100.0,
            shake: 0.1,
            luma: 120.0,
            clipped: 0.0,
        });
        shots.insert(near.id.clone(), near);
        shots.insert(
            "shot:F.1".to_string(),
            index_shot(
                "shot:F.1",
                "media/b.mp4",
                0.0,
                6.0,
                desc(&[
                    ("景别", "远"),
                    ("主体", "城市"),
                    ("动作", "车流"),
                    ("环境", "夜景"),
                ]),
            ),
        );
        write_index(
            &dir,
            &shots,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            // D46 口径：夹具补 provenance 行（clean），默认 find 才能看见它们。
            &[
                (
                    "media/a.mp4".to_string(),
                    Provenance {
                        source_platform: "pixabay".to_string(),
                        license: "pixabay".to_string(),
                        risk: "clean".to_string(),
                        fetched_at: "2026-12-02T08:00:00+08:00".to_string(),
                        ..Default::default()
                    },
                ),
                (
                    "media/b.mp4".to_string(),
                    Provenance {
                        source_platform: "pixabay".to_string(),
                        license: "pixabay".to_string(),
                        risk: "clean".to_string(),
                        fetched_at: "2026-12-02T08:00:00+08:00".to_string(),
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
        let mut entries = BTreeMap::new();
        entries.insert(
            "shot:N.1".to_string(),
            VectorEntry {
                shot: "shot:N.1".to_string(),
                desc_hash: desc_hash("近，主持人，说话，演播室"),
                vec: vec![0.5; EMB_DIM],
            },
        );
        entries.insert(
            "shot:F.1".to_string(),
            VectorEntry {
                shot: "shot:F.1".to_string(),
                desc_hash: desc_hash("远，城市，车流，夜景"),
                vec: vec![0.25; EMB_DIM],
            },
        );
        write_store(
            &dir,
            &VectorStore {
                model: EMB_MODEL_ID.to_string(),
                dim: EMB_DIM,
                entries,
            },
        )
        .unwrap();
        dir
    }

    #[test]
    fn shot_view_maps_index_shot() {
        let mut shot = index_shot(
            "shot:N.1",
            "media/a.mp4",
            4.0,
            8.0,
            desc(&[("景别", "近"), ("主体", "主持人")]),
        );
        shot.authorized = Some(false);
        shot.quality = Some(Quality {
            blur: 120.5,
            shake: 0.3,
            luma: 110.0,
            clipped: 0.01,
        });
        // words 故意乱序：映射后应按 at_s 排成时间顺序。
        shot.words = vec![
            IndexWord {
                at_s: 5.0,
                text: "说话".to_string(),
            },
            IndexWord {
                at_s: 4.5,
                text: "你好".to_string(),
            },
        ];
        let prov = Provenance {
            source_platform: "pixabay".to_string(),
            license: "pixabay".to_string(),
            risk: "clean".to_string(),
            ..Default::default()
        };
        let view = shot_view(&shot, true, Some(&prov));
        assert_eq!(view.risk, Risk::Clean);
        assert_eq!(view.source_platform, "pixabay");
        // 无 provenance 行：risk 缺省 unknown（D46）。
        assert_eq!(shot_view(&shot, true, None).risk, Risk::Unknown);
        assert_eq!(view.id, "shot:N.1");
        assert_eq!(view.src, "media/a.mp4");
        assert!((view.start_s - 4.0).abs() < 1e-9);
        assert!((view.end_s - 8.0).abs() < 1e-9);
        assert_eq!(view.desc["景别"], "近");
        assert_eq!(view.words, vec!["你好".to_string(), "说话".to_string()]);
        assert_eq!(view.authorized, Some(false));
        assert_eq!(view.blur, Some(120.5));
        assert!(view.used_in_project);
        // 无 quality = 未测。
        let mut noq = index_shot("shot:U.1", "media/a.mp4", 0.0, 2.0, BTreeMap::new());
        noq.quality = None;
        assert_eq!(shot_view(&noq, false, None).blur, None);
    }

    #[test]
    fn used_shots_collects_all_visuals() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../golden/fixtures/min_explainer");
        let src = core_store::SourceSet::read_dir(&dir).unwrap();
        let project = core_store::load(&src).unwrap();
        let used = used_shots(&project);
        assert_eq!(
            used,
            BTreeSet::from([
                "shot:A.1".to_string(),
                "shot:A.2".to_string(),
                "shot:B.2".to_string(),
                "shot:B.3".to_string(),
            ])
        );
    }

    #[test]
    fn find_no_query_vec_entity_route_only() {
        // 无密钥路径的状态：查询向量传 None，不调网络；实体路应召回近景镜头。
        let dir = two_shot_dir("e2e");
        let inputs = load_find_inputs(&dir, false).unwrap();
        assert!(inputs.warnings.is_empty(), "{:?}", inputs.warnings);
        assert_eq!(inputs.shot_vecs.len(), 2);
        let cands = recall_candidates(&inputs, "近景说话", None, 5, false);
        assert_eq!(cands.len(), 1, "{cands:?}");
        assert_eq!(cands[0].shot, "shot:N.1");
        assert_eq!(cands[0].routes, vec![Route::Entity]);
        assert_eq!(cands[0].tier, Tier::None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn find_ignores_mismatched_vector_store() {
        let dir = two_shot_dir("mismatch");
        // 把库模型换掉：条目仍在，但适配层应视作无向量，并注明。
        let mut entries = BTreeMap::new();
        entries.insert(
            "shot:N.1".to_string(),
            VectorEntry {
                shot: "shot:N.1".to_string(),
                desc_hash: desc_hash("近，主持人，说话，演播室"),
                vec: vec![0.5; EMB_DIM],
            },
        );
        write_store(
            &dir,
            &VectorStore {
                model: "other/model".to_string(),
                dim: EMB_DIM,
                entries,
            },
        )
        .unwrap();
        let inputs = load_find_inputs(&dir, false).unwrap();
        assert!(inputs.shot_vecs.is_empty());
        assert_eq!(inputs.warnings.len(), 1);
        assert!(
            inputs.warnings[0].contains("模型/维度不符"),
            "{:?}",
            inputs.warnings
        );
        // 即便传了查询向量，也没有向量路（没有可比的镜头向量）。
        let q = vec![1.0f32; EMB_DIM];
        let cands = recall_candidates(&inputs, "近景说话", Some(&q), 5, false);
        assert!(
            cands.iter().all(|c| !c.routes.contains(&Route::Vector)),
            "{cands:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn find_corrupt_vector_store_errors() {
        let dir = tmp_dir("corrupt");
        std::fs::create_dir_all(dir.join("media")).unwrap();
        std::fs::write(dir.join("media/vectors.bin"), b"NOTAVECTORFILE........").unwrap();
        let err = load_find_inputs(&dir, false).unwrap_err();
        assert!(err.contains("损坏"), "{err}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn find_empty_index_returns_no_candidates() {
        let dir = tmp_dir("empty");
        std::fs::create_dir_all(&dir).unwrap();
        let inputs = load_find_inputs(&dir, false).unwrap();
        assert!(inputs.shots.is_empty());
        assert!(inputs.shot_vecs.is_empty());
        let cands = recall_candidates(&inputs, "近景说话", None, 5, false);
        assert!(cands.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 四镜头夹具（同一描述、不同授权档）：clean / attribution / unknown /
    /// authorized=false（clean 档）。不写向量，只走实体路。
    fn risk_fixture_dir(tag: &str) -> std::path::PathBuf {
        let dir = tmp_dir(tag);
        let mut shots = BTreeMap::new();
        let descs = desc(&[
            ("景别", "近"),
            ("主体", "主持人"),
            ("动作", "说话"),
            ("环境", "演播室"),
        ]);
        for (id, src) in [
            ("shot:N.1", "media/a.mp4"),
            ("shot:N.2", "media/b.mp4"),
            ("shot:N.3", "media/c.mp4"),
            ("shot:N.4", "media/d.mp4"),
        ] {
            let mut s = index_shot(id, src, 0.0, 4.0, descs.clone());
            if id == "shot:N.4" {
                s.authorized = Some(false);
            }
            shots.insert(id.to_string(), s);
        }
        let mut prov = BTreeMap::new();
        let row = |platform: &str, license: &str, risk: &str, attribution: &str| Provenance {
            source_platform: platform.to_string(),
            license: license.to_string(),
            risk: risk.to_string(),
            attribution: attribution.to_string(),
            fetched_at: "2026-12-02T08:00:00+08:00".to_string(),
            ..Default::default()
        };
        prov.insert(
            "media/a.mp4".to_string(),
            row("pixabay", "pixabay", "clean", ""),
        );
        prov.insert(
            "media/b.mp4".to_string(),
            row("incompetech", "cc-by", "attribution", "Kevin MacLeod"),
        );
        prov.insert(
            "media/c.mp4".to_string(),
            row("x", "unknown", "unknown", ""),
        );
        prov.insert(
            "media/d.mp4".to_string(),
            row("pixabay", "pixabay", "clean", ""),
        );
        write_index(
            &dir,
            &shots,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &prov,
        )
        .unwrap();
        dir
    }

    #[test]
    fn library_lookup_hit_returns_candidates() {
        // §11.1：库查找命中——描述匹配的镜头进入候选，附理由（只测适配层）。
        let dir = risk_fixture_dir("hit");
        let inputs = load_find_inputs(&dir, false).unwrap();
        let cands = recall_candidates(&inputs, "近景说话", None, 5, false);
        let ids: Vec<&str> = cands.iter().map(|c| c.shot.as_str()).collect();
        assert_eq!(ids, vec!["shot:N.1", "shot:N.2"], "{cands:?}");
        assert!(cands.iter().all(|c| c.routes.contains(&Route::Entity)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn library_lookup_miss_reports_empty() {
        // §11.1：库查找未命中——返回空候选，不是错误（文案由 find_cmd 负责）。
        let dir = risk_fixture_dir("miss");
        let inputs = load_find_inputs(&dir, false).unwrap();
        let cands = recall_candidates(&inputs, "不存在的词xyz", None, 5, false);
        assert!(cands.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn library_lookup_unknown_auth_excluded() {
        // §11.1：unknown 默认不进干净库召回（适配层过滤，不是 recall() 本体）；
        // authorized=false 即使显式包含也不出现（D36：AND 叠加）。
        let dir = risk_fixture_dir("unknown");
        let inputs = load_find_inputs(&dir, false).unwrap();
        let cands = recall_candidates(&inputs, "近景说话", None, 5, false);
        let ids: Vec<&str> = cands.iter().map(|c| c.shot.as_str()).collect();
        assert!(!ids.contains(&"shot:N.3"), "unknown 默认须排除：{ids:?}");
        assert!(
            !ids.contains(&"shot:N.4"),
            "authorized=false 须排除：{ids:?}"
        );
        // 显式包含：unknown 出现，authorized=false 仍不出现。
        let inputs = load_find_inputs(&dir, true).unwrap();
        let cands = recall_candidates(&inputs, "近景说话", None, 5, true);
        let ids: Vec<&str> = cands.iter().map(|c| c.shot.as_str()).collect();
        assert!(
            ids.contains(&"shot:N.3"),
            "显式包含后 unknown 应出现：{ids:?}"
        );
        assert!(
            !ids.contains(&"shot:N.4"),
            "include-unknown 不解除 authorized：{ids:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn library_lookup_attribution_flagged() {
        // §11.1：attribution 可出现，但理由须注明“须署名”。
        let dir = risk_fixture_dir("attr");
        let inputs = load_find_inputs(&dir, false).unwrap();
        let cands = recall_candidates(&inputs, "近景说话", None, 5, false);
        let attr = cands.iter().find(|c| c.shot == "shot:N.2").unwrap();
        assert!(
            attr.reasons
                .iter()
                .any(|r| r.contains("attribution") && r.contains("须署名")),
            "{:?}",
            attr.reasons
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_find_inputs_warns_when_provenance_missing() {
        // D46 回归（适配层级）：无 provenance 夹具 + 默认模式 → 镜头全被隐藏，
        // warning 写清隐藏个数。
        let dir = tmp_dir("d46");
        let mut shots = BTreeMap::new();
        shots.insert(
            "shot:N.1".to_string(),
            index_shot(
                "shot:N.1",
                "media/a.mp4",
                0.0,
                4.0,
                desc(&[("景别", "近"), ("主体", "主持人")]),
            ),
        );
        write_index(
            &dir,
            &shots,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        let inputs = load_find_inputs(&dir, false).unwrap();
        assert!(inputs.shots.is_empty(), "缺 provenance 的镜头默认须隐藏");
        assert_eq!(inputs.warnings.len(), 1);
        assert!(
            inputs.warnings[0].contains("隐藏了 1 个镜头"),
            "{:?}",
            inputs.warnings
        );
        // 显式包含：镜头回来，warning 消失。
        let inputs = load_find_inputs(&dir, true).unwrap();
        assert_eq!(inputs.shots.len(), 1);
        assert!(inputs.warnings.is_empty(), "{:?}", inputs.warnings);
        std::fs::remove_dir_all(&dir).ok();
    }
}

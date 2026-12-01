# C-M2 向量落库设计（阶段 6 召回）

> 状态：已实现，未合 main · 2026-12-01 · 对应 `docs/stage6-plan.md` 的 C-M2
> “embedding 落库”一行。模型与验收见 `docs/embedding-acceptance-2026-12-01.md`。

## 目标

入库时每个有描述的镜头，把四字段简述（`{景别，主体，动作，环境}`）拼成
一句文本，Qwen3-Embedding-8B 算 4096 维向量，落库，供 §5.3 多路召回的
语义向量一路用（`find_shots("近景说话")`）。

## 决策表

每个决策一行：决策 → 原则编号 → 为什么。找不到原则依据的决策没有，
下面每一行都能指到 §1 的一条。

| # | 决策 | 原则 | 理由 |
|---|---|---|---|
| D1 | 向量放二进制 sidecar `media/vectors.bin`，不进 `media/index.yaml`，不内嵌 base64 | ⑤、⑦ | ⑤：描述只有一个主人 index，sidecar 只按 shot id 挂向量，不复制描述；4096 维 f32 写进 YAML 会让索引膨胀上千倍、diff 没法看、人没法改。⑦：二进制格式固定、可逐字节比对，写盘确定性与 index 同口径 |
| D2 | 复用判定用 `desc_hash` 绑定描述文本，模型 id 一致且哈希一致才复用 | ③、⑨ | ③：描述没变就不重复调模型，“看”是一次性成本；哈希是变更检测的确定函数，不靠时间戳猜。⑨：模型 id 写进 sidecar 与 `analysis["emb"]`，记忆存在工程里，换模型不悄悄混用旧向量 |
| D3 | 模型版本变化才全重算（sidecar 的 model 与当前模型不一致时，全部重算） | ③、⑨ | ③ 的反面：模型变了，旧向量不再是同一语义空间的度量，复用就是错的；⑨：版本号是重算的唯一触发条件，写在库里可查 |
| D4 | 一次批量请求：全片缺失向量一次 POST `/v1/embeddings`，input 数组批量 | ②、④ | ②：意义稀疏——一部片约 20 个镜头 × 20 tokens，成本 $0.000004/片，批量一次请求就够；④：批量、重试、维度校验全是程序做，模型只做选择。附带：不挤占 VLM 免费档每天 50 次的池子 |
| D5 | ingest 里 embed 失败只记 warning，入库继续成功；无密钥时跳过并记 warning | ⑧、③ | ⑧：人的注意力贵——向量是召回的增强，不是入库的主流程；失败报清楚原因（缺密钥/调用失败），不让整批入库陪葬。③：失败的镜头向量留空，之后 `clip embed` 回填，不丢描述 |
| D6 | `analysis["emb"]` 记模型 id（与 `vlm` 键同口径） | ⑨、⑤ | ⑨：分析模型版本写进索引，记忆存在工程里；⑤：版本信息只有一个主人——index 的 analysis 表，sidecar 的 model 与它一致，不各记一份 |
| D7 | `clip embed` 回填命令与 ingest 钩子共用同一个纯函数 `plan_embed` 做复用判定 | ④、⑤ | ④：判定是确定函数，两处共用一份，不各写一份会漂移的逻辑；⑤：判定规则只有一个主人 |
| D8 | `run_embed` 只改 index.yaml 里 `analysis:` 那一行文本（合并 emb 键，不动其他行；没有 analysis 行时追加一行） | ⑦、⑤ | ⑦：回填不重写整个索引，不动镜头/事件/音乐/标记，可预测；⑤：回填只写它自己的 emb 版本键，不碰别的分析键 |
| D9 | sidecar 只挂 index 里存在的镜头：重跑替换掉的旧镜头向量一并清掉 | ⑤ | 镜头只有一个主人 index；sidecar 不能比 index 多出镜头，否则召回可能指到已不存在的镜头 |
| D10 | 损坏的向量库报 Err，绝不静默当空库；ingest 钩子里的损坏只记 warning 后按空库重建 | ⑦、⑧ | ⑦：可预测比最优重要——损坏要报出来，不能悄悄丢掉已有向量当没事；⑧：ingest 主流程里的降级同样要报清楚（warning 写明“向量库损坏，按空库重建”），不静默 |
| D11 | `run_embed` 里 embed 本身失败返回 Err，不降级；全部复用时不调网络、不要求密钥 | ⑦、⑧ | 回填就是它的主流程，失败没有可降级的对象，报 Err 是可预测的行为；全部复用时不调网络是 ③ 的直接推论（没变就不花钱） |
| D12 | 密钥只从 `MAGPIE_API_KEY` 读，base URL 缺省 `http://100.92.255.94:3425/v1`，与 VLM 同路；密钥绝不打印、绝不落盘 | ④、⑧ | 与 VLM 同一个 provider 包口径（`vlm.rs` 的 `MAGPIE_BASE_URL` 常量复用，不另写一份默认值）；④：密钥管理是程序的事，不进代码、不进日志 |

## 接口契约（Worker B 用）

- `crates/clip/src/ingest/emb.rs`：`EMB_MODEL_ID = "openrouter/qwen/qwen3-embedding-8b"`、
  `EMB_DIM = 4096`；`EmbProvider::from_env()`（读 `MAGPIE_API_KEY` 与
  `MAGPIE_BASE_URL`）、`EmbProvider::available()`（同名自由函数 `emb::available()` 亦可用）、
  `embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String>`（一次批量 POST，
  429/5xx/curl 失败重试 3 次，退避 5s、10s，4xx 直接失败，逐条校验 4096 维）。
- `crates/clip/src/ingest/vectors.rs`：`VECTORS_FILE = "media/vectors.bin"`；
  `VectorEntry { shot, desc_hash, vec }`；
  `VectorStore { model, dim, entries: BTreeMap<String, VectorEntry> }`；
  `read_store(dir)`（缺失 = 空库，model 为空串；损坏报 Err）、
  `write_store(dir, &store)`（确定性逐字节相同）；
  `desc_text(desc)`（四字段按 景别/主体/动作/环境 顺序用中文逗号“，”连接，跳过空字段；全空返回空串）；
  `desc_hash(text)`（FNV-1a 64 位，16 位 hex，与 `ingest/mod.rs` 的 `fnv_hash_hex` 同款）。
- 二进制格式：magic `"CLIPVEC1\n"` + u32 model_len + model 字节 + u32 dim
  + u32 count + 条目按 shot id 排序，每条
  `[u32 id_len + id 字节 + 16 字节 ASCII desc_hash + dim×f32 小端]`。
- `ingest/mod.rs`：`IngestOptions.no_emb` 与 CLI `--no-emb`；
  `plan_embed(shots, store, force) -> EmbedPlan { to_embed: Vec<(shot, desc_text)>, reused, skipped }`；
  `run_embed(dir, force) -> Result<Value, String>`，返回
  `{embedded, reused, skipped, model}`。
- CLI：`clip embed <dir> [--force] [--json]`（`Embed` 变体在 `Ingest` 之后）。

## 未决 / 遗留

- 回填时 `analysis:` 行不是单行 flow 映射（手写多行块）会报 Err，不硬改；
  我们的写盘器只产单行 flow 映射，正常入库的工程不会遇到。
- ingest 钩子只算本轮新鲜视频镜头的向量；旧工程里已有描述但缺向量的
  镜头走 `clip embed` 回填，不自动补。
- 向量本身不做归一化：余弦相似度由召回侧（Worker B）算，落库只存原始向量。

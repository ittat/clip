# C-M3 生成管线设计（库优先 + AI 槽位预留）

> 状态：设计完成，待用户点选开工 · 2026-12-02 · 对应 `docs/stage6-plan.md` 的 C-M3。
> 依据：`docs/design.md` v0.2.1 §1（九条第一性原理）、§8（生成管线）、§4、§5.3、§5.4；
> `docs/c-m2-design.md`、`docs/c-m2-recall.md`；
> `docs/c-m3-provider-research-2026-12-02.md`（AI 生成服务商，暂不接）；
> `docs/c-m3-collection-sources-2026-12-02.md`（素材收集来源，已定首推组合）。
>
> 已定背景（2026-12-02 用户定，不可改）：
> - AI 生图/生视频/AI 配乐太贵，暂不接服务商；C-M3 改为“库优先 + AI 槽位预留”。
> - 五步管线与 provider 包抽象照做；image/video/music 先接“库查找”包，生成留槽位以后再接。
> - 素材靠收集建库：主力两条——用户上传 + AI 搜索找到页面/视频后下载（yt-dlp、FxTwitter、
>   通用搜索）；补充首推 Pixabay（一家通吃视频+图片+音乐），图片第二来源 Openverse，
>   配乐第二来源 Incompetech，FMA 手动补充，Pexels 有 key 时再接。
> - 授权分档 clean / attribution / unknown，unknown 默认不进干净库召回。
>
> 仍待用户定的两项（本文不擅自定死）：
> - **待定①**：geo-base 接不接确定型生成插件（stage6-plan.md 决策表第 7 行，建议接）。
> - **待定②**：样片题材沿不沿用 §15 混合解说片（stage6-plan.md 决策表第 6 行，题材待定）。
>
> 决策编号：D1–D129（每条写清原则依据）；未决：U23（U1–U16、U18、U19、U20–U22、U24 已定，U5、U17 已定 2026-12-06，U25、U26、U27 已定 2026-12-07，见 §12）；验收：A1–A10（见 §10）。

## 1. 定位与推导链：为什么是“库优先”

### 1.1 库优先的原则推导

库优先不是“生成太贵所以将就”，它是 §1 九条原则在 C-M3 的直接推论。推导链写在这里，
后面的每个决策都能回到这条链上：

- **原则②（意义稀疏，token 成本取决于抽象层）**：素材的意义（四字段描述、节拍、画质）
  在 C-M1 入库时已经抽成文本与数值，存在索引里。`Generate` 在抽象层（描述文本）上工作：
  召回只读索引文本与向量，不读像素、不调模型——库内命中零 token。生成则相反，每次都要
  在像素层从头算一次，token 成本与产出数量成正比。同一意图，库查找的抽象层更低、成本为零。
- **原则③（“看”是一次性成本）**：入库理解一次、永久缓存。复用不重复花钱；同一份素材进
  两个工程才各算一次，且是有界的一次性成本。AI 生成只在库里找不到时才发生——而在 C-M3
  阶段，它根本不发生（只留槽位），所以生成成本是零，不是“以后再付”。
- **原则⑦（可预测比最优重要）**：库查找是确定性召回 + 硬过滤（C-M2 已验证），成本预估是
  固定数（0），不是“大概多少钱、看运气重抽几次”。生成有随机性、重抽、价格浮动，求解器
  像编译器、不像优化器——库优先让管线的确定性部分先落地。
- **原则⑧（人的注意力贵）**：找不到时报“库里没有”并附召回统计（查了什么、几条被过滤拦下），
  不让人猜；已锁定的选择不因库变化而悄悄换（§5.2），不让人反复确认。
- **原则⑤（每条事实有且只有一个主人）**：来源事实归 `provenance`、描述归 index、向量归
  sidecar、锁归 `locks/`——库优先没有新主人，只是把“生成服务商”这个主人换成“素材库”。
- **原则④（聪明放在系统里）**：召回排序、硬过滤、成本预估、指纹全是程序；模型只在合法选项中
  挑选（design.md §5.5）。库查找包不需要模型做判断，系统自己就能完成。

### 1.2 本文档的范围

做：
- §8 五步抽成通用管线（§2），provider 包抽象（§3），`Generate` 四类 kind 打通（§4），
  锁定与换服务商（§5），占位卡与成本预估（§6）。
- 素材库与收集（§7）：三档优先级、8 字段来源元数据、四路收集器、音乐入库、库的物理形态。
- 反向检查（§8）、geo-base 插件接缝（§9，只写接口形态，不决定接不接）。
- 验收（§10）与测试清单（§11）。

不做：
- 生成服务商的调用代码（FLUX 3 Klein / Wan 3.0 / Lyria 3 Pro 只留接入点，§3.4）。
- geo-base 插件本身（待定①）。
- 样片题材（待定②）。
- M4 基线（阶段 5 的尾巴，不并入阶段 6）。

## 2. 通用管线：五步

§8 原文五步：描述 → 解析（合入风格包、声音包、服务商，算出哈希）→ 生成（命中缓存就复用）
→ 锁定 → 入库。C-M3 把它抽成与 kind 无关的通用管线；“生成”一步改名为“生成/查找”，
因为库查找包没有生成动作。

### 2.1 五步的输入、输出与确定性要求

| 步 | 输入 | 输出 | 确定性要求 |
|---|---|---|---|
| ① 描述 | 一条 `generators.yaml` 条目（见 §4.4）：kind、spec（只写内容）、style 引用、slot（目标）、variants、pick | 规范化后的源描述（字段顺序固定、文本去空白归一，同一意图只有一种写法） | 纯函数：同一条目每次输出逐字节相同；不调网络、不读时钟 |
| ② 解析 | 源描述 + 风格包（`@theme`）+ 声音包（tts 时为 `voices.yaml`）+ 服务商包（provider 注册表） | 解析产物 = 完整调用参数 + **指纹**（见 §2.3）+ 成本预估输入 | 纯函数：给定同样的包版本，同一源描述算出同一指纹；包版本变化 → 指纹变化（显式失效，不静默复用旧缓存） |
| ③ 生成/查找 | 解析产物 | 二选一：生成包 → 产出字节 + 来源元数据；库查找包 → 候选列表（top-N，附每条的召回理由与授权档） | **本步允许不确定**（模型随机、库内容变化），但必须满足：同一指纹第二次跑先查缓存/锁（见 §2.2）；所有不确定性在下一步被锁住，不向下游泄漏 |
| ④ 锁定 | ③ 的结果 + 指纹 | 锁记录（写进 `locks/` 下对应文件，见 §5） | 写锁是幂等的：同一指纹重复锁定结果相同；锁一经写入，解析产物变化之前不许重算、不许覆盖（见 §5.1） |
| ⑤ 入库 | 锁记录 | 工程内可引用的资产 id（`gen:…` 或库条目引用），带来源元数据；编译器读锁/引用，不读包、不调 API | 纯函数：同一锁记录每次编译出同一引用；入库不产生新的事实，只登记 |

**D1——管线五步的切分点按上表固定，任何包不得跳步、不得合并②③、不得把③的不确定性带进⑤。**
原则⑦、④：管线要像编译器，每步的输入输出写死；①②④⑤全是确定性程序，只有③需要模型/外部服务。

**D2——③ 是全管线唯一允许不确定的步骤；④ 的职责就是把③的不确定性一次性冻结。**
原则⑦、③：编译结果可复现；“看”是一次性成本，生成/查找的代价只付一次，锁住之后不再付。

### 2.2 与 resynth 现状的对应关系

`resynth.rs`（TTS 第一个包，文件头注释自述“管线（设计 §8 五步，provider 做成包）”）的现状：

| 通用步 | resynth 现状 | 状态 |
|---|---|---|
| ① 描述 | `narration.yaml` 的文字 + `voices.yaml` 的声音包引用 | 现成：源描述就是旁白文本（真相源是文字，音频是编译产物，design.md §3.5） |
| ② 解析 | `fingerprint(model, voice, rate_bits, spoken)`；`parse_voices` 读声音包 | 现成，但要抽出来：指纹函数目前是 TTS 私有的，要升成通用指纹函数的第一个特化（见 §2.3） |
| ③ 生成/查找 | `MimoProvider::synth` 调 API；命中指纹时直接 `Cached` 不调 API | 现成（生成包形态）；库查找包是新增的另一种③ |
| ④ 锁定 | 写 `gen/<id>.wav` + `locks/tts.lock.json` 条目（audio/dur/hash/words/words_estimated/asr_permille） | 现成（随机型锁产出本身）；要抽出来：锁文件的读写形状（`read_lock`/`write_lock`）目前是 TTS 私有的，应升成通用锁记录读写，TTS 只保留自己的条目字段 |
| ⑤ 入库 | 编译时读锁文件（`p.tts`，`gen_estimate` 里 `p.tts.get(&nid)` 读锁定时长）；已锁音频与实拍素材一样入库、强制对齐、分配词级 ID | 现成一半：读锁已通；“生成素材与实拍素材一样入库”的后半段（词级对齐）由 `align_words` + whisper 回填实现，也是现成的 |
| 反向检查（横跨③④） | `WhisperAsr` 转录 + `similarity_permille`（< 0.9 警告标注）+ `align_words` | 现成；抽成包抽象里的 `reverse_check` 槽位（见 §3.1），TTS 是第一个填充者 |
| 干预点 | 手动触发（`clip resynth`），不自动调 API；`run()` 预检只在确实需要 mimo 时才构造 provider | 现成，通用管线沿用：生成/查找一律手动触发或经变更集确认，不由编译自动触发（见 D15） |

**D3——抽取顺序：先抽②的指纹函数与④的锁读写，再抽③的包接口；①⑤不动。** 原则⑦：
改动面最小、可预测：先抽已验证的确定性部分，③的包接口最后抽，因为它要同时容纳生成与
查找两种形态，变数最大。

**D4——resynth 的 TTS 行为在抽取后一字不改：** 同样的文本、声音包、模型 → 同样的指纹格式
（`"{model}:{h:016x}"`）、同样的锁文件字段顺序与 `gen/<id>.wav` 路径、同样 `price: null`
的 dry-run 口径。抽取是重构，不是行为变更；回归标准是现有 resynth 测试与黄金用例全过。
原则⑦、⑨：已锁定的资产与已验证的行为不因重构而漂移；锁文件就是记忆，重构不许重写记忆。

### 2.3 缓存指纹的构成

§8 公式：`素材 = f(源描述, 参数, 模型版本, 随机种子)`。通用指纹是这个公式的规范化：

```
fingerprint = H(
  kind,
  源描述（规范化后，见①）,
  参数（解析后的完整调用参数：风格包 id+版本、声音包内容、尺寸/时长/语速等）,
  服务商包 id + 模型 id + 模型版本,
  随机种子（当且仅当包接受种子参数时；不接受时该项缺席，不补默认值）
)
```

- `H` 沿用 resynth 的 FNV-1a 64（确定性哈希，不依赖 Rust 版本），输出格式沿用
  `"{model}:{h:016x}"` 的两段式，`model` 段换成包的模型 id。换哈希算法是破坏性变更，
  须另立决策，不在本文定。
- **种子缺席不是缺陷，是包能力的诚实记录**：TTS（MiMo）不接受种子，指纹里就没有种子项；
  随机性由④锁产出吸收（见 §2.2 表）。将来某个生成包接受种子时，指纹里才出现种子项；
  同一种子 + 同一输入 → 同一产出（可复现的随机），锁仍照写（锁是第二道防线，不因种子存在而省略）。
- 风格包与声音包以“内容”进入指纹，不以“名字”进入：`@theme` 改了一条色值 → 指纹变 →
  重新生成/查找。这是解析步“合入风格包”的含义；只记名字会静默复用旧风格的产出。
- 指纹不包含：调用时间、调用次数、操作者、本地路径。指纹是内容的函数，不是过程的函数。

**D5——指纹的五项构成（kind、源描述、参数、服务商+模型版本、种子当且仅当包接受）固定；
任何一项变化都使旧缓存失效。** 原则⑤、⑦：指纹就是“这份产出由哪份源描述拥有”的主人凭证，
主人变了凭证失效；同一指纹必同一产出，不同指纹必不复用。

**D6——种子不进指纹时，随机型包必须锁产出本身，不得只锁源描述。** 原则③、§8 分类表：
无种子调用的随机产出无法重算，丢了锁就等于丢了资产。

### 2.4 库查找包的指纹：有指纹，但锁的不是它

库查找包的指纹存在，但用途与生成包不同，要讲清楚，否则会把两件事混成一件：

```
lookup_fingerprint = H(
  kind,
  查询描述（规范化后的 spec 文本，如 brief 四字段或旁白 about 文本）,
  库版本（media/index.yaml 的版本戳 + vectors.bin 的模型 id 与 desc_hash 口径；库内容变了版本戳就变）,
  召回模型 id（embedding 模型 id，如 openrouter/qwen/qwen3-embedding-8b）,
  召回参数（top-N、档位阈值、硬过滤集合：授权档、forbid、景别过滤开关）
)
```

- **这个指纹只缓存“候选列表”，不锁定“选了哪个”。** 同一指纹第二次跑：候选列表可直接复用
  （存在 `build/` 里，可丢弃、可重算）；但选哪个（`pick`）永远以④的锁记录为准，不以候选列表为准。
- 库版本变了 → 候选列表缓存失效，重新召回；但已锁定的 pick 不动（见 §5.2 的漂移规则）。
  新入库的素材只影响未来的挑选，不动已锁定的选择。
- 查询描述变了 → 新指纹，重新召回。查询描述是源描述的一部分，改查询就是改意图。
- **库内命中零 token**（stage6-plan C-M3 已定，原则②③）：召回全程本地跑向量
  （`media/vectors.bin` + `recall()`），不调任何模型 API。所以候选列表缓存是纯粹的性能优化，
  不是成本优化——即使不缓存、每次重召回，成本也是零。缓存丢了毫无损失。

**D7——库查找包实行“两层指纹”：`lookup_fingerprint` 只管候选列表缓存（可丢弃，放 `build/`），
`pick` 的锁定另用锁记录（放 `locks/`，见 §5.2）。两层不许互相代替。** 原则②、design.md §3.2：
候选列表是意义的检索结果，丢了能以零成本重算；锁是人的选择，丢了无法重算。

**D8——库查找的候选列表缓存失效时，默认重新召回，不问人；锁定的 pick 失效时（条目被删/被改），
进待决队列问人，绝不静默重选。** 原则⑧、⑦：能由程序无声修好的不打扰人；已锁定的选择不因库变化
而悄悄换成另一个。

## 3. Provider 包抽象

### 3.1 一个包带什么

每个包（无论生成还是查找）是一份注册表条目，带以下内容。注册表本身是程序内的静态表
（不是配置文件——上游/服务商由管理员在后台维护的口径是 Pica 的，clip 这里包是代码级注册；
包的新增、删除走代码评审，不走运行时配置）：

| 项 | 内容 | 备注 |
|---|---|---|
| `id` | 包唯一标识，如 `tts-mimo`、`lib-image`、`gen-flux3-klein` | 写进锁记录与来源元数据，永久有效、不复用（design.md §3.1 的 ID 口径） |
| `kinds` | 支持的 kind 列表，如 `["tts"]`、`["image"]` | 一个包可支持多个 kind，但每个 kind 的参数表与锁模式各自声明 |
| `caps` | 能力清单：接受种子与否、支持 variants 数、支持的尺寸/比例、支持的时长范围、是否支持流式/异步、是否要求本地后处理 | 缺的能力由编译器补齐（§8 原文：如本地做强制对齐）。能力清单是包的自我声明，编译器只按清单调用，不猜 |
| `resolve` | 解析函数：源描述 + 风格包/声音包 → 完整调用参数 + 指纹输入 | 即管线第②步的包内部分；通用部分（规范化、哈希）由管线提供 |
| `produce` | 生成/查找函数：解析产物 → 产出字节 或 候选列表 | 即管线第③步；生成包返回字节，查找包返回候选列表——返回类型不同是故意的，管线按 `kind` 分流，不强行统一 |
| `lock_mode` | `output`（锁产出本身）/ `reference`（锁引用）/ `description`（只存源描述） | 见 §5；三种模式覆盖 §8 的两行 + 库查找新增的一行 |
| `reverse_check` | 反向检查函数：产出 → 检查报告（通过/警告/未完成 + 证据） | 每种 kind 各自的检查（见 §8）；检查失败不静默接受，见 D10 |
| `estimate_cost` | 成本预估函数：解析产物 → `{amount, currency, formula, confidence}` 或 `{amount: null, note}` | 不知道单价时返回 null 并明说，不编单价（resynth `dry_run()` 的先例，见 §6.2） |
| `key_source` | 密钥来源：环境变量名（+ 备选 .env 路径），只声明名字，不存值 | 密钥绝不写进代码、日志、锁文件或提交（resynth 文件头注释的口径，升成通用规则） |
| `status` | `connected`（已接通）/ `stub`（替身）/ `reserved`（槽位，未接通） | `stub` 与 `reserved` 的区别：stub 是明确拒绝真实调用的占位实现；reserved 是连实现都没有、只有接入点记录的未来包 |
| `limits` | 硬限制：重试次数、超时、单价上限、调用前置条件（如冻结段拒绝、rate 须为 1.0） | 沿用 resynth 的做法：限制写进包，不写进调用方 |

**D9——包的八项（id、kinds、caps、resolve、produce、lock_mode、reverse_check、estimate_cost）
加两项运维声明（key_source、status、limits）是注册的必填项；缺任何一项的包不许注册。**
原则④、⑦：管线只按声明调用，不猜包会什么；包的行为由声明决定，不由运行时试探决定。

**D10——反向检查的结果只有三种：通过、警告（标注后继续锁定）、未完成（标注后继续锁定）；
没有第四种“失败即丢弃”。** 检查的目的是让人看见问题，不是让程序替人决定产出能不能用；
产出能不能用由人（或待决队列）决定。原则⑧、resynth 先例（相似度 < 0.9 只警告并标注；
转录失败标“未完成”，不阻塞锁定）。**例外**：检查发现产出与源描述完全无关（如 ASR 匹配率 0）时，
管线仍锁定但状态记为 `failed_check` 并进待决队列——这个例外本身待实现阶段核实阈值，见 U7。

### 3.2 TTS 包（mimo）如何套进抽象

`tts-mimo` 是第一个、也是目前唯一 `connected` 的包；下表是它与 resynth 现状的一一对应，
证明抽象不是凭空画的，是从已验证的实现里抽出来的：

| 抽象项 | `tts-mimo` 的填充（已实现，见 §2.2） |
|---|---|
| `id` | `tts-mimo` |
| `kinds` | `["tts"]` |
| `caps` | 不接受种子；不支持调速（rate 须为 1.0）；输出 WAV（PCM）；不给词级时间戳（须本地补对齐） |
| `resolve` | `fingerprint(MIMO_TTS_MODEL, voice, rate_bits, spoken)`；声音包来自 `voices.yaml`（`parse_voices`） |
| `produce` | `MimoProvider::synth`（`TtsProvider` trait）；curl 调 `POST {base}/chat/completions`，429/5xx 重试 3 次 |
| `lock_mode` | `output`：`gen/<id>.wav` + `locks/tts.lock.json` |
| `reverse_check` | `WhisperAsr`（`AsrProvider` trait）转录 + `similarity_permille`（< 0.9 警告）+ `align_words`（匹配率 < 50% 回落估算） |
| `estimate_cost` | `dry_run()`：`price: null` + note（MiMo 限时免费、官方未公布单价） |
| `key_source` | 环境变量 `MIMO_API_KEY`，备选 `~/workspace/mimo-tts/.env`；`MIMO_BASE_URL` 可覆盖 base |
| `status` | `connected`（`stub` 是同一个 kind 的另一个包 `tts-stub`，行为是直接拒绝并提示改 provider 为 mimo） |
| `limits` | rate 须为 1.0；冻结段拒绝；手动触发，不自动调 API；预检通过后才构造 provider |

**D11——`tts-mimo` 抽取成包时只搬运、不改写：** `TtsProvider`/`AsrProvider` 两个 trait 的名字与
签名不动，`fingerprint` 的算法与输出格式不动，锁文件字段顺序不动。将来第二个 TTS 包
（如另一家供应商）接入时，复用同一个 `tts` kind 的抽象，只换 `id`/`resolve`/`produce`/`key_source`。
原则⑦、④：已验证的行为不因重构漂移；接口与实现分离，trait 是接口，MiMo 是实现。

### 3.3 库查找包（image / video / music 各一个）如何套进抽象

三类各一个包，共三个包。它们共享“查找”形态，但 kind 不同、召回对象不同、硬过滤不同：

| 抽象项 | `lib-image` | `lib-video` | `lib-music` |
|---|---|---|---|
| `kinds` | `["image"]` | `["video"]` | `["music"]`（别名 `bgm`、`soundtrack` 同包） |
| `caps` | 不接受种子；返回候选 top-N（默认 5，见 §4.3）；不生成像素 | 同左；返回的是镜头/片段（带 in/out 与可剪点） | 不接受种子；按情绪/风格/时长区间匹配，不按画面语义匹配（见 D55） |
| `resolve` | 查询描述规范化（brief 四字段 `{景别，主体，动作，环境}`，与 §4 入库描述同一结构）+ `lookup_fingerprint`（见 §2.4） | 同左；查询描述可带时长需求（`dur`），供时长适配档用 | 查询描述是音乐需求（情绪/风格/时长区间），不是画面描述 |
| `produce` | `recall()`（C-M2）跑本地向量 + 硬过滤（授权、forbid、画质阈值、景别） | 同左；外加时长适配（design.md §5.4 的时长适配档） | 确定性筛选（见 §7.4 的 D55）：BPM 区间 + 时长 + `risk` 档过滤 + 风格/情绪 tags 匹配；不走 `recall()` |
| `lock_mode` | `reference`（见 §5.2） | `reference` | `reference`（锁整轨引用；截断/淡出点由编译求解，不由锁决定——音乐是软消费者，§8） |
| `reverse_check` | 命中条目的描述与查询描述比对（字段对字段，design.md §5.10 的口径）；授权档复核（`risk` 与 `license` 再验一次） | 同左，外加时长复核（条目时长 ≥ 槽位最小时长，或可接续） | 节拍与响度检查（§8 原文）；授权档复核（CC BY 的署名串是否已带进来源元数据） |
| `estimate_cost` | `{amount: 0, currency: "USD", note: "库内命中零 token、零费用"}`；找不到时同样 0（查找本身免费） | 同左 | 同左 |
| `key_source` | 无（本地库，不调外部 API） | 无 | 无 |
| `status` | `connected`（库就是本地 `media/index.yaml` + `vectors.bin`） | `connected` | `connected`（以前置条件为准：配乐库索引已建成；未建成时状态为 `stub`，见 D13） |
| `limits` | 授权硬过滤：`authorized == false` 绝不出现（C-M2 已实现）；`risk=unknown` 默认不进干净库召回（见 §7.1） | 同左 | 同左；外加 CC BY 署名必须进来源元数据，否则该条目不可用（不是警告，是硬过滤） |

**授权分档（三个包共用，来自 `docs/c-m3-collection-sources-2026-12-02.md` 已定口径）：**
每条库素材记 `risk`（clean / attribution / unknown）与 `license`、`attribution`、`source_url`
等 8 个来源字段。`clip find` 与库查找默认只返回 clean/attribution 两档；unknown 须显式指定才出现
（复用 C-M2 的 `authorized=false` 硬过滤思路，换一个维度）。CC BY 类条目被选中时，署名串原文写进
锁记录的来源元数据，成片发布时放进视频描述（Incompetech 口径）。

**D12——三个库查找包是三个包，不是一个包。** 即使 Pixabay 一家能同时供视频+图片+音乐
（同一 key、同一套入库逻辑，见收集调研），包的划分也按 kind 走，不按供应商走；供应商是库的来源，
不是包的边界。原则⑤、④：`image` 的召回规则只归 `lib-image` 管，不与 `lib-video` 共用一套参数；
三个 kind 的硬过滤与排序档各不相同，混成一个包会让过滤条件互相污染。

**D13——库查找包的 `connected` 以“库索引已建成”为判据，不以“有包代码”为判据。**
配乐库索引未建成时，`lib-music` 的状态是 `stub`，拒绝文案写“配乐库还没建成索引”，而不是
“没有配乐生成管线”；索引建成后状态翻转为 `connected`，无需改代码。原则⑧、④：拒绝要一次说清缺什么，
缺的是索引，不是管线；系统明确知道缺什么，就直说。

### 3.4 未来生成包的接入点（只写接入点，不写实现）

三个包的状态一律是 `reserved`：注册表里只有下面这张表，没有实现代码、没有密钥、没有调用。
接通任何一个之前，必须先跑通调研文档末尾列的三件实测（Magpie 是否透传新端点、Wan 实单核对、
Lyria 时长实测），实测结果另写验收文档，不修改本节。

| 包 | `gen-flux3-klein`（生图） | `gen-wan3`（生视频） | `gen-lyria3-pro`（AI 配乐） |
|---|---|---|---|
| `kinds` | `["image"]` | `["video"]` | `["music"]` |
| 模型 id | `black-forest-labs/flux-3-image-klein` | `alibaba/wan-3.0` | `google/lyria-3-pro-preview`（30 秒片段用 `lyria-3-clip-preview`） |
| 端点形态 | OpenRouter Image API：`POST /v1/images/generations` | OpenRouter 视频 API（异步）：`POST /api/v1/videos`，轮询取结果 | OpenRouter chat completions + 音频模态：请求体加 `"modalities": ["text", "audio"]`，必须开流式（`stream: true`），SSE 流回 base64 音频 |
| 密钥环境变量名 | `OPENROUTER_API_KEY`（是否走 Magpie 透传待实测；VLM 与 embedding 只验证过 `/v1/chat/completions` 与 `/v1/embeddings`，生图端点未验证） | `OPENROUTER_API_KEY`，**大概率直连 `openrouter.ai`，不走 Magpie**（调研文档原话） | `OPENROUTER_API_KEY`（chat completions 通道已验证，但音频模态未验证，待实测） |
| 成本公式 | 单价（按分辨率档：768 $0.008 / 1K $0.009 / 1.5K $0.011 / 2K $0.014 / 4K $0.036）× 张数 × variants | 单价（480p $0.03/秒 / 720p $0.06/秒 / 1080p $0.12/秒，含原生音频）× 秒数 × 重抽系数（按每镜头平均重抽 1 次计，总成本翻倍）+ OpenRouter 购 credit 5.5% 手续费 | 预览期 $0；正式价 $0.08/首 × 首数（Clip 固定 30 秒，Pro 最长约 184 秒、长度由模型定） |
| `lock_mode` | `output`（随机型，锁产出本身） | `output` | `output` |
| `reverse_check`（预留） | 本地小模型写描述再和 spec 比对（§8 原文；要 VLM，同 C-M1 待定①的模型） | 待实现阶段核实（调研未覆盖视频反向检查的具体做法） | 节拍与响度检查（§8 原文） |
| 接入前置 | Magpie 透传实测；C2PA 内容凭证须保留（BFL Developer Terms：产出归用户所有、可商用；提示词/产出默认可被用于训练，需邮件 opt-out） | 实单核对（5 秒 9:16，核对账单 `usage.cost`，有报告称实付价约为目录价 2.5 倍；核对帧尺寸是否为原生 1080×1920） | 时长实测（Pro 一次生成实际多长、结尾是否干净收尾，各跑 2–3 次看方差，再定截断/循环默认策略）；超 30 秒用 Pro 整首再按目标时长截断/淡出，截断点落在节拍上 |
| 备注 | 备选 Nano Banana 2 Lite（`google/gemini-3.1-flash-lite-image`，约 $0.034/张 1K）不进本表首推，留作第二槽位；Seedream 5.5 不推荐（商用链不干净） | 备选 Seedance 2.0 Mini、Veo 3.1 Lite 不进首推：Veo 全部输出带 SynthID 水印，与成片“不带 AI 标识”口径冲突，须用户定夺（见 U5） | 备选 Eleven Music v2.5（$0.15/分钟，`music_length_ms` 指定时长最强）不进首推：自助套餐明确排除 film/TV，短视频成片是否算 film/TV 须签约前读原文确认 |

**D14——三个未来包的接入点只记录“模型 id、端点形态、密钥环境变量名、成本公式”四项，
不写任何调用代码、重试策略与默认值；接通时按这四项逐项实测，实测推翻哪项就改哪项，
不许凭调研文档直接写死实现。** 原则⑦、④：接入点是待验证的声明，不是已验证的事实；
这里恰恰是还不能确定的事，所以只留记录，不留代码。

**D15——生成包接通后，其 `Generate` 操作的风险等级升为 High（花钱生成，design.md §11.3
必须人确认），与库查找包的 Medium 区分开；成本预估在 `propose` 的 dry-run 里先给，确认后才执行。**
design.md §11.3（花钱生成是高风险）、原则⑧：生成前先看到代价再决定。

## 4. Generate 四类 kind 打通

### 4.1 `generate_missing` 的拒绝文案逐项改法

原则：拒绝文案只说系统明确知道的缺口（原则④），一次说清，不让人猜（原则⑧）。C-M3 之后，
“没有管线”这句话只留给真正没有包的 kind；image/video/music 有库查找包了，拒绝的原因从
“没有管线”变成“库里没有”。

代码现状（`crates/core-collab/src/lib.rs`，读码确认）：`generate_missing(kind)`（约 689 行）
按 kind 返回四档文案；`apply_generate`（约 842 行）在 `kind != "tts"` 时直接按 `unsupported`
拒绝，tts 只改 `narration.yaml` 的 voice 引用，不写锁文件、不调网络（合成另跑 `clip resynth`）；
`Op::Generate` 只有 `{kind, spec, slot}` 三个字段，全仓库无 `generators.yaml` 引用；
`gen_estimate`（约 1228 行）只处理 `kind == "tts"` 的 op，非 tts 直接跳过，无 tts op 时返回 `None`。
现有测试 `generate_rejects_other_kinds_with_specific_reason` 断言的拒绝文案针是
`"视频生成管线"`、`"配乐生成管线"`、`"图表生成管线"`、`"没有对应的生成管线"`——改文案时
这个测试必须同步改 needle（实现阶段的工作）。

| kind | 现状文案 | C-M3 之后 | 拒绝码 |
|---|---|---|---|
| `tts` | 不拒绝（已接通） | **保持现状**：只改 `narration.yaml` 的 voice 引用，不写锁、不调网络；合成另跑 `clip resynth` | — |
| `image` / `img` / `picture` / `photo` | “生成图片：没有图片生成管线。生图是方向 C 的工作，这台机器上还没接” | **走库查找**：跑 `lib-image`；命中 → 正常生成（写 `generators.yaml` 条目 + 锁引用，见 §4.4）；**找不到时**报：“库里没有匹配的图片：已按“{查询描述}”在图片库里找过，top-{N} 里没有可用的（{M} 条被授权/画质硬过滤拦下）。换个描述再找，或等以后接生图服务商（FLUX 3 Klein 槽位已留）。” | 找不到时**不是错误**：返回状态为 `library_miss`（未找到），退出码 0（A2 口径，仿 `clip find` 查不到时的口径）；message 必须含“库里没有”，**不得再出现“没有图片生成管线”**。注记（2026-12-02 实现阶段澄清）：本表初版写“找不到时仍为 `unsupported`”，与 A2 的“未找到不是错误”冲突——以 A2 为准，miss 按接受处理，`unsupported` 只留给真正没有包的 kind。 |
| `video` | “生成视频：没有视频生成管线……” | 同上，走 `lib-video`；找不到时报：“库里没有匹配的视频：……换个描述再找，或等以后接生视频服务商（Wan 3.0 槽位已留）。” | 同上，不是错误，返回 `library_miss`、退出码 0；message 含“库里没有”，不得再出现“没有视频生成管线” |
| `music` / `bgm` / `soundtrack` | “AI 配乐：没有配乐生成管线……” | 走 `lib-music`；找不到时报：“库里没有匹配的配乐：……换个情绪/时长再找，或等以后接 AI 配乐服务商（Lyria 3 Pro 槽位已留）。”；配乐库索引未建成时（D13 的 `stub` 状态）报：“配乐库还没建成索引：先跑配乐入库，再找。”——**两种缺口的文案不许混用** | 同上，不是错误，返回 `library_miss`、退出码 0 |
| `chart` / `diagram` / `graph` | “生成图表：没有图表生成管线” | **仍拒绝**，文案改为：“生成图表：geo-base 确定型生成插件未接入。图表/地图暂不支持生成；可先用图片库查找找一张现成的图。”并附下一步菜单（见 §9.4 的 D82）：[1] 用库查找找图 [2] 改用 TTS/图片 [3] 取消 | `unsupported`，hint 指向决策表，不指向任何操作 |
| 其他 kind（如 `hologram`） | “生成 {kind}：没有对应的生成管线；目前只接通了 TTS（改声音），kind 写 tts” | 改为列出当前已接通的 kind：“生成 {kind}：没有对应的包；目前已接通 tts（改声音）、image / video / music（库查找），chart 未接入。” | `unsupported` |

**D16——拒绝文案按“缺什么”分三档，不许用一句“没有管线”盖住三种不同的缺：**
（a）包已接通但库里没有货 → “库里没有”+ 召回统计；（b）包是 stub、缺前置条件（如配乐库索引未建）
→ 写清缺的前置条件；（c）包是 reserved、未接通 → 写清槽位已留、等谁确认。
原则④、⑧：系统明确知道缺什么，就直说；拒绝要一次说清，别让人猜。

**D17——库查找找不到时，拒绝里必须带召回统计（查了什么、top-N 是多少、几条被硬过滤拦下），
不许只给一句“没有”。** 统计由 `produce` 步返回，拒绝文案只负责展示。
原则④、design.md §5.4：排序与过滤的理由由系统给出，§5.4 的候选卡口径是每个候选附理由；
找不到时同样附理由。

### 4.2 chart / diagram：待定分支（不得擅自定死）

`chart` / `diagram` / `graph` 的去向有两个分支，**已定：2026-12-02 用户点选分支 B（不接）**，见 U1。两个分支的
完整内容见 §9.3（分支 A）与 §9.4（分支 B）。

**D18——chart 分支的二选一由用户定，本文不得替用户选；已定：2026-12-02 用户点选分支 B（不接）。** 这不是从九条原则推出的决定，是权限边界：geo-base 接入涉及已有基座的复用范围，超出本文工人的授权。列入未决 U1，不硬编原则依据；U1 现已定，见 §12。

### 4.3 `Generate` 动词 kind 只认 tts 的现状如何扩展

现状（§4.1）：`apply_generate` 在 `kind != "tts"` 时直接拒绝；`Op::Generate` 只有
`{kind, spec, slot}` 三个字段；`gen_estimate` 只算 tts。扩展分四层，每层独立：

**（a）分发：kind → 包注册表。** `apply_generate` 的 `if kind != "tts"` 硬编码改成查注册表：
kind 有 `connected` 的包 → 走该包；kind 只有 `reserved` 的包 → 按 §4.1 的 reserved 文案拒绝；
kind 没有任何包 → 按 §4.1 的未知 kind 文案拒绝。tts 的现有校验链（声音包存在、provider 是 mimo、
有 voice、rate 为 1.0、slot 存在、未冻结、不是重复改动）一字不动，只是不再由 `kind != "tts"`
这一行守门，改由 `tts-mimo` 包自己的校验守门。

**（b）spec 字段（按 kind）：**

| kind | spec 必填 | spec 可选 | 说明 |
|---|---|---|---|
| `tts` | `voice`（声音包名） | — | 现状，不变 |
| `image` | `subject`（画面主体，提示词只写主体，风格由主题包注入，§8） | `framing`（景别，双字归一化）、`aspect`（比例，如 16:9 / 9:16）、`dur`（fill 或秒数，见下） | `subject` 与 design.md §5.10 的画面简述同一结构优先：`{景别，主体，动作，环境}` 四字段能写就写四字段，只写一句话也接受（弱模型友好，§5.10） |
| `video` | `subject` | `framing`、`aspect`、`dur`（秒数；库查找时用于时长适配档） | 与 image 同结构；video 的 `dur` 是硬需求（镜头时长决定能不能用），image 的 `dur` 是软需求（静帧可撑满） |
| `music` | `mood`（情绪）或 `style`（风格，二选一必填其一） | `duration`（目标时长区间，如 `30-120` 秒，Pixabay Music 的检索口径）、`instrumental`（是否纯器乐） | 音乐没有 `subject`；用画面描述去找音乐是错的查询，拒绝时应提示改写查询（design.md §5.5“最高只到低时 AI 改写查询”的口径） |
| `chart` | 待定（分支 A 确认后定，见 §4.2） | — | — |

**（c）slot 的语义：目标，不再是约束对象。** design.md §8 示例里的 `slot: {aspect: 16:9, dur: fill}`
与 §12.3 语法里的 `slot:S2.b1` 撞了同一个词、两种意思：前者是约束（要多大的图、多长的镜头），
后者是目标（装进哪个节拍/段落）。现状代码（`generate_narrations`）只认后者。统一办法：

- `Generate` op 的 `slot` **只表示目标**：tts 是旁白 id 或段落 id（现状）；image/video 是节拍
  visual 槽位（如 `S2.b1.visual[1]`，design.md §5.2 的槽位写法）；music 是段落 id
  （音乐挂在段落上，design.md §6.8）。
- 约束（aspect、dur）**不进 slot，进 spec**（见上表）。§8 示例的 `slot: {aspect: 16:9, dur: fill}`
  在实现时改写成 `spec: {…, aspect: 16:9, dur: fill}`；§8 的示例 YAML 在合入设计文档时同步改写
  （见 §13 第 1 条），不在本文改原文。

**D19——`slot` 只认目标、不认约束；约束一律进 `spec`。** 原则⑦、⑤：同一个词在动词语法与
YAML 条目里必须是一个意思；目标归 slot 管，约束归 spec 管，不许一个字段管两件事。

**（d）`style` / `variants` / `pick` 的语义与落点。** §8 示例里它们是 `generators.yaml` 条目的
一级字段（`style: @theme`、`variants: 3`、`pick: 2`），但 `Op::Generate` 代码里没有这三个字段。落点决定：

- `style`：风格包引用（如 `@theme`），**不写进提示词**（§8：风格和内容分开，提示词只写主体，
  风格由主题包统一注入）。C-M3 里 `style` 只对生成包有意义（库查找包不接受风格注入——库里的素材
  已经是成品，改不了风格）；库查找的 `Generate` 传了 `style` 时，管线忽略它并在结果里注明
  “库查找不应用风格包”，不报错（弱模型友好），也不静默假装应用了。
- `variants`：候选数。生成包 = 实际生成 N 个变体；库查找包 = 召回 top-N（默认 5，与 §5.4 的
  候选卡 top-5 对齐；生成包默认 3，与 §8 示例一致）。`variants` 缺省时按这个默认值走，不报错。
- `pick`：1-based 下标，指向 `variants` 个候选里的第几个（§8 示例 `variants: 3, pick: 2` 即选第 2 个）。
  `pick` 缺省时默认 1（top-1），与 design.md §5.5“第 1 名高出一整档时规则直接选 top-1”衔接。
  `pick` 超出范围 → `invalid` 拒绝（不是 `unsupported`：请求合法但下标越界）。`pick` 一经写入锁记录，
  再次编译不重新选（design.md §5.8 惯性：选过的就是事实）。
- **落点**：C-M3 不改 `Op::Generate` 的 struct（改 struct 牵动协作层全部调用点与考试断言，超出
  C-M3 范围）；`style` / `variants` / `pick` 作为 `spec` 里的保留键传入（`spec.style`、
  `spec.variants`、`spec.pick`），由 `apply_generate` 按 kind 解析；`generators.yaml` 条目里它们仍写成
  一级字段（与 §8 示例一致），op 到条目的翻译由实现阶段做。将来需要类型化时再把三者升成 `Op` 的
  正式字段，另立决策。

**D20——`style` / `variants` / `pick` 是管线级字段，不是包级字段：** 风格注入发生在解析步（②），
变体数与挑选发生在生成/查找步与锁定步（③④），任何包都不得自己重新定义三者的语义。
原则④、design.md §5.5：挑选流程由管线统一管，包只负责产出候选。

**D21——`pick` 缺省为 1，`variants` 缺省为生成 3 / 查找 5；`pick` 越界报 `invalid`，不报 `unsupported`。**
原则⑦、design.md §5.5：缺省值写死，不猜；top-1 默认规则。

### 4.4 `Generate` 执行后写什么（tts 之外的 kind）

tts 的现状是：只改 `narration.yaml` 的 voice 引用。image/video/music 不能沿用这条路——它们没有
narration 式的“引用层”可改。执行后写两处：

1. `generators.yaml` 新增一条（id 按 §4.3 的 `gen:` 口径：`gen:img.S2.1`、`gen:vid.S2.1`、
   `gen:mus.S2`）：kind、spec、style、slot（目标）、variants、pick、解析产物（指纹、包 id、成本预估）、
   锁记录指针。
2. `content.yaml` 对应槽位写引用：image/video 的 visual 槽位写 `{gen: gen:img.S2.1}` /
   `{gen: gen:vid.S2.1}`；music 的 music 槽位写 `{gen: gen:mus.S2}`（D84：与 visual
   平行的独立键，不沿用 `{cue: …}` 形状塞 gen id——`cue` id（如 `M1`）与 gen id
   （如 `gen:mus.S2`）是两个命名空间，塞进同一个键要靠前缀猜，违反原则⑦）。

   读侧边界（U4 核实后定，U24 已接线，见 D90）：visual 槽位的 `{gen:}` 接受锁向 video 镜头
   （`shot:…`）或图片条目（`img:…`）的引用，按锁记录 `entry_ref` 的 id 前缀分辨；模型里
   `Visual` 的 `shot` / `image` 二选一，图片按 D91/D92 的口径进时间线。

**D22——`Generate` 写 `generators.yaml`（源描述是事实）与 `content.yaml` 的引用（选择是事实），
不直接写锁文件、不调网络、不生成字节。** 真正的生成/查找与锁定由 `clip resynth` 的通用化版本
（或同等手动触发命令）执行，与 tts 的分工完全一致：`Generate` 是意图决策，执行是另一条命令。
原则⑤、①：锁文件只记真实生成/查找结果，变更集不写锁——resynth 文件头注释的口径，升成通用规则；
换声音/选素材是意图决策，合成/查找是执行——决策与执行分开。

**D85——`{gen:}` 引用在 `load()` 时解析（U4 ②，已定 2026-12-02）：** `load()` 把 `{gen:}`
解析成 `ShotId`/`MusicId` 再进模型，`compile` 只认真实 id、不再解析一次（原则⑤：gen→条目
这条事实只有一个主人；compile 时再查 generators.yaml + 锁文件会让两处各解析一次）。
解析链：generators.yaml 条目的 `lock_ref` 指针（`locks/generate.lock.json#<gen: id>`）
→ 锁记录 → 锁记录的 `entry_ref`（锁定的库条目 id；解析以它为准，不以条目的 `candidate`
为准——`candidate` 是 commit 时的挑选，锁才是锁定后的事实）→ 库表（visual 只查 shots，
music 只查 music）。读盘口径：`SourceSet` 已有 `generators.yaml`（复用，不另发明 loader）；
`locks/generate.lock.json` 补进 `SOURCE_FILES`（最小的读入口，只读不写——写锁仍是
`clip execute` 的事）。懒读：只有 content.yaml 里真有 `{gen:}` 键时才读这两份文件，
没有的工程行为一字节不变。锁链缺任一环都拒绝编译并报清（gen id 不存在 / 未锁定 /
锁文件缺失 / 锁记录缺失 / 条目已删 / 指针格式不对），不静默当成普通镜头/配乐用——占位是
generators.yaml 里的状态、由 execute 写，load 不写占位；`{gen:}` 与 `shot:`/`cue:` 混写
（同一槽位两个键都给了）同样拒绝，不猜。`clip execute` 例外：它只读库（`p.media`），
不消费节拍，且它正是生产锁的命令——严格解析会死锁（锁还没造出来，load 先拒绝），所以它
走 `load_for_execute` 跳过 `{gen:}` 解析；跳过时槽位保留（补丁/规则按槽位寻址），shot/cue
填结构占位 id（候选条目；候选不可用时取库里第一条；库是空的才删槽位），占位只保结构、
绝不能当成解析结果用。模型里的 `Visual`/`MusicUse` 不变，仍是 `ShotId`/`MusicId`；
`{gen:}` 解析出的就是真实 id，走与直接写 `shot:`/`{cue:}` 完全相同的下游路径，不另造编译路径。
`entry_hash` 的规范化文本与哈希函数从 `clip execute` 原样搬进 `core-store`
（`entry_hash.rs`，唯一主人；哈希核改用 `canon::fnv1a64`，与 `generate::fnv_mix`
同一算法同一输出），execute 与 load 调同一个函数。原则⑤、⑦。

**D88——`{gen:}` 引用由 `clip execute` 在锁定成功时写进 `content.yaml`（写侧，已定 2026-12-03）：**
- 时机：Generate 当场写引用行不通——U4 读侧已定，未锁定引用在 `load()` 阶段直接拒绝编译（退出 2），而 Generate 按 D22 是只读的意图决策、从不写锁；当场写会让 Generate 之后、execute 之前的工程整体无法加载（propose 末尾的 `load(&out)` 校验失败、Web 视图打不开），一次 Generate 就打断所有后续操作。引用断言的是“槽位用已锁定的条目 X”，锁是这条事实的主人（原则⑤）；锁不存在时写引用等于写指向不存在事实的指针。所以引用只在锁落盘的同一刻写：execute 锁定成功后，同一趟把 `{gen: <gen-id>}` 写进条目 `slot` 指的槽位；写完后 load 立即可解析，中间态工程始终可用（原则⑦）。
- 形状：visual 槽位（`S2.b1.visual[0]`）把行内映射里的 `shot:` 原位换成 `gen:`，role/fit/from/len/brief 不动；music 槽位（段落 id，如 `S2`）写进该段落全部带 music 的节拍（gen_ref_cli 的口径：`gen:mus.S2 → M1（两处 music）`），各自 `cue:` 原位换成 `gen:`，fit/start/level 不动。`shot:`/`cue:` 与 `gen:` 二选一（U4 读侧混写拒绝），旧值不留槽位里，记进条目 `replaced`（见下）。非行内写法的槽位不猜，报错请人手动改（与 `edit_field` 的既有口径一致）。
- 旧值留档：execute 写引用时，把被换掉的旧 id 记进 generators.yaml 条目的 `replaced` 字段（地址 → 旧 id：visual 如 `{"S2.b1.visual[0]": "shot:B.3"}`；music 按节拍记，如 `{"S2.b1": "M1", "S2.b2": "M1"}`；槽位上原来就是 `{gen:}` 时记旧 gen id）。原则⑨：记忆存在工程里，换掉的东西可回溯、可改回。
- 冻结：visual 引用写进已冻结段落时，整条锁定跳过（不写锁、不删占位卡，reason 写明“段落已冻结，先解冻再执行”）——冻结段归 L1 所有，锁与引用是一次操作，写不进就不锁（否则锁了也落不了引用，二次 execute 又因“已锁定”跳过，引用永远落不了）；music 不冻结（D87/D-10），冻结段里的 music 引用照常写、改动即生效。
- image 写引用：U24 已接线（D95），image 条目锁定成功后引用照常写进 visual 槽位（`write_gen_ref` 的 "image" 臂，与 "video" 同款行编辑）。
- 槽位已不存在（Generate 之后槽位被删）：锁照常落（锁是对库条目的事实），引用跳过不写，reason 写明槽位不存在；不编造槽位。
- 写盘：content.yaml 行编辑（core-collab 的 yedit Doc，行内注释与未改动的键原样保留；generators.yaml 是机器文件、整文件重写，两者口径不同是既有事实）；只在真写了引用时才写盘；写函数内自验——重读改后文本确认目标槽位确为该 gen id，否则报错不写盘；不重跑严格 load（工程里可能另有手写的未锁定引用，重跑会把别人的错算到本次头上）。
- 幂等：已锁定条目再次 execute 时跳过；引用缺失时按 D104 补写（见下）。

**D104——已锁定条目再次 execute 时缺引用补写（D88 残留收口，已定 2026-12-04）：**
- 问题：已锁定条目再次 execute 时跳过、不补写引用——引用被手删后需重新 Generate 或手写（D88 既有残留，图片同款）。
- 定案：execute 第二遍（写盘遍）对 decide 判为“已锁定”跳过的条目，读 content.yaml 槽位现状再定：
  - 槽位无引用（只有 `shot:`/`image:`/`cue:`）→ 走 D88/D95 的 `write_gen_ref` 同款逻辑补写（`replaced` 照记：旧值是用户手写恢复的 id）；结果 outcome 记 `backfilled`（不是 `locked`，也不是 `skipped`），汇总行单列“补写引用 N 条”（JSON 同款 `backfilled` 计数）。
  - 引用已在且指向本条目 → 仍跳过幂等（reason“已锁定，引用已在”）。
  - 引用在但指向另一条目 → 跳过并报清“引用已指向 <other>，不覆盖”（原则⑤：槽位只有一个主人，覆盖会毁另一条锁）。
  - 冻结段 → 跳过（D88 同款：冻结段归 L1 所有，不写）。
  - content.yaml 读不到 → 跳过并报清；锁记录不在 `locks/generate.lock.json` 里 → 跳过并报清（不给指向不存在锁的引用补写，D85 的锁链口径）。
- 判定口径：以条目 `lock_ref`（非空）+ 锁记录仍在为准，不靠 decide 的 reason 文本（reason 是给人看的文案，不是机器判据）。
- 只读 helper：`gen_ref.rs` 新增 `read_slot_ref(content_text, kind, slot, section_beats) -> Result<Option<String>, String>`（纯读，不改文本）：video/image 读槽位行内映射的 `gen:`（有 → `Some(gen-id)`，只有 `shot:`/`image:` → `None`，槽位缺失/不是行内写法 → `Err`；混写 `shot:`+`gen:` 时以 gen 为准，引用在、调用方按“已在”处理）；music 读段落全部带 music 的节拍——都写了同一个 gen → `Some(gen-id)`，一个都没写 → `None`，部分写了或两个节拍写了不同的 gen（引用不一致）→ `Err`（不猜，调用方跳过报清）。music 需 `section_beats` 参数（引用按节拍存，不传节拍读不到）。
- 原则⑤⑨：槽位只有一个主人，不覆盖；补写是把工程的记忆修回与锁一致的状态（锁是事实，引用是锁的落点），不是新意图。

**D89——同槽位重复 Generate：新命中取代未锁定的旧条目（已定 2026-12-03）：**
- Generate 时，同一 slot 已有未锁定（`lock_ref` 为 null）条目、且本次新条目是 library_hit：旧条目 `status` 改为 `superseded`，其占位卡从 placeholders 表删除；已锁定条目不动（它是历史，引用可能还在 content.yaml 里；执行新条目会覆盖引用，旧 gen id 记进 `replaced`）。
- 本次新条目是 library_miss 时不取代（没挑出东西就没资格取代旧挑选；旧 hit 仍可执行）。
- 原则⑤：一个槽位的当前意图只有一个主人；旧占位卡留着会让 D27 出口检查永远拦住“正在生成中”，而新挑选已取代了它——取代后删卡，出口检查只认当前意图。execute 对 `superseded` 条目跳过（`status` 不在 library_hit/library_miss 之列，既有口径）。

**D99——`Op::Swap` 遇到 gen / image 槽位：拒绝，不正确处理（已定 2026-12-03）：**
- Swap 只写 `shot:`，它能换的只有普通 shot 槽位。槽位上写着 `{gen:}`（画面由已锁定的 Generate 条目决定，D88）或 `{image:}`（shot 与 image 只能写一个，D90 三选一）时，Swap 拒绝并报清，不碰槽位：gen 槽位拒绝文案写明“画面由已锁定的 Generate 条目决定”，fix 指引 `clip discard <gen-id>` 丢弃旧条目再重新 Generate；image 槽位拒绝文案写明“shot 与 image 只能写一个”，fix 指引 Generate image 或手动改槽位；已混写（shot + gen 同槽）同样拒绝不碰。普通 shot 槽位放行（行为一字不变）。
- 拒绝的落点：`guard_swap_slot` 在 `apply_one` 的 Swap 两处 `map_set("shot", …)` 之前调用（块式与行内式两分支都守），拒绝走既有 `rej()` 通道（code `invalid`，带 fix），与 D88 写引用、D95 image 臂的槽位形态口径一致——同一槽位事实只有一个主人（原则⑤），Swap 不能在不认 gen 引用的前提下把画面改掉；混写拒绝不猜（原则⑦）。
- 未采纳的建议（留档）：“Swap 正确处理 gen 引用”（把槽位的 gen 换成新 shot，同时把 gen 条目置 superseded）：这会让 Swap 同时改槽位、改条目状态、改占位卡——一个操作三个主人，D89 的取代规则只认“新 Generate 命中”一种取代路径；Swap 不走 Generate，不应有取代条目的权力。

**D101——“取消 Generate / 丢弃条目”正式命令 `clip discard`（已定 2026-12-03）：**
- 命令：`clip discard <DIR> <gen-id> [--json]`（`crates/clip/src/discard.rs`：纯函数 `discard_entry_text` + 命令入口 `discard_cmd`）。丢弃未锁定的 Generate 条目：条目 `status` 改 `discarded`（行保留，留审计痕迹，原则⑨），同 id 占位卡从 placeholders 表删除（否则旧占位卡永远拦 D27 出口，D89 同款道理）；`content.yaml` 不动（未锁定条目的 `{gen:}` 引用从未写进槽位，D88 只在锁定成功时写，所以丢弃无槽位可清）。
- 状态机（与 D89 一致）：未锁定 → discarded；已是 `discarded` 再次丢弃 → 幂等成功（不写盘，退出 0）；`superseded` 也可以丢弃（同一条“已不是当前意图”的终态）；已锁定（`lock_ref` 非空）→ 拒绝丢弃，退出 1（`EXIT_CONFLICT`，业务拒绝），理由写明“要换画面请重新 Generate，新命中会取代它”；条目不存在 → 退出 2。D89 的取代守卫同款补丁：取代只针对活条目（library_hit/library_miss），`discarded` 是终态，不再被重写成 `superseded`。
- 原则⑤⑨：一个槽位的当前意图只有一个主人，丢弃就是把“这个意图不要了”记进工程；行保留是记忆，不删行、不留无主占位卡。命令是 D88 残留“没有取消 Generate 的正式命令”的收口，也是 D99 拒绝文案里 fix 指引的落点。

**D90——图片槽位形态（U24 ①，已定 2026-12-03）：** visual 槽位仍走 `Visual`，`shot` 改为可空 + 另存 `image: Option<ImageId>`，两者恰好一个（load 时强制；混写、双空都拒绝，与 U4 的二选一口径同构，现在是三选一：`shot:` / `image:` / `{gen:}`）。直接写法也平行：槽位可直接写 `{image: img:sea}`（与 `{shot: …}` 对称）。`{gen:}` 指向图片还是视频，靠锁记录 `entry_ref` 的 id 前缀分辨（`img:` → 图片，`shot:` → 镜头；前缀是 id 命名空间本身，不是另造的标记，原则⑦不猜）。`{gen:}` 解析出的就是真实 id，走与直接写完全相同的下游路径（D85 口径不变）。原则⑤：一个槽位里 shot/image 二选一，事实只有一个主人。`load_for_execute` 的结构占位同款：图片 gen 引用占位填图片（候选图片；候选不可用时取库里第一张图；图片库与镜头库都空才删槽位）。

**D91——图片时长（U24 ②，已定 2026-12-03）：** 静帧没有天然时长，时长必须有显式主人：
- `fit: fill` / `bars`：图片是求解器的新 kind `VisualKind::Still`——对节拍自然长度贡献为 0（只贡献入画 offset），只填满节拍给出的空位（rec_len = slot，src_len = rec_len，1x 持有，永不 Short/Retime）；时长主人是节拍里的其他元素（旁白/视频镜头/固定长度），即原则⑥时间轴跟最不能伸缩的元素走。
- `fit: fixed` + `len`：时长主人是槽位的 `len`（显式事实），求解器按 Fixed(len) 走；图片可持有任意时长，have 检查永不触发（have 记为 len 本身）。
- `fit: rigid`：load 时拒绝并报清——rigid 的含义是“按素材原长播放”，静帧没有原长，写 rigid 是无意义的事实。
- 兜底：一个节拍里没有旁白、没有视频镜头、没有 fixed 长度——只有 fill 图片时，时长无人定（求解器 body 会是 0，图片会被静默丢掉）→ load 时拒绝并报清“至少一个图片槽位用 fit: fixed + len 定时长，或加旁白/视频镜头”。原则⑤⑦：不让无主人的时长静默归零。
- 授权失效的图片（`authorized == Some(false)`）在 load 时直接拒绝（与视频的编译期 `replace_needed` 不同——图片没有考试要求的冲突流程，fail fast 并报清；Generate 的 `lookup_images` 本来就硬过滤授权失效，直接写是唯一能把它带进槽位的路）。

**D92——图片的编译与导出（U24 ③，已定 2026-12-03）：**
- `VisualKind::Still`（core-solver 新增）：`locked_len` → None（不决定节拍长度）；`fill()` → rec_len = slot、src_len = slot、FillKind::Exact（1x 持有）；`elastic_max` 的 fit_all 跳过 Still（静帧不限定拉伸上限）；`elastic_natural` 里 Still 按 have=0 计（只贡献 offset）。
- assemble：image 槽位分支——src 取图片 src，src_in = 0，src_len = rec_len；跳过可剪点吸附（无 cut_points）与 visual_shortfall（静帧永不缺）；`Clip` 补 `image: Option<ImageId>` 字段（与 `shot` 平行；timeline.json 不序列化它——`to_json` 本来就不含 shot；`shot_pos` 只按 shot 匹配，图片片段不参与事件/标记锚点解析，图片本来就没有事件/标记）。
- OTIO：不改——导出只读 timeline.json 的通用 Clip 形状，图片片段就是一条 `src` 指向 .jpg、source_range.start=0、duration=rec_len 的 Clip.2（OTIO 读端按整段媒体理解；available_range 本来就不写）。验证：OTIO 可读回。
- 冻结：`shot_of_clip` 旁另建 `image_of_clip`（clip id → ImageId）；冻结比对：图片片段比 `p.media.images[image].src` 与快照 src，不一致 → `frozen_visual_changed`，槽位被删 → `frozen_visual_missing`（与视频同一对警告码）；冻结快照本身不存 image id（与不存 shot id 同款）。freeze() = load + compile，同一条路径，图片片段自动进快照。
- 补丁与规则：Trim op 拒绝图片槽位（静帧没有媒体窗口可修整；改时长用 fit: fixed + len）；CutIn/CutOut 补丁与强拍吸附的 cut_in 对图片片段按静帧语义执行（rec_in/rec_len 动，src_in 恒为 0、src_len = rec_len，窗口恒为整图）——手写 overrides 与规则仍可作用于图片片段，但不产生无意义的 src_in。

**D93——图片的召回与反向检查（U24 ④，已定 2026-12-03）：** 现状已够，不补：
- 库查找：`lookup_images`（确定性文本匹配 + 硬过滤：authorized、risk unknown、景别明确冲突、缺描述），与 `recall()` 的 ShotView 路平行但不复用（U3 定案见 D94）。
- 反向检查：D66/D67/D68 已实现（`compare_image_desc`，已校准阈值 650‰（D103，U20 已结掉；D97 的 300‰ 是字符级 Levenshtein 分数的阈值，已作废），execute 时跑；景别冲突拒绝，其余低于阈值降级警告）。
- `clip find`：已接图片候选（D105，见下），“镜头专用”口径作废。find 默认 clean/attribution 的口径在图片路同样适用——图片侧 risk unknown 默认过滤（D32/D36 同款）。
- 向量：图片向量已进 vectors.bin（D102，见 §7.7）；`lookup_images` 仍是纯文本匹配（Generate 的 lib-image produce 用），向量召回走 `clip find`（D105）。

**D94——U3 定案（图片库不复用 `recall()`，已定 2026-12-03）：** 静帧不进 `media/index.yaml` 的 shots 表（不造假镜头/假向量）；独立 `media/images.yaml`（描述四字段 + 尺寸 + 授权档）+ `media/vectors.bin` sidecar（键是图片 id，将来由 embed 填）+ provenance 表管风险。查找走独立的 `lookup_images`（确定性文本匹配），不走 `recall()` 的 ShotView/向量/时间/规则四路。原则⑤：图片库与镜头库是两个事实主人，各自有自己的索引与查找；原则③：描述一次入库永久复用（`lookup_images` 读 desc，不重新描述）。U3 结掉。

**D105——`clip find` 返回图片候选（D93 残留收口，已定 2026-12-04）：**
- 定案：`clip find` 除镜头外返回图片候选，与镜头候选同一列表。`lookup_images` 与 `recall()` 平行不复用是 D94 已定口径——find 侧图片召回是第三条独立路，不复用 `recall()`，也不动 `lookup_images`（Generate 的 lib-image produce 继续用它）。
- 图片召回（两路，无时间/规则路——图片无时间线邻居）：向量路——整描述余弦 ≥ 0.55（`IMAGE_VECTOR_MIN`，= `TIER_HIGH_MIN`；校准见下）；实体路——查询归一化子串命中描述文本（`lookup_images` 同款 hay：主体/动作/环境/景别拼起来的归一化文本）。分数口径与镜头侧一致：有向量比对时 score 就是余弦（无论是否进了向量路），无向量比对时为 0.0；档位同款阈值（高 ≥0.55、中 ≥0.40）。
- 合并排序：镜头与图片同一列表，按分数带交错合并——分数带（`floor(score / SCORE_BAND)`，与镜头侧 `score_band` 同款）高者在前；带相同则镜头在前（图片是补充材料）；各自内部顺序不变（镜头侧的原有排序一字不动）；截断 `n` 在合并后做（各自先截到 n 不影响合并后的 top n：落在各自第 n 位之后的元素进不了合并后的前 n 名）。
- 风险口径与镜头侧一致：默认只返回 clean/attribution（D32/D36/D46 同款，unknown 默认不进；缺 provenance 行默认隐藏并 warning）；`authorized == Some(false)` 硬过滤（`--include-unknown` 永远不解除）；`--include-unknown` 语义与镜头侧一致。
- 输出：JSON 候选加 `"kind": "shot" | "image"`；图片候选字段 image/desc/src/risk/source_platform/attribution，duration_s 为 null；人类文本以 `[图片]` 标记；查不到时文案改为“没有找到候选镜头或图片”。
- 阈值校准（D105，2026-12-04，U20 同款语料；2026-12-04 样本扩充后见 D114）：整描述余弦——匹配 10 对 [0.836–0.936] 最低 0.836，跨事件 58 对最高 0.492、p50 0.418；≥0.55 时跨事件误召回 0/58、匹配召回 10/10；同事件不同镜头 0.688–0.884（同一事件，不是误判）。下限 0.55 取 `TIER_HIGH_MIN`（不另起一个数），落在间隙 (0.492, 0.836) 内。扩充后（D114）：匹配 25 对最低 0.750、跨事件 440 对最高 0.646，≥0.55 时误召回 24/440、但全部排在真匹配之下，0.55 维持（下限的活是截长尾、精度由排序保证）。校准脚本与完整报告见 `~/workspace/clip-acceptance/u102-calibration/`（`u102-calibrate.py` + `CALIBRATION-REPORT.md`，与 D103 同一份报告；扩充见 `CALIBRATION-SUPPLEMENT-2026-12-04.md`）。
- 原则①⑦：图片与镜头分数同是余弦、才可比（不可比的分数硬排一列是假排序）；图片是补充材料、带内镜头优先，是“镜头为主、图片为辅”的显式口径，不是默认。

**D95——写侧衔接（U24 ⑤，已定 2026-12-03）：** execute 的 D88 写引用对 image 放开：`write_gen_ref` 加 "image" 臂，与 "video" 同款行编辑（旧键以槽位现有的为准：`shot:` 或 `image:` 原位换成 `gen:`，kind 只决定 gen 指向镜头还是图片）；冻结段 visual 整条跳过的口径对图片同样适用（decide() 的冻结检查本来就含 image）；`replaced` 记旧 shot id（与 video 同款）；rigid 槽位拒绝锁定（decide() 里查槽位 fit：image + rigid → Refused，理由写明“图片没有天然时长，fit: rigid 不适用，改 fit: fixed + len 或 fit: fill”——与冻结检查并列，锁定的最后一道门）。

**执行命令 `clip execute`（U22 已定，2026-12-02 落地）**：上面说的“同等手动触发命令”就是它。

- 用法：`clip execute <工程目录> [--id <gen-id>] [--json]`。`--id` 只执行指定的一条，
  缺省执行全部待执行项；`--json` 输出同款 JSON（`{status, results[{id, kind, result, reason}],
  locked, skipped, refused}`）。
- 输入：工程目录下的 `generators.yaml`（commit 后已落盘）+ 工程索引
  （shots/music/images/provenance/sources，复用现有的 `SourceSet` + `load` 读盘入口，
  不另发明 loader；锁定成功时把 `{gen:}` 引用写进 `content.yaml` 对应槽位（D88，写侧 lane 落地；此前不读不写）。
- 按 `status` 分流：`library_miss` 跳过（占位卡已是 library_miss，不动它、不写锁）；
  `library_hit` 且 `lock_ref` 已非 null 跳过（已锁定，本次不写任何东西，幂等）；
  `library_hit` 且 `lock_ref` 为 null 跑反向检查，通过/警告后写锁；
  `tts` 条目跳过（走 `clip resynth`）；`chart` 条目跳过（未接入插件，D82）。
- 写三处：① `locks/generate.lock.json` 新增一条锁记录（已存在则合并，未动条目逐字节不变，
  字段表见 §5.2）；② 条目 `lock_ref` 写成指针 `"locks/generate.lock.json#<gen: id>"`；
  ③ 该 gen id 的占位卡从 placeholders 表里删掉（已解决，不再是“未解决的占位卡”，
  D27 的出口检查读的就是这张表）。写盘走 core-store 的 `write_generate_lock`
  （仿 `write_tts_lock`）：`write_edited` 拒绝写 locks/，变更集绝不能写锁。
- 反向检查接线（`generate_check.rs` 的纯函数）：image 按 D66/D67/D68 字段比对
  （阈值用已校准 650‰（D103），见 §8.3）；video 不新增检查（D70），只验条目仍在库里；
  music 节拍用 `check_music_beats`（所需小节数从 spec duration 下限推导），
  响度按 D63/D64 读入库存量分档（已校准常量 D96，见 §8.2）。
- 检查不通过的分档：image `HardFilter`（景别明确冲突）与 music 节拍 `Rejected`
  （小节数不够）**拒绝锁定**——不写锁、不删占位卡，占位卡 reason 更新为失败理由
  （state 保持 generating），check 记录写进条目（条目加 `check` 字段，`lock_ref` 保持 null），
  再次执行得同一结果、文件不再重复写；image `Demote`（总分低于阈值或景别相邻一档）
  **警告后继续锁定**（D68/D10），锁记录的 check 里写明低了哪一字段与数值；
  music 响度 NotMeasured 记 Incomplete，**不阻塞锁定**；video/music/image 任一
  kind 的条目已不在库里时**拒绝锁定**，占位卡 state 改为 `stale_ref`、reason 写“库条目已删”
  （§5.2 漂移处理：占位卡 + 待决，编译不阻塞）；锁定时 provenance 缺行**拒绝锁定**
  （命中本应有 provenance 行，缺行是数据损坏，不编造快照）。
- 确定性：除 image 检查的 spec 向量外不调网络（D103：spec 字段向量在检查时一次批量
  embed；无密钥/调用失败时向量记 None、检查降级警告，仍锁定）、不读时钟、不写时间戳；锁记录里不含时间、路径以外的过程量。
- 退出码：全部条目处理完即退出 0（refused/skip 是记录在案的结果，不是错误，
  仿 find 的退出码 0 口径）；工程目录无效、generators.yaml 损坏等才按既有口径报错
  （format 2 / internal 3，仿 `resynth_cmd`/`find`）。没有 generators.yaml 的工程：
  退出 0，注明“没有待执行的 generate 条目”。

### 4.5 导出时自动拼署名清单（D116）

**D116——`clip export` 在写 `export.otio` 的同时写 `build/attribution.txt`（U16 已定
2026-12-04）：** 选 export.otio 同目录的 attribution.txt，不选时间线元数据：署名清单是给人
（发布时贴进视频描述）看的文本，不是给机器读的时间线字段；塞进 OTIO 元数据里人还要再导一遍才
看得到，多一道工序（原则①：清单的读者是人，就写成人直接能打开的文本文件）。内容按编译出的
时间线里**实际用到**的 src（片段的 `src` 字段去重排序）对 provenance 表拼：clean 素材不列、
attribution 素材必列（一行一条：`src | 署名串 | license | source_url`）、unknown 素材标
“来源不明，需人工复核”（缺行也算 unknown，D31，不编造来源）；`gen/` 下的合成产物（TTS 音频
等）是本工程自己产的、没有外部来源，不进清单。`--out` 改路径时 attribution.txt 跟 .otio 走
（同目录）。清单与 .otio 是同一次编译结果，写盘点在 D27 出口检查通过后、与 .otio 同一批写盘；
Web `/api/export` 只返 OTIO 字节流；署名清单另开 `GET /api/export/attribution.txt` 单独下载（见 D128）。原则⑤：署名串的主人是
provenance 表（collect 时写下的 attribution 字段），导出只照抄、不重写、不编造。

## 5. 锁定与换服务商

### 5.1 已锁定素材换服务商不被覆盖

§8 原文：“换服务商不会自动覆盖已锁定的素材。”落实成三条规则：

1. **换服务商本身不是重新生成的触发条件。** 触发重新生成的只有两件事：源描述/参数变了（指纹变了），
   或人显式要求重新生成（`--force` 或新的 `pick`）。只改 `voices.yaml` 里的 provider、只换包的 `id`、
   只升级模型版本但指纹算法未变，都不触发。——resynth 的现状就是这条规则的实例：指纹只含模型、
   音色、语速、文本，provider 名字不在指纹里；改 provider 不改指纹 → 命中缓存 → 不重新合成。
2. **锁记录里记生产者。** 每条锁记录写 `provider`（包 id）+ `model`（模型 id+版本）+ `fingerprint`。
   换服务商后，旧锁记录的生产者字段与当前包不一致是**正常状态**，不是错误，不触发任何动作；
   它只是审计信息（这份资产是谁生产的）。
3. **新服务商只服务新槽位。** 换服务商后新增的 `Generate` 走新包；已锁定的槽位继续用旧产出，除非人显式
   对该槽位重新生成。重新生成时旧产出文件不删除、不覆盖：新产出写新路径（或新锁条目版本），旧的进历史，
   删除由人决定。

**D23——服务商切换永不自动失效旧锁；失效只由指纹变化或人的显式重新生成触发。**
原则⑦、⑨：换配置不悄悄改成片；锁就是记忆，换服务商不是失忆的理由。

### 5.2 库查找命中的素材锁定什么：引用，不复制

两种选择：

| 方案 | 锁什么 | 优点 | 缺点 |
|---|---|---|---|
| **A. 锁库条目引用（首推）** | 锁记录 = `{entry_id, library_version, entry_hash, pick, 来源元数据快照（source_url/author/license/attribution/risk，8 字段全量）}`；文件本身不复制，编译时按 `entry_id` 从库里取 | 零重复存储；一条事实只有一个主人（库是主人，工程只是引用者）；库条目描述改进（如 VLM 重跑写了更好的描述）后，未锁定的挑选能立即受益 | 库条目被删/被改后引用会漂移，需要漂移检测与处理（见下）；工程文件夹单独拷贝走时，锁记录指向的库不一定跟着走（跨工程复用时要另行处理，见 U6） |
| B. 锁一份复制 | 命中时把文件拷进 `gen/`（如 `gen/lib-<entry_id>.mp4`），锁记录与 TTS 同形（锁产出本身） | 工程自包含，库删了也不怕；备份简单（§8 随机型资产要备份的口径直接适用） | 两份拷贝会漂移（库里修了描述、换了授权档，工程里的拷贝还是旧的）；库是图片/视频大文件时重复占用磁盘；授权变更（如某条从 clean 降成 unknown）无法被工程感知 |

**D24——库查找命中锁引用（方案 A），不复制文件。** 原则⑤：库条目是事实，工程里的锁只是引用；
复制会造出第二个主人。（与 design.md §3.1“只引用，不复制”的口径一致；但 §3.1 的规则写在格式原则里、
约束的是层与层之间的引用，ingest 把文件复制进 `media/` 的做法与它的关系见未决 U19——本决策的原则
依据是⑤，不依赖 §3.1 的解读。）

**漂移处理**（引用方案必须配的机制）：锁记录里记 `entry_hash`（条目内容哈希，复用 `desc_hash` 的思路：
描述文本 + 文件内容哈希）；编译时比对——哈希一致 → 正常用；哈希变了（描述改了或文件换了）→
非阻塞待决项“库条目已变，锁定的仍是旧版引用”，选项：[继续用旧版引用（以锁记录里的快照为准）/
跟随新版 / 重新挑选]，默认继续用旧版（惯性，design.md §5.8）；条目被删 → 占位卡（见 §6.1）+
待决项，编译不阻塞，导出阻塞（见 D27）。

**D86——漂移只记 warning，不阻塞；“继续用旧版引用”的精确含义（U4，已定 2026-12-02）：**
`load()` 解析 `{gen:}` 时重算当前 `entry_hash` 与锁记录快照比对；不一致 → 记一条 warning
（`gen_entry_drifted`），编译继续。解析结果不变——仍是锁定的 `entry_ref`，不重新挑选、
不跟随新版（§5.8 惯性；D24 锁的是引用不是复制，库里没有旧版拷贝可回退，“旧版”就是锁记录
里的快照与 `entry_ref` 本身）。警告通道：`load` 本来没有 warnings 通道，`compile` 的报告
已有 `warnings` 数组——复用它，不另造输出面：`Project` 加 `warnings: Vec<LoadWarning>`
（code/file/at/message，与 `LoadError` 同形但不阻塞），`compile()` 并进报告 `warnings`
（load 的警告排在 assemble 的警告前面）。锁记录缺 `entry_hash` 时无法判定漂移，另记一条
`gen_entry_hash_missing` 警告后继续（不报错——快照缺失是锁不完整，不是引用失效）。
条目被删与漂移不同：被删在 load 阶段拒绝（编译出的时间线会引用不存在的条目，比放过更诚实；
§5.2 原文“编译不阻塞”指的是占位卡 + 待决项的处置——那是 execute 发现删除时写的
`stale_ref` 占位卡的口径；load 在编译入口遇到已删的锁定引用，拒绝是诚实的——见 U4 ③的
核实注记）。原则⑧、§5.8。

**锁记录字段表（U22，2026-12-02 已定）**：锁文件 `locks/generate.lock.json`，与 TTS 锁同族形状
`{"entries": {"<gen: id>": <记录>}, "format": 1}`，pretty JSON + 末尾换行；`lock_ref` 是
generators.yaml 条目里的指针字符串 `"locks/generate.lock.json#<gen: id>"`，记录本身只存锁文件里。
类型是 `core-collab::generate::LockRecord`（`provider`/`model`/`fingerprint`/`kind`/`slot`/
`entry_ref`/`created_by` 七个原有字段 + 以下五个 U22 扩展字段）：

| 字段 | 取值 | 说明 |
|---|---|---|
| `provider` | 包 id（如 `lib-image`） | 生产者（§5.1） |
| `model` | 条目 `fingerprint` 的 model 段，即包 id（如 `lib-image`；lib-music 无模型，生产者就是确定性筛选本身，不编一个模型名） | 与指纹的 model 段一致 |
| `fingerprint` | 条目的指纹（`{包 id}:{h:016x}`） | 解析产物（§2.3） |
| `kind` / `slot` | 条目的 kind / slot | 锁定的 kind 与槽位 |
| `entry_ref` | 命中的条目 id（如 `img:factory`、`shot:D.1`、`M1`） | 锁引用（D24），不复制文件 |
| `created_by` | 占位卡里的 created_by，没有则 `"human"` | design.md §3.1 的 by 口径 |
| `entry_hash` | FNV-1a hex，对条目索引记录 + 其 src 内容哈希（`media.sources` 表）做规范化哈希，确定性可算 | 漂移判定只看它 |
| `src_hash` | `media.sources` 表里的 src 内容哈希（D115，U6：跨工程重找的键） | 锁定时写下；旧锁缺失即 `None`、无法重找 |
| `src_in` / `src_out` | 视频窗口（flicks，D115） | 同一文件多镜头时消歧；非视频条目为 `None` |
| `library_version` | FNV-1a hex，对 `media/index.yaml` 字节 + 有 `media/images.yaml` 时其字节做哈希 | 只作审计，不做漂移判定 |
| `pick` | 条目的 1-based pick | 选过的就是事实 |
| `provenance` | 该 src 的 8 字段快照 + 有 `content_id` 时带上 | 主人是 provenance 表，锁里只存快照；若 src 无 provenance 行则拒绝锁定、不编造 |
| `check` | 本次反向检查记录：kind、结论（pass / warn / incomplete / refused）、数值、理由 | 检查结果写进锁记录（锁定成功时）或条目 `check` 字段（拒绝锁定时），不只打印终端 |

**执行时漂移注记（2026-12-02 执行命令 lane）**：`execute` 锁定时只认两件事——条目还在库里
（`p.media.shots/images/music` 有该 id）且 provenance 行在；`entry_hash` 与 `library_version`
只记录、不参与本次锁定与否的判定（漂移的“比对与待决”发生在编译时，不在锁定时；锁定时重算
哈希会把“库变了”误读成“这次锁错了”）。条目已不在库里 → 拒绝锁定，占位卡 state 改为
`stale_ref`、reason 写“库条目已删”（编译不阻塞，导出阻塞，D27）；`entry_hash` 变了但条目还在
→ 本次仍锁定（锁的是当前条目），变化留给编译时的漂移比对。

**D115——锁引用跨工程复用：按内容重找，不打包文件（U6 已定 2026-12-04）：** 工程文件夹单独
拷贝、或库迁移到另一台机器时，`entry_ref` 指向的库可能不存在。选 (a) 按内容重找，不选 (b)
导出/拷贝时打包引用的文件：(b) 要把“工程文件夹”变成“工程 + 素材包”两种形态，拷贝的语义从
“复制一个文件夹”变成“复制 + 打包 + 解包时重建引用”，多一套打包格式与版本口径；(a) 只在锁记
录里多记三个字段（`src_hash` + 视频的 `src_in`/`src_out`），重找是纯函数比对，不动文件、不动
格式（原则①：不造新概念；原则⑦：重找规则确定、可预测）。命令是显式的 `clip relink <DIR>`
（不在 load 时自动改——自动改会让“打开工程”这一读操作悄悄写锁，违反原则⑦可预测）：逐条
锁记录处理——引用还在且哈希一致 → 不动；引用还在但哈希变了 → 漂移，不归 relink 管，只报数、
不动；引用不在了 → 按 `src_hash` + kind（+ 视频的 `src_in`/`src_out`）在当前库里找，唯一命中
才重绑（`entry_ref` 改新 id、`entry_hash` 按新 id/src 重算、`generators.yaml` 的 `candidate`
同步改新 id——execute 读它解析，不改则下次 execute 仍按旧 id 找、仍断链），零命中/多命中/旧锁
无 `src_hash` 都干净报错、不静默错锁，锁文件原样不动；`library_version` 保留锁定时的值（审
计用：锁是何时对哪个库版本建的）；`src_hash` 重绑前后值相同（它就是匹配键）。退出码：有条目
仍断链（找不到/多命中/无 `src_hash`）时退出 1，否则 0；漂移条目不影响退出码。幂等：已绑好的
条目不动，二次运行无变化时不写任何文件。

### 5.3 确定型（图表/地图）只存源描述的含义

§8 分类表：确定型（图表、地图动画、字幕卡）“只存源描述，产出是可丢弃的缓存”。展开成三条可执行的含义：

1. **锁文件里没有确定型的产出条目。** `generators.yaml` 里的源描述（数据 + 样式参数 + geo-base
   插件版本）就是全部事实；产出文件（如渲染出的图表 PNG/地图视频）只放 `build/` 或 `gen-cache/`，
   删除后编译时按源描述重算，逐字节一致（要求 geo-base 插件本身是确定性的：同一源描述 + 同一插件版本
   → 同一产出；插件版本写进条目，版本变了重算并报告，不静默沿用旧缓存）。
2. **确定型产出不进备份。** 备份只备源描述与锁文件；产出丢了能重算，备它等于备编译缓存。
3. **确定型没有 `pick`。** 同一源描述只有一个正确产出，没有变体可挑；`variants` 对确定型无意义，传了就忽略并注明。

**D25——确定型包的 `lock_mode` 是 `description`：锁 = 源描述本身，不另建锁记录；产出是缓存，不是资产。**
原则②、③：图表的意义全在数据里，像素只是执行结果；确定型产出没有“看”的成本，重算免费，
所以不需要锁产出。

### 5.4 冻结段里的 `{gen:}` 引用（U4 ③，已定 2026-12-02）

**D87——冻结时解析进快照；冻结后改动不生效但要报清。** `frozen/<段落>.json` 存的是冻结时已排
好的片段（带 `src` 文件路径与来源的已解析片段），不存 `{gen:}` 引用、也不存 shot id——
`freeze()` = load + compile，冻结时 load 已把 `{gen:}` 解析成真实 id 再进模型（D85 的同一条
解析路径，不另设冻结专用解析）；冻结时解析失败 → load 报错 → freeze 拒绝并报清（已有行为，
测试覆盖）。冻结后 content.yaml 里的 gen 引用被人改了：load 仍按同一条路正常解析（原则⑦：
一个解析路径，不为冻结另造分支），但画面与时间以冻结文件为准——改动不生效。改动可被检出：
编译的 assemble 阶段把恢复出的镜头的 `src` 与冻结片段存的 `src` 比对——不一致 → 警告
`frozen_visual_changed`（画面仍是冻结时的）；槽位被删了 → 警告 `frozen_visual_missing`。
音乐不同：音乐不冻结（D-10），冻结段里的 music 引用仍读 live content.yaml，改动即生效，
不警告。冻结段解析失败仍拒绝（不是 warn+丢槽位）：`shot_of_clip` 与 `place_music` 要靠
恢复出的 id 定锚点/放音乐，丢槽位会谎报锚点或丢掉冻结音乐；且冻结 JSON 里不存 shot id，
load 无法靠“与冻结时 id 比对”发现引用被改过——编译时的 `src` 比对就是可算的版本。
原则⑦、⑤、⑧。

## 6. 占位卡与成本预估

### 6.1 占位卡：何时出现、长什么样

§8 原文：“还没生成完的素材显示为占位卡，不阻塞人剪辑；生成前先预估成本。”出现时机（四种，缺一不可）：

| 时机 | 状态字段 `state` | 说明 |
|---|---|---|
| `Generate` 已接受，生成/查找还没跑完（异步生成，如 Wan 3.0 一镜 1–2 分钟） | `generating` | 占位卡显示进度（variants 已完成数/总数）；人可继续剪辑其他部分 |
| `Generate` 已接受，库查找已跑完但没命中 | `library_miss` | 占位卡显示“库里没有”+ 召回统计 + 两个按钮：[换描述再找] [等以后接生成服务商]；不阻塞剪辑 |
| 已锁定的引用漂移/丢失（§5.2：库条目被删或哈希变了） | `stale_ref` | 占位卡显示旧版快照信息（来源元数据还在锁记录里）+ 待决项链接 |
| dry-run 预览（`propose` 默认 dry-run，design.md §12.3） | 不建占位卡 | dry-run 只给成本预估（见 §6.2），不写 `generators.yaml`、不建占位卡——预估不是承诺 |

占位卡的形状（字段，脚本视图与时间线视图共用同一份数据，渲染各异）：

```yaml
placeholder:
  id: gen:img.S2.1          # 与正式资产同一 id，生成完后原地替换，不换 id
  kind: image
  state: generating | library_miss | stale_ref
  spec_summary: "废弃的工厂，远景"   # 源描述的一句话，供人一眼认出这是什么
  package: lib-image | gen-flux3-klein   # 正在跑（或已跑过）的是哪个包
  progress: {done: 1, total: 3}     # variants 进度；库查找时 total=1（一次召回）
  est_cost: {amount: 0.009, currency: USD, formula: "单价 1K $0.009 × 1 张 × variants 3"}  # 见 §6.2
  reason: "…"               # library_miss / stale_ref 时的详细原因（含召回统计）
  created_by: human | ai:<name>    # design.md §3.1 的 by 口径
  fallback: "继续剪辑其他部分"      # 人下一步能干什么，不许只写“等待”
```

时间线渲染：占位卡按槽位估算时长画一块带斜纹的块（硬元素画实心、弹性元素带伸缩纹理的既有口径，
design.md §10：占位卡是第三种纹理——斜纹 + 虚线边），时长取自 slot 的 `dur` 或 TTS 的锁文件旧句长；
时长未知时按 `fit: fill` 的弹性画，不写死数字。

**D117——占位卡在时间线/脚本视图里的具体渲染（U8 已定 2026-12-04）：** §6.1 只定了字段与纹理
方向，三点渲染口径如下。**明确说明：这三点没有 §1 原则可推导，按界面惯例定，不硬编原则依据。**
- 第一帧画面：画 spec 一句话（`spec_summary`），不画纯色块、不画生成图。纯色块不告诉人“这里该是
  什么”，等于把信息藏起来；生成图没有服务商可接、现画一张假图会冒充真素材（与“占位卡不冒充正式
  资产”冲突）。中性灰斜纹底（`tl-clip.ph`）+ 种类标签 + spec 一句话，第一行即认得出这是什么。
- 时长未知时块画多长：按槽位节拍的 body 时长画（求解器已算出的节拍时长），不是估计的生成时长。
  生成物的时长在生成前本来就不知道，编一个数就是假数据；节拍 body 是“这个槽位在成片里占的位置”，
  块画在那里、占那个宽度，生成物到位后 execute 换成真片段、块消失。画面槽位 `S2.b2.visual[0]` →
  V1 轨（`visual[1]` 及以上 → V2 轨），配乐槽位（段落 id，如 `S2`）→ A2 轨、跨度为整段；槽位解析
  不出来时不画时间线块（脚本视图里仍有卡，不静默丢信息）。
- 手机小屏（≤640px）只留脚本视图时的折叠形态：时间线本来就隐藏（阶段 4 硬约束），占位卡只在脚本
  视图里出现，折叠成一行（种类 + spec 一句话 + 状态），包/原因/下一步等细节隐藏（`.ph-card
  .ph-detail` 在 ≤640px 下 `display: none`）。脚本视图里占位卡是挂在所属节拍下的 inline 卡（画面
  槽位挂节拍下，配乐槽位挂段落末尾），与旁白 textarea 同列，不另开视图。
- 数据：`GET /api/project` 另给 `placeholders` 数组（每条含同 id 的 generator 条目的 `slot`，无表
  时为空数组，不拖垮主接口）；渲染只读它，不另开接口。

**D26——占位卡与正式资产共用同一个 `gen:` id；生成完后原地替换 id 不变，下游引用
（content.yaml 里的 `{gen: …}`）不需改写。** 原则⑤、⑧：ID 永久有效、不复用（design.md §3.1）；
人不应该为“占位变正式”再改一次引用。

**D27——占位卡永不阻塞剪辑与编译，只阻塞导出。** 剪辑（改 L2/L3/L4、跑求解器）全程无视占位卡；
导出时遇到未解决的占位卡（`generating` 除外——生成中的导出应等待或明确提示）报阻塞冲突，选项：
[等生成完] [先导出无占位部分] [删占位改用其他素材]。原则⑧、design.md §11.5：不阻塞人剪辑
（§8 原文）；占位是未完成的工作，不是错误，所以平时非阻塞、出口处才阻塞。

**D27 接线（2026-12-02 D27 lane）：** 出口检查只读 `generators.yaml` 的 placeholders 表，
唯一入口 `core_collab::placeholders_unresolved`（原则⑤）；共用 `crates/clip/src/export_guard.rs`
的 `ExportGate`（Open / Blocked / Waiting），CLI 与 Web 同一个 gate、同一种 JSON 形状（原则⑦）。
检查点在编译成功后、写盘前：CLI `clip export` 在 `export_cmd` 里 compile 成功后、写 `build/` 前拦；
Web `GET /api/export` 在 `export_route` 里 compile 成功后、`export_bytes` 前拦。编不过的工程仍按
既有口径报格式错误（CLI 退出 2、Web 500），不被本检查盖掉——未锁定的 gen 引用进不了 compile
（load 阶段直接拒绝），gate 拦到的都是还没接进 `content.yaml` 的未完成工作。
- 阻塞（任一张 `library_miss` / `stale_ref`）：CLI 默认退出码 1（`EXIT_CONFLICT`，仓库既有的
  “业务拒绝”类退出码，见 `main.rs` 头注释）；`--json` 输出 `{"status": "export_blocked",
  "code": "unresolved_placeholders", "message", "fix", "unresolved": […], "options": […]}`；
  Web 返回 409 Conflict + 同形状 JSON（`status`/`code`/`message`/`fix` 与 `Reject::to_json`
  同键），不带 `Content-Disposition` 下载头、不冒充 octet-stream。报错列出每张卡的 id、kind、state、
  spec_summary、fallback，再给三个选项。
- 等待（只有 `generating`）：同样拦下（CLI 退出 1、Web 409），但文案不叫“阻塞”，叫“正在生成中，
  导出请等生成完”；JSON 的 `status` 为 `export_waiting`、`code` 为 `generation_in_progress`。
  `generating` 与 `library_miss`/`stale_ref` 混在一起时按阻塞算，不按等待算。
- 放行：`clip export --exclude-unresolved <工程>`（显式 flag 才放行，不默认、不静默）。放行时导出的
  OTIO 就是当前编译出的时间线本身：未锁定的 gen 引用进不了 compile，占位槽位本来就不在时间线里，
  所以不剔除、不留空；flag 只是人对“还有未完成的工作”的显式确认。Web 侧没有等价 flag（GET 下载
  无处传 flag），要放行走 CLI。
- 考试路径不接 hook：`exam.rs` 从不调 `otio::export_bytes`、不写 `export.otio`，没有导出出口。

**D27 残留（U4 lane 交接，2026-12-02；已结，2026-12-02 D27 lane）：** 本 lane 没有把任何“未解决”状态记到持久位置——
未锁定的 gen 引用是 load 阶段的编译错误（不落盘、不进队列），漂移只以 `gen_entry_drifted`
warning 的形式出现在编译报告 JSON（`build/solve_report.json` 的 `warnings` 数组，code 字段可查）
里——那是构建产物，不是持久记录。**D27 的出口检查仍只读 generators.yaml 的 placeholders 表**
（`placeholders_unresolved`），读不到本 lane 的任何状态。漂移口径已定，选②——不阻塞
（用户 2026-12-02 点选，D27 lane 结掉本残留）：编译已放行（带警告）、时间线用的是锁定的旧版
引用，导出时不因为报告里有 `gen_entry_drifted` 警告而阻塞。理由：漂移在编译时已按 §5.8 惯性
默认处理，导出的时间线就是锁定版本，一致；出口检查只认 placeholders 表，不读构建产物
`build/solve_report.json`，不引入报告时效口径。①（阻塞）未采纳：要读构建产物就得先定报告的
时效口径，多一套概念，且同一事实（漂移）在编译时已警告过，出口处再问一次是重复打扰（原则⑧）。
另：锁后删除在 load
阶段已拒绝（编译不出时间线），没有新产物可导出——这一路的出口阻塞是天然成立的，不用 D27
再兜。

### 6.2 dry-run 成本预估的输出形状

`gen_estimate`（现状只算 tts，见 §4.1）扩展成按 kind 分流的统一形状。顶层不变
（`propose` 默认 dry-run 的返回格式，design.md §12.4），`items` 每项：

```json
{
  "items": [
    {
      "kind": "tts",
      "slot": "n:S2.1",
      "status": "cached | needed | failed",
      "detail": "…（沿用 resynth dry_run 的 detail 文案）",
      "cost": null,
      "note": "MiMo 限时免费、官方未公布单价，无法换算成人民币；预估只给字数与时长"
    },
    {
      "kind": "image",
      "slot": "S2.b1.visual[1]",
      "status": "library_hit | library_miss",
      "detail": "命中 shot:B.12（废弃厂房远景），匹配高；或：top-5 里没有可用，2 条被授权过滤拦下",
      "cost": {"amount": 0, "currency": "USD", "formula": "库内命中零 token、零费用", "confidence": "exact"}
    },
    {
      "kind": "video",
      "slot": "S2.b1.visual[0]",
      "status": "reserved",
      "detail": "生视频服务商未接通（Wan 3.0 槽位已留）；当前走库查找，库里没有匹配的视频",
      "cost": {"amount": 0.72, "currency": "USD", "formula": "720p $0.06/秒 × 6 秒 × 重抽系数 2 = $0.72（不含 5.5% 购 credit 手续费）", "confidence": "estimate_only", "executable": false}
    }
  ],
  "total_executable_cost": {"amount": 0, "currency": "USD"},
  "total_reserved_estimate": {"amount": 0.72, "currency": "USD", "note": "预留预估（未接通，不计入可执行总价）"}
}
```

规则：

- **库查找（hit 与 miss 都是 0）：** `cost.amount = 0`，`formula` 写“库内命中零 token、零费用”。
  miss 时查找本身同样免费——花掉的只是本地向量检索，不是 token。`confidence: "exact"`（零就是零，
  不是估算）。
- **TTS 沿用 resynth 的 `dry_run()` 口径：** `cost`（顶层字段名沿用 `price`）为 `null`，并附 note
  明说不编单价。`gen_estimate` 里 tts 项的现有形状
  （`{kind: "tts", slots, sentences, total_words, total_est_dur_cs, price: null, note}`）不动；
  新加的 `items` 结构里 tts 项的 `cost` 同样为 null，不许为了格式统一而给 TTS 编一个 0 或编一个单价。
- **生成包（reserved）：** `status: "reserved"`，`cost` 按 §3.4 的成本公式算出数字，但必须同时标
  `confidence: "estimate_only"` 与 `executable: false`，且**不计入 `total_executable_cost`**，
  另列 `total_reserved_estimate`。人看到的是“如果接通，大概要花多少”，不是“现在要花多少”。
- **失败项（`failed`，如声音包未定义、rate 非 1.0、段落已冻结）：** `cost: null`，`detail` 写清原因
  （沿用现有 `dry_run()` 的 failed 文案）；失败项不进任何 total。

**D28——dry-run 的总价只汇总“可执行且已知”的成本；未知单价记 null、未接通的记预留预估、
库查找记 0；三者不许混进同一个数字。** 原则⑧、④：代价必须分得清“免费 / 未知 / 以后才花”，
混成一个数就是误导；不知道单价时返回 null 并明说，不编单价——resynth 的先例。

**D29——`gen_estimate` 的扩展只加分支、不改 tts 分支：** 现有 `if kind != "tts" continue` 的跳过逻辑
改成按 kind 分发到三个预估函数（tts 沿用现有、`lib-*` 返回 0、`gen-*` 返回公式预估 + reserved 标记）；
无任何 `Generate` op 时仍返回 `None`。原则⑦：已验证的 tts 预估行为不动。

## 7. 素材库与收集

一句话定位：C-M3 不接生成服务商，素材靠收集建库。库是“干净库 + 待定区”两部分：干净库默认进召回，
待定区（`risk=unknown`）默认不见。本节只定三件事：**风险怎么分档、来源怎么记、收集器怎么跑**。
音乐入库复用 C-M1 已有的节拍检测，不另起炉灶。

已定背景（不可改）：主力两条——用户上传 + AI 搜索找到页面/视频后下载（yt-dlp、FxTwitter、通用搜索）；
补充首推 Pixabay（一家通吃视频+图片+音乐，免费 key），图片第二来源 Openverse（CC0 直筛），
配乐第二来源 Incompetech（CC BY，须署名），FMA 手动补充，Pexels 有 key 时再接；
授权分档 clean / attribution / unknown，unknown 默认不进干净库召回。

### 7.1 三档优先级与召回口径

#### 7.1.1 三档的定义

| 档 | risk | 含义 | 典型来源 |
|---|---|---|---|
| 一档 | `clean` | 可商用、免署名，权利干净 | 用户上传、Pixabay、Pexels、CC0、公共领域 |
| 二档 | `attribution` | 可用，但必须署名（有的还须同许可证分享） | CC BY、CC BY-SA、NASA（须署名） |
| 三档 | `unknown` | 授权未判定：他人版权、条款不明、下载前判不了 | X / 任意页面下载的未判定素材 |

**D30：`risk` 的粒度是 `src`（文件级），镜头继承其 `src` 的 `risk`。** 原则⑤：来源、作者、许可、
抓取时间全是文件级事实，镜头只是文件的切片；`risk` 的主人是 `src` 的来源记录，不是每个镜头各写一份。
`recall.rs` 的 `ShotView` 今天只有 `authorized` 一个授权类字段（`Option<bool>`，`Some(false)` 才过滤），
没有 `risk` 字段——`risk` 的落点见 §7.2（D38、D47）。

**D31：`license` → `risk` 的默认映射表（收集器写入时按表推导，见 D41）。** 原则④：映射是确定函数，
不是每次现判。

| license | risk | 说明 |
|---|---|---|
| `cc0`、`pd` | clean | 公共领域 / CC0 放弃权利 |
| `pixabay`、`pexels` | clean | 两家许可均商用、免署名（Pixabay Content License、Pexels License） |
| `cc-by`、`cc-by-sa` | attribution | CC BY 类必须署名；`cc-by-sa` 另须同许可证分享，分享要求写进 `attribution` 字段的备注里，不另开字段 |
| `nasa` | attribution | NASA 影像美国公共领域为主，但须署名 NASA（来源调研已写），所以不是 clean |
| `unknown` | unknown | 未判定 |
| `own` | clean | 自有素材：用户上传即权利自认（D106） |

**D106——`license` 枚举加 `own` 值（U9 已定 2026-12-04）：** 选 `own` 不选 `user`：`own` 说的是权利归属（自有素材），与枚举里其他权利名（`cc0` / `pd` / `pixabay`）同类；`user` 说的是人/角色，会与 `source_platform=user_upload` 混淆。D31 同步修订：加行 `own → clean`，删 `user_upload` 例外行——例外被吸收进映射表，映射是确定函数、不再有例外（`derive_risk` 的 `user_upload` 分支随之删除，行为由 `license` 一条线定）。D40：`license` 枚举加 `own`。新上传行：`upload_provenance` 的 `license` 写 `own`（D49 修订）。旧行：只由 D108 回填迁移（`license=unknown` ∧ `source_platform=user_upload` → `own`），其他行不动。原则④⑤：权利归属是 `license` 字段自己的事实，不再靠平台字段例外来表达；同一事实只有一个主人。

#### 7.1.2 默认召回口径：硬过滤，不是降级

**D32：`clip find` 默认只返回 `clean` / `attribution` 两档；`risk=unknown` 须显式指定才出现
（建议 flag 名 `--include-unknown`，待实现阶段核实）。这是硬过滤，不是降级。** 原则④⑦⑧：
理由三条：第一，复用 C-M2 已验证的思路——`recall.rs` 的硬过滤（`authorized == Some(false)` 直接去掉，
之后任何一路都见不到它，`docs/c-m2-recall.md` D1）证明了“合法性由系统先定、再谈相关度”的管线位置；
第二，授权未知不是“相关度低”，降级会把它混进候选单、浪费人的注意力去逐条排除（原则⑧：人的注意力贵）；
第三，默认值必须可预测（原则⑦）：默认干净库是一个确定的集合，不因排序波动而时有时无。
`find` 无候选时仍按 C-M2 D22 口径——打印「没有找到候选镜头」，退出码 0，不是错误。

**D33：`clean` 与 `attribution` 在排序里完全同等，不分档、不降级；`risk` 只进理由与候选卡，
不进排序元组。** 原则①⑦：排序是按意图做的选择（原则①），`recall.rs` 的排序元组（分数带 →
查询证据路数 → 字符重叠 → 总路数 → 未用优先 → blur → ID）已经是意图相关度的完整表达；
`attribution` 的素材完全合法，只多一个署名义务，降级它等于用排序惩罚合法素材。候选卡必须写明档位
与署名义务，例如 `来源：pixabay · clean` / `来源：incompetech · attribution（须署名）`，
理由不谎称（与 C-M2 D30“写实际值”的口径一致）。

**D34：显式包含后，`unknown` 与其他档同等排序，不降级，但候选卡必须注明 `risk=unknown`。**
原则①⑧：一旦人显式要求看 unknown，排序就该只按意图；再降级是系统替人做第二遍判断。注明是底线：
人一眼看到风险，自己决定用不用。

**D35：默认模式下，`unknown` 镜头不能成为时间 / 规则路的种子。** 原则④：这是 D32 的直接推论，
不是新规则：`recall.rs` 的管线是硬过滤最先、种子取自过滤后的向量/实体路结果（`SEED_LIMIT = 3`），
过滤掉的镜头进不了种子集，也就带不出同源邻居。显式包含模式下，unknown 镜头可以正常做种子、带出邻居。

#### 7.1.3 `risk` 与 `authorized` 的叠加

代码现状（读码确认）：`IndexShot.authorized` 是 `Option<bool>`，`draft_to_index` 把它写死为 `None`——
**ingest 今天不产生任何 `authorized` 值**；`recall.rs` 只认 `Some(false)` 为未授权，`None` 照常通过；
`tools.rs` 的 `shot_view` 把 `authorized` 原样透传。也就是说，`authorized` 是镜头级的人工/审核结论字段，
目前还没有生产方；`risk` 是来源级、收集时自动判定的字段。两者是两个维度的过滤：

**D36：`risk` 与 `authorized` 是两个独立的硬过滤，叠加方式为 AND（任一命中即排除）；
`--include-unknown` 只解除 `risk` 维度，永远不解除 `authorized == Some(false)`。** 原则④⑦：

| authorized | risk | 默认模式 | `--include-unknown` 模式 |
|---|---|---|---|
| `Some(false)` | 任意 | 不出现 | 不出现 |
| `None` / `Some(true)` | clean / attribution | 出现 | 出现 |
| `None` / `Some(true)` | unknown | 不出现 | 出现 |
| `None`（旧索引无 provenance，见 D46） | 缺省 unknown | 不出现（+ warning） | 出现 |

`authorized=Some(true)` 不能覆盖 `risk=unknown`：人工“已授权”结论与来源“未判定”是两条事实，
谁也不能替另一条背书（原则⑤）。反过来也一样：`risk=clean` 不能把 `authorized=false` 的镜头捞回来。
两道过滤都发生在 `recall()` 的第一步、任何一路召回之前（与 `recall.rs` 现有“硬过滤最先做”的位置相同），
顺序上 `authorized` 在先、`risk` 在后（AND，顺序不影响结果，只影响理由先写哪一条）。

**D37：CC BY 类（`license` 为 `cc-by` / `cc-by-sa`）缺 `attribution` 的，`risk` 记 `unknown`，
并记一条 warning；不静默放行，也不中断整批。** 原则⑦④：“缺数据不悄悄放行”是 C-M2 已确立的口径
（D6：desc 没写景别时景别要求无法验证，不算命中）；音乐入库的降级口径也是同款（`ingest_music_file`：
检测失败只记 warning、跳过该文件音乐条目，不中断整批）。署名串是 CC BY 可用的前提条件，没有它，
许可等于没生效。

### 7.2 来源与授权元数据的落点

#### 7.2.1 关键事实：现有 `sources` 装不下 8 个字段

读码确认（`crates/clip/src/ingest/index.rs`）：

- `ExistingIndex` 有五个字段：`shots` / `music` / `marks` / `analysis` / `sources`，其中 `analysis`
  与 `sources` 都是 `BTreeMap<String, String>`；
- `sources` 的值是**文件内容哈希**（FNV-1a 64 位，16 位 hex，见 `mod.rs` 的 `fnv_hash_hex`），键是
  `src`（如 `media/arkansas_hailstorm.mp4`）。它是 `run_ingest` 合并判定的唯一依据：哈希一致就复用旧条目，
  不一致才替换该 `src` 的旧条目；
- `write_index` 是手写 YAML 发射器（不用 serde 序列化），签名是
  `write_index(dir, shots, music, marks, analysis, sources)`，输出 `shots/events/music/marks`
  四表 + `analysis` / `sources` 两行 flow map，同一输入逐字节相同（原则⑦）；
- `drop_src` 删掉属于某 `src` 的全部条目（镜头及名下事件、标记、音乐）并 `sources.remove(src)`，
  其他 `src` 一律不动；`analysis` 不动。

8 个字段（`source_url`、`source_platform`、`author`、`license`、`license_url`、`attribution`、
`risk`、`fetched_at`）放不进 `sources` 的 string map。两个候选方案的比较：

| 方案 | 做法 | 代价 |
|---|---|---|
| A（推荐） | 新增顶层 `provenance` 表，`src` → 8 字段 flow map | 加法，不动现有表与合并判定 |
| B（不推荐） | 改 `sources` 的值为结构（如 `{hash, license, …}`） | 破坏性变更：`string_map` 解析、`sources` 的全部读写点、合并判定、全部单测都要双轨；哈希事实与来源事实混进同一个值，违背原则⑤ |

**D38：采用方案 A——新增顶层 `provenance` 表，`src` → 8 字段 flow map；`sources` 保持
`src` → 哈希字符串不变。** 原则⑤⑦：哈希是“文件内容变没变”的事实，来源是“文件从哪来、能不能用”的事实，
两条事实各有一个主人、各有一张表。新增表是加法：旧索引无此表时读盘不报错（见 D46），`write_index`
的确定性（同一输入逐字节相同）不受影响；方案 B 则要把合并判定唯一依据的表改成结构，风险与收益不成比例。

**D39：`provenance` 的键是 `src`（与 `sources` 同键，工程内相对路径如 `media/pixabay/sea.mp4`），
不是 shot id；8 个字段全是文件级。** 原则⑤：镜头是文件的切片，来源事实的主人是文件。
音乐（`IndexMusic` 也有 `src`）共用同一张表，不另开音乐来源表。

字段表（8 个必填，另加 §7.4 的 1 个音乐可选字段）：

| 字段 | 类型 | 含义与写法 |
|---|---|---|
| `source_url` | string | 原始页面 / 帖子链接（Pixabay 详情页、X 帖子、YouTube watch 页）。**不存下载直链**（见 D42）。用户上传为空串 |
| `source_platform` | string | 枚举，见 D40 |
| `author` | string | 作者 / 频道名原文；未知为空串，不编造 |
| `license` | string | 枚举，见 D40 |
| `license_url` | string | 许可原文链接；未知为空串 |
| `attribution` | string | 署名串原文；CC BY 类必填（D37）；其余为空串 |
| `risk` | string | `clean` / `attribution` / `unknown`，按 D31 映射推导写入（D41） |
| `fetched_at` | string | 抓取时间，ISO 8601 字符串；首次抓取时间，复用时不动（D44） |

**D40：枚举值写死。** 原则④⑦：`license`：`cc0` / `pd` / `cc-by` / `cc-by-sa` / `pixabay` /
`pexels` / `nasa` / `own`（D106 新增：自有素材）/ `unknown`（来源调研的 8 值 + `own`）。`source_platform`：
`user_upload` / `x` / `youtube` / `pixabay` / `pexels` / `openverse` / `archive` /
`wikimedia` / `nasa` / `incompetech` / `fma`（调研文档列出的 8 个 + 三个已定补充来源 Openverse /
Incompetech / FMA）。新平台加值时只改枚举，不改表结构。

**D41：`risk` 随 `provenance` 存盘（8 字段之要求），但写入时由收集器按 D31 映射表推导，
禁止手写。** 原则⑤：推导只有一个主人——映射表；手写 risk 等于让同一事实有两个主人。
读盘重算校验见 D109（U11 已定 2026-12-04）。

> **已被 `design.md` 决策 33 取代（2026-12-13）**：读盘一律按映射重算，存盘值不再采用，也不再出不一致 warning。

**D109：读盘时按 D31 映射重算 `risk`，与存盘值不一致时记 warning，不报 Err（U11 已定 2026-12-04）：**
warning，不报 Err，理由三条：第一，D27 已定“漂移不阻塞”——不一致是不一致，不是损坏，D45 已把 Err
留给非法枚举值（数据损坏）；第二，可预测（原则⑦）：load 的输出须与盘上一致，悄悄改写等于让同一事实
有两个主人；第三，warning 已够人修——文本带 `src` 与两边的值，并指引 `clip provenance set` 修复。
运行时用存盘值。落点：纯函数 `provenance_risk_warnings(&BTreeMap<String, Provenance>) -> Vec<String>`
（`ingest/index.rs`），在 `load_find_inputs`（`tools.rs`）里全量跑一遍——纯字符串匹配，零 token、
零网络（原则②：成本可忽略）。`find` 与 `query` 共用该入口，两者都带 warning。`read_existing` 不改
签名（无 warnings 通道，全仓改签名不成比例）；`execute` 不重算——锁记录快照原样抄存盘值（原则⑤：
存盘行是事实主人），不一致由 `find` 先报，`find` 是 `risk` 真正起门禁作用的地方。

**D42：`source_url` 只存稳定的原始页面，不存 24 小时过期的下载直链；任何密钥、签名 URL
都不写入 `index.yaml` / `provenance`。** 原则⑨⑤：Pixabay 下载直链 24 小时过期，存进工程记忆等于
存一条注定失效的事实；直链只作收集时一次性的下载输入。密钥走环境变量，与 Magpie 密钥同款做法
（`VlmProvider::from_env` / `EmbProvider::from_env`，缺 key 时降级记 warning，不进索引）。

#### 7.2.2 `write_index` / `read_existing` / `drop_src` 的改动点

**D43：三处改动，都在 `index.rs` 内，不碰其他文件。** 原则⑦：改动面有界、可预测。

1. `ExistingIndex` 加字段 `provenance: BTreeMap<String, Provenance>`（`Provenance` 为 8 字段
   struct，待实现阶段核实字段类型；`content_id` 见 D56，不进这 8 个）；
2. `read_existing` 加 `provenance` 表解析：缺表 = 空表，不报错；单行缺字段按 D45 缺省补；
   非法枚举值按 D45 报 Err；
3. `write_index` 签名加 `provenance` 参数，新增一个 flow map 发射函数（复用现有的 `yaml_str`
   转义规则：含冒号、特殊字符时双引号，与 `flow_str_map` 同款写法）；表顺序放在 `sources` 之后、
   文件末尾——已有四表 + `analysis` / `sources` 的顺序与逐字节确定性都不动；
4. `drop_src` 加一行 `idx.provenance.remove(src)`，与现有的 `idx.sources.remove(src)` 并列；
   重跑替换时新 `provenance` 覆盖旧的同一 `src`，其他 `src` 一律不动。

**D44：`provenance` 跟着 `drop_src` 走；哈希复用时旧 `provenance` 原样保留；`fetched_at`
是首次抓取时间，复用不动、`--force` 重跑或重新下载时刷新。** 原则③⑨：`run_ingest` 的合并判定是
“哈希一致就复用”（原则③：看是一次性成本）；复用意味着“这份素材没变”，它的来源事实也不该变。
缺口如实写出：同一文件内容不变、但元数据想补（例如后补 `attribution`）时，哈希判定会复用旧条目、
元数据补不进去——补元数据的轻量入口见 D107（U10 已定 2026-12-04），`--force` 重跑仍是兜底。

**D107：`provenance` 轻量修补入口是 `clip provenance set <DIR> <SRC>`（U10 已定 2026-12-04）：**
选独立子命令、不选 `ingest` 的 `--provenance` 参数——`ingest` 是重算分析的入口（原则③：看是一次性
成本），把“只改元数据”挂在它下面会让人误以为会重算；独立子命令的语义就是“只改元数据、不重算分析”。
用法：`clip provenance set <DIR> <SRC> [--license L] [--source-platform P] [--author A]
[--source-url U] [--license-url U] [--attribution A]`。实现复用 `merge_provenance`（`index.rs`）：
只重写 `index.yaml` 的 `provenance` 表，`shots` / `music` / `marks` / `analysis` / `sources` 一字不动。
无 `--risk` flag（D41：`risk` 只由映射推导，禁止手写）；改 `license` / `source_platform` /
`attribution` 后用 `derive_risk` 重算 `risk` 存盘；CC BY 类缺 `attribution` 时 `risk=unknown` +
warning（D37）。`fetched_at`：旧行保留（D44 首次抓取时间不动）；新行填当前时间。`entry_hash` 不变：
`entry_hash` 只取条目索引记录规范文本 + `sources` 内容哈希（`core-store/src/entry_hash.rs`），
`provenance` 不参与——所以 `set` 不触发漂移判定、不动锁（原则⑤：`provenance` 的主人是索引，改它
不是条目内容变了）。`SRC` 须在 `sources` 表或 `images.yaml` 里，否则输入错误退出 2；至少给一个
改字段 flag，否则输入错误。JSON 输出 `{src, changed, risk, warnings}`。

**D108：旧索引回填命令是 `clip provenance backfill <DIR>`（U15 已定 2026-12-04，与 `clip embed`
同款回填口径）：** 判定集是 `sources` 表的键 ∪ `shots` / `music` 的 `src` ∪ `images.yaml` 的 `src`
（手写旧索引可能没有 `sources` 表，镜头引用的 `src` 同样在判定集里）；只处理缺 `provenance` 行的
`src` 与迁移集。计数四档：`backfilled`——缺行且可判定：`src` 在 `media/user_upload/` 下 →
`source_platform=user_upload`、`license=own`、`risk=clean`，其余字段留空（`fetched_at` 空串，不伪造
抓取时间；不编造）；`migrated`——已有行 `license=unknown` ∧ `source_platform=user_upload` → `own`，
`risk` 重算仍为 `clean`；`reused`——已有行且不在迁移集；`skipped`——缺行且判定不了（不在
`user_upload/` 下），留缺行，输出里列出 `src` 与原因，不编造。手写夹具 `min_explainer` 的镜头在
`media/` 根下 → 全 `skipped`，D46 行为不变（默认 `find` 仍返回空 + warning）。JSON 输出
`{backfilled, migrated, reused, skipped, skipped_srcs, warnings}`。原则⑤⑨：回填只补“能确定”的事实，
定不了的宁可留空也不编造；旧库的迁移是加法，不动已有行以外的任何东西。

**D45：`provenance` 缺字段按缺省补（`license` / `risk` 缺省 `unknown`，其余缺省空串）；
非法枚举值读盘报 Err，不静默丢数据。** 原则⑦：缺失 = 未记录，按最保守的值补；非法 = 数据损坏，
按 `index.rs` 现有口径（`read_existing` 解析失败返回 Err，先修好再入库）处理。两者区分开，不混为一谈。

#### 7.2.3 旧索引无 `provenance` 时的缺省行为

**D46：旧索引缺 `provenance` 表（或某 `src` 缺行）时，该 `src` 的 `risk` 缺省为 `unknown`；
`clip find` 默认模式下这类镜头不出现，并在输出里加一条 warning 注明因缺来源记录隐藏了 N 个镜头。**
原则⑦⑧：“无法验证 ≠ 通过”是 C-M2 已确立的口径（D6）；反过来缺省 `clean` 等于把全部历史库存悄悄放行
进干净库。后果如实写出：C-M1 / C-M2 时代已入库的旧镜头（以及手写夹具
`golden/fixtures/min_explainer/media/index.yaml`，它没有 `provenance` 表）在新默认下都会从 `find`
结果里消失——迁移时旧库要跑一次回填（思路同 `clip embed` 的向量回填：只补缺行的命令，待实现阶段核实，
见未决 U15），测试与验收要覆盖“无 provenance 夹具 + 默认 find 返回空 + warning 有数”这一条。

#### 7.2.4 `risk` 进召回的接线位置

**D47：`ShotView` 加 `risk` 字段（缺省 `unknown`），`tools.rs` 的 `shot_view` 按 `shot.src`
查 `provenance` 表映射，`recall()` 的硬过滤第一步并列检查 `authorized` 与 `risk`。**
原则④⑤：`recall.rs` 是纯核心（不读文件、不调网络），`risk` 必须由适配层（`load_find_inputs` /
`shot_view`，与 `authorized`、`blur`、`used_in_project` 同款映射）喂进来，不由 `recall` 自己读盘。
`--include-unknown` 是 `find_cmd` 的参数，只影响适配层传给 `recall` 的过滤条件，不进 `recall()`
的签名——纯核心保持纯。候选卡与 `--json` 输出加 `risk` 与来源字段（待实现阶段核实 JSON 键名）。

### 7.3 收集器形态（四路）

统一形态先定：

**D48：收集器只产两样东西——文件 + `provenance` sidecar（JSON，8 字段），不直接写
`media/index.yaml`；`run_ingest` 是来源事实唯一的落盘入口。** 原则⑤：`run_ingest` 今天是
`index.yaml` 唯一的完整写入方（`patch_analysis_emb` 只改 `analysis` 那一行）；收集器绕过它直接改索引，
等于给同一事实造第二个主人。sidecar 文件名约定与 `run_ingest` 如何读取它，见 D111。
收集器建议的统一入口为 `clip collect`（子命令名见 D111），四路共用“下载 → 写 sidecar →
调 `run_ingest`”三步，区别只在前两步的来源。

**D111——收集器实现细节收口（U14 已定 2026-12-04）：**
- 子命令名：`clip collect <工程> --from <来源> ...`（已实现，`CollectSource` 四路：Pixabay / Openverse / Direct / YtDlp）。
- 暂存（staging）：`std::env::temp_dir()/clip-collect-<pid>-<毫秒时间戳>/`，每次 `collect` 运行建一个；**成功时删除，失败时保留**（失败原因与暂存路径都写进 Err 输出，供人检查；检查完人手动删。成功不需要证据、失败需要现场，原则⑧；暂存泄漏以“失败才留 + 人手动删”兜底，不做自动过期——自动过期是另一套时钟口径，不引入）。
- sidecar：`<下载文件>.provenance.json`，与下载文件同目录；`run_ingest` 入库时读输入文件旁边的同名 sidecar（`ingest::read_sidecar`），`risk` 按 D31 映射重算，不信任 sidecar 手写的 risk；sidecar 里的 `tags` 进 provenance 表（D110）。
- 下载缓存：**暂不建**。D58 只说“工程外只允许一个下载缓存”，“允许”不是“必须”。不建的理由：Pixabay 直链 24 小时过期，URL 作缓存键天然过期；按内容哈希去重只能在下载后省磁盘、省不了下载本身；缓存的失效与清理是无界的持续成本（原则③的反面）。以后真要建：只能建一个、在工程外、按内容哈希键、只存原始文件、绝不参与索引/provenance/向量（D58 原口径不变）。
- Brave key：**CLI 里没有 Brave 的配置位置**。搜索本身不在 CLI 里做（低频场景走 `browser.search` 人工给链接，D50）；Brave Search API 只在文档 §7.3 里作为“程序化批量”的候选，额度用完回落 `browser.search`。以后真接程序化搜索：key 从环境变量 `BRAVE_API_KEY` 读（D42 同款：只从环境变量读，不进索引、不进日志）。Pixabay key 同款：官方 API `PIXABAY_API_KEY`、音乐非官方 API `PIXABAY_MUSIC_API_KEY`，只从环境变量读。
- 原则④⑤⑦：映射、过滤、校验全是确定函数；来源事实只有一个主人（`run_ingest` 落盘）；超限即停、不重试风暴，失败说清原因。

#### 7.3.1 第一路：用户上传入口

- **触发**：人手动给文件。**输入**：本地文件（一个或多个）。**输出**：`media/` 下的文件 + 索引条目 +
  `provenance` 行。
- **D49：用户上传零改动，走现有 `clip ingest <工程> <文件>...` 链路；`provenance` 由上传动作本身定
  （`source_platform=user_upload`、`license=own`（D106）、`risk=clean`、`source_url` 为空串）。** 原则②③④：`run_ingest`
  现状已覆盖复制进 `media/`、同名不同内容改名（`<stem>-<hash 前 8 位>.<ext>`）、哈希复用、切分 / ASR /
  VLM / 节拍检测全套流程；上传入口不需要第二套 ingest。用户上传是零风险最干净的一档（来源调研已定），
  不需要授权判定步骤。
- **失败与降级**：沿用 `run_ingest` 现有口径——`probe` 读不出媒体信息是输入错误，直接失败，不静默跳过；
  VLM / embedding 失败只记 warning、描述 / 向量留空，入库继续成功。

#### 7.3.2 第二路：AI 搜索 → 下载执行器

- **触发**：AI 或人在巡检 / 按需时发起（design.md §11.7 的委托 / 巡检节奏，不在 `ingest` 内自动跑；
  搜索本身花 token 与 API 额度，不能由入库流程悄悄触发）。
- **搜索**：低频场景用 `browser.search`（已在用）；程序化批量用 Brave Search API（$5 / 1,000 次，
  每月自动给 $5 额度约 1,000 次——唯一花钱的环节，低频时可不用）。
- **下载**：通用下载器 yt-dlp（支持 1,000+ 站点）；X 视频走已验证的 FxTwitter 路子
  （`api.fxtwitter.com/<用户>/status/<ID>` 拿 mp4 直链）。
- **D50：下载前先判授权等级，判不了的默认记 `unknown`、不静默放行；DRM 内容不碰；下载先到暂存，
  校验通过才进 `ingest`。** 原则④⑦：判定流程：① 搜索结果 / 视频页的许可信号（YouTube CC BY 标记、
  页面 license 字段、作者声明）→ 能判定的按 D31 映射记档；② 判不了的，文件仍可下载进暂存，但
  `risk=unknown` 必须在 `provenance` 里显式写明，默认召回不可见；③ YouTube 条款禁止非官方方式下载
  他人视频（违规 ≠ 侵权，但再发布或商用进入版权层面）——clip 不裁决下载行为本身的合法性，系统的全部
  表态就是 `risk=unknown` + 默认不可见，成片是否使用由人在挑选时决定（原则⑧：系统把风险摆出来，
  人做判断；成片商用前的人工复核流程见未决 U18）。
- **失败与降级**：Brave 额度用完 → 回落 `browser.search`（低频）；yt-dlp 失败（DRM / 地区限制 /
  已删除）→ 该条记失败，不写半条 `provenance`、不进库；FxTwitter 失败 → 该条跳过；`probe` 判既无视频流
  又无音频流 → 按 `run_ingest` 现有口径报输入错误。暂存目录见 D111；原则只有一个：
  未校验的文件不进 `media/`、不进索引。

#### 7.3.3 第三路：Pixabay 一家通跑

- **触发**：按需 / 批量收集。**输入**：查询词 + 类型（图片 / 视频 / 音乐）+ 竖屏等条件。
  **输出**：文件 + `provenance` 行（`license=pixabay`、`risk=clean`）。
- **D51：Pixabay 图片 + 视频 + 音乐走同一个免费 key、同一套解析；视频竖屏靠返回宽高后过滤
  （`height > width`）；下载直链 24 小时过期，必须立即存到自己服务器（先暂存、再入库，不存链接）；
  图片标准 key 最高只给 1280px（原图须申请 full API access），该限制如实记录、不绕过。**
  原则③④：一个 key 覆盖三库是 Pixabay 被选为首推的理由（来源调研已定）；视频端点无 `orientation`
  参数，竖屏只能后过滤——过滤是确定规则（原则④），不是模型判断；1280px 上限是标准 key 的硬限制，
  是否申请 full API access 列入未决 U17。速率：100 次 / 分钟、无日 / 月上限，每查询最多 500 条。
- **音乐分支**：官方 API 只有图片和视频端点、无音频端点，程序化走**非官方 API**（第三方，
  `GET /v1/search` → `cdn.pixabay.com` MP3 直链，公开 key 共享 1,000 次 / 天），支持 `genre` /
  `mood` / `length` 检索与 `duration=30-120` 时长区间。
- **D52：Pixabay 音乐的非官方 API 停服时，退路是官网手动下载，再走用户上传口径（D49）入库；
  图片 / 视频不受影响（它们走官方 API）。** 原则⑦：退路是确定的、可预测的。停服是已知风险
  （来源调研已写），退路不依赖任何新开发：人手动下载后，`clip ingest` + `source_platform=pixabay`
  的 `provenance` 行即完成入库。非官方 API 的 key 是公开共享 key，同样不进索引（D42）。
- **失败与降级**：API 超限 → 记 warning、停下，不重试风暴；单条下载失败 → 该条跳过；音乐直链过期 →
  重新请求，不存过期链接。

#### 7.3.4 第四路：Openverse 图片

- **触发**：与 Pixabay 同一收集入口，按需 / 批量。**输入**：查询词。**输出**：图片文件 +
  `provenance` 行（`license=cc0`、`risk=clean`）。
- **D53：Openverse 只作图片补充：CC0 直筛（`license=cc0`）、无 key、署名串现成（API 直接返回，
  照抄进 `attribution` 字段——CC0 本不强制署名，串留着备查）；无视频；匿名 20 次 / 分钟、200 次 / 天，
  超限即停、记 warning，不自动重试。** 原则④⑦：CC0 直筛是确定规则，不用 AI 再判一次授权；超限即停是
  可预测行为，不做退避重试的复杂策略（退避策略如需细化，待实现阶段核实）。图片质量参差不另设门：
  画质由入库已有的 `Quality` 实测（`blur` / `shake` / `luma` / `clipped`，`mod.rs` 的 `Quality`）把关，
  画质阈值本身是 C-M1 遗留未决（`recall.rs` D14），不在本文硬编。

### 7.4 音乐入库

#### 7.4.1 复用 `music.rs`：入库时就有的维度

读码确认（`crates/clip/src/ingest/music.rs` 与 `mod.rs` 的 `ingest_music_file` / `next_music_id`）：

- 公开函数：`analyze(path, work, bpm_override) -> Result<MusicDraft, String>`、`snap_bpm(bpm)`、
  `bars_for(duration_s, first_bar_s, bpm)`；
- `MusicDraft`：`{src_file, bpm, meter, first_bar_s, bars, confidence}`；`IndexMusic`：
  `{id, src, bpm, meter, first_bar_s, bars}`——**没有 duration、风格、情绪、Content ID 字段**；
- 拍号固定 4/4（`METER = 4`，拍号检测超出范围、列为未决）；BPM 取整到能整除 `60 * 705600000`
  的最近整数（并列取小的，`snap_bpm`）；小节数 `bars_for` 为
  `floor((总时长 - first_bar) / (60/bpm*4))`，不足 1 小节为 1；
- 置信度门 `CONFIDENCE_MIN = 1.5`：低于它拒绝写音乐条目、返回 Err（写明置信度数值并提示用 `--bpm`
  指定）；`--bpm` 指定时跳过检测直接用给定 BPM（仍取整；`first_bar` 与 `bars` 按给定 BPM 算）；
  检测失败时只记 warning、跳过该文件音乐条目，不中断整批；
- 音乐 ID：`M<n>`，同一 `src` 重跑复用旧 ID（不漂移），新 `src` 才取号（`next_music_id`）；
- 超时 300 秒；Python 路径由 `MUSIC_PYTHON` 指定，未设时回落 `WHISPER_PYTHON`
  （同一个 venv，D118），都未设时用缺省 venv 路径。

**D54：音乐入库复用 `music.rs` 的 `analyze`，不另起检测器；`IndexMusic` 不加字段。**
原则④⑤：节拍检测是信号处理，交给程序（原则④）；BPM / 小节线的算法只有一个主人
（`bars_for` 的注释原话）。配乐库的入库流程就是现有音乐分支：`probe` 判音频 → `analyze` →
置信度门 → `IndexMusic` 落盘 → `provenance` 行（`source_platform=pixabay` / `incompetech` /
`fma`，`license` / `risk` 按 D31）。

检索维度对照表：

| 维度 | 入库时就有 | 来源 |
|---|---|---|
| BPM | 是 | `analyze` 实测（`snap_bpm` 取整后） |
| 拍号 meter | 是 | 固定 4/4（`METER`） |
| first_bar / bars | 是 | `analyze` 实测 / `bars_for` 推导 |
| 时长 | 是（推导） | `bars × 4 × 60/bpm + first_bar` 近似总长；`IndexMusic` 无独立 duration 字段，不另存 |
| 风格 / 情绪 | 否（收集时带来，非音频实测） | Pixabay 检索参数 `genre` / `mood` 与 API 返回的 tags；Incompetech / FMA 的风格来自站内分类与文件名。落点见 D110 |
| 能量 / 响度 | 否 | `music.rs` 现有公开函数只有 `analyze` / `snap_bpm` / `bars_for`，无响度函数；设计 §8 要求的“音乐检查节拍和响度”里响度一项未实现，见未决 U13 |

**D55：配乐检索不走 `recall.rs` 的镜头召回，走独立的确定性筛选：BPM 区间 + 时长 ≥ 槽位需求 +
`risk` 档过滤（默认 clean / attribution，D32 同款）+ 风格 / 情绪 tags 匹配；命中零 token。**
原则①②④：`recall.rs` 是镜头召回纯核心，`ShotView` 无音乐字段，硬套等于改核心的输入契约；
BPM 接近程度与时长够不够是数值比较，不是语义向量比对。`Generate` 的 `music` kind 走库查找时，
找不到报“库里没有”（stage6-plan.md C-M3 验收口径），不是“没有管线”。配乐是否以后也做描述向量召回，
不在 C-M3 做（见 U12，已定见 D110）。

**D110——配乐风格/情绪 tags 的落点是 `provenance.tags`（U12 已定 2026-12-04）：** 选 provenance
不选 `IndexMusic`。tags 是来源分类（Pixabay 检索参数 `genre`/`mood` 与 API 返回的 `tags`、Incompetech
站内分类、收集查询词），不是音频实测属性；`IndexMusic` 的主人是实测的音乐自身事实（`bpm`/`meter`/
`first_bar`/`bars`/响度），tags 不是其中之一。原则⑤：同一事实一个主人——tags 只写 provenance 一处
（collect sidecar → `run_ingest` 的 `read_sidecar` → provenance 表），`lookup_music` 只读它（D55 的
tags 匹配：`need.tags` 全命中才可用，空 = 不限）。tags 从哪来：Pixabay 图片/视频取 `tags` 首项、音乐取
`tags` 数组（无数组时取 `genre`+`mood`）、Openverse 不写 tags、直链/yt-dlp 不写 tags、用户上传不写
tags（无来源分类）；`clip provenance set` 不设 `--tags`（D107 口径不变：tags 不是权利元数据，修 tags
走重新收集，不手改）。**Generate 侧 `mood`/`style` 不接线**：spec 的 `mood`/`style` 是自由文本，
provenance tags 是来源受控分类，两者匹配语义无法用确定函数定义（“欢快” vs `upbeat` 接不上；只接
英文等值是接一半，比不接更误导，原则⑦）；`music_need` 的 tags 恒为空，tags 筛选只供直接调
`lookup_music` 的调用方（以后接“按风格选乐”时由调用方传受控 tags）。

#### 7.4.2 Content ID 风险字段记在哪里

**D56：Content ID 注册标记记在 `provenance` 行的可选第 9 字段 `content_id`（`true` / `false`，
缺字段 = 未核查）；不进 `IndexMusic`，不进 `risk` 三档；`clip find` 默认不过滤它，只在候选卡注明。**
原则⑤⑧：Content ID 是来源事实（与 `license` 同一个主人），不是节拍事实（`IndexMusic` 的主人是
`bpm` / `meter` / `first_bar` / `bars`）；它也不是授权等级——Pixabay 曲目被注册 Content ID 后许可仍是
clean，风险是成片发布时被认领，不是不能用。填写规则分来源：Pixabay 收集时有盾牌标记可查，实测填
`true` / `false`，并优先选无盾牌标记的曲目（来源调研已定）；Incompetech 偶有误认领，入库时无法预知，
缺省为未核查；`content_id=true` 的曲目仍可入库、仍进干净库召回——候选卡注明“已注册 Content ID”，
由人决定用不用（原则⑧）。`write_index` 的改动仍是 D43 的一处（`provenance` 表发射），不另改 music 行。

**D113——音乐节拍检测置信度门 1.5 维持不变（U21 重校准，已定 2026-12-04）：** 按更多真实曲目
重跑分布后决定不改。校准报告见 `~/workspace/clip-acceptance/u21-calibration/CALIBRATION-REPORT.md`。
通过侧 4 首节拍清晰配乐全部 ≥1.581（vibe-bgm 1.581，地面真值 112.9、检测 113；kulakovka 1.805；
atlas 1.908；vaitsez 2.630；BPM 跨 20 秒摘录/全曲稳定）；拒绝侧全部 BPM 不可信（nastelbom 1.185，
BPM 174 是搜索范围边缘值、与纯白噪声检测值相同；古琴 1.164；zero-point 氛围垫子 1.019；bgm-track
混音 1.27–1.34；开罗实拍音轨 1.02–1.07）；白噪声 10 样本上限 1.046（8 秒 1.042–1.046、30 秒
1.010–1.011，BPM 全是 174）；旁白 4 句 1.36–1.51（一句 1.507 略过门，已知局限：置信度量的是周期性
强弱、不是“是不是音乐”，音乐入库只对配乐文件跑，不改门）。降门到 1.2 会放进错 BPM，升门到 1.6 会
拒掉 vibe-bgm。原则⑦：门只按实测分布定，不拍脑袋；改了要写清新值与分布依据，不改也要写清为什么
1.5 仍成立——本条就是“不改”的依据。

**D118——ingest 复用判定须有产出条目，分析失败不算「看过」（2026-12-06 冰雹样片
全流程实测发现）：** 复用判定由「`sources[src]` 哈希一致」改为「哈希一致且该 src
在旧索引里真有产出条目（`shots` 里有该 src 的镜头，或 `music` 里有该 src 的条目）」。
原则③「看是一次性成本」的前提是真看过：音乐分析失败降级（python 找不到、置信度
被拒等）时只记 warning、music 条目为空，但 sources 哈希与 provenance 照样写盘；
只认哈希等于把失败记成已处理，补好环境重跑同一命令被静默跳过（输出「复用、0 段
音乐」、退出码 0），音乐永远入不了库，必须 `--force`——假成功，违反原则⑦
（可预测：重跑应得到与环境相符的结果）。两者皆无时不复用、重新分析，已中毒的
旧索引由此自愈；自愈重分析时旧 provenance 行原样保留（D44），不被上传缺省行
覆盖。镜头在而 desc 空（VLM 失败留空）仍算有产出、照旧复用，那是已接受的降级，
不在本判定内。附带：音乐分析的 python 路径改回落链 `MUSIC_PYTHON` →
`WHISPER_PYTHON` → 缺省 venv 路径（两变量本就指向同一个 venv，只设一个时不该去
找不存在的缺省路径——本次假成功的起因正是只设了 `WHISPER_PYTHON`）。

### 7.4.3 冰雹样片卡点收口（D119–D127，2026-12-07）

**D119——新旁白句不再手写 TTS 锁 stub；`clip init` 骨架与设计 §3.2 对齐：**
- stub 自动生成：`clip init` 只给空 `locks/tts.lock.json`，之后新加的旁白句在 `load()` 里直接报“没有可用的 TTS 锁记录”，必须翻参考工程手写 stub JSON。改成 `resynth` 的 `run()` 在 `load()` 之前预检：读 narration.yaml，给缺锁记录的句子在内存里补一条估算 stub，拿补过的锁去 load，load 与目标校验都过了才落盘（load 不过一个字不写）。只写锁文件，不动旁白源文件。原则④⑤⑧⑦：估算、词时间分配、stub 形状由程序按固定规则算（0.24s/字，设计 §6.6 中文约每秒 4–5 字，0.24s/字 ≈ 4.17 字/秒；夹具 S2.1 实测 15 字 3.6s；常量 `STUB_FLICKS_PER_CHAR = 169_344_000`，整数 flicks 不经过浮点）；stub 只有一个主人（`ensure_stub_entries`，`init` 不生成——init 时 narration.yaml 是空映射，根本没有句子）；手写 stub 是纯体力加易错（词序号、单调时间、句长一致），交给程序；同一文本永远得到同一条 stub。stub 内容：hash `stub-unverified`、`audio: gen/<id>.wav`（文件不存在，占位而已）、词时间复用 `estimate_words`、`words_estimated: true`、无反向检查结果。`OutcomeStatus` 新增 `Stub`（JSON `"stub"`，不是失败，`clip resynth` 退出码 0，compile 随即通过）；早就有的 stub 仍走原路径（替身包报 failed，钉子测试守着）；能真合成（mimo 包 + 预设音色 + rate 1.0）时不生成 stub，走正常合成。`dry_run` 不补 stub（它承诺不写任何文件）。已有一条锁记录、文本改过的句子不在这里重算 stub（compile 本来就按旧语速重估）。`read_lock` 容忍锁文件整个缺失（= 空 entries）。残留：全是标记/标点的空文本句子预检不补 stub（估算不出正句长），若它是唯一缺锁的句子 load 仍挡住，另案处理；mimo 包配好但缺密钥时仍报缺密钥错误（原有行为），此时 stub 已落盘、compile 不再被卡，但真合成仍需密钥——刻意保留的边界。
- init 骨架补齐：`INIT_FILES` 新增 `AGENTS.md`（§3.2 的 AI 说明书，最小模板）、`generators.yaml`（`format: 1 / generators: [] / placeholders:`，与现有测试同款空形状）、`media/images.yaml`（`images: {}`）；新增 `INIT_DIRS` 只建目录不写文件：`frozen/`、`gen/`、`history/`、`media/user_upload/`。不补的：`build/`（编译产物）；`locks/solver.lock.json`（主人是 `clip lock accept`）、`locks/generate.lock.json`（主人是 `clip execute`），init 不伪造别人的锁（原则⑤；§3.2 读写边界“只能由对应命令写入”）。命令缺目录自查：ingest / ingest-image / collect / resynth / freeze / lock accept / history / export 已自带 `create_dir_all`；只补了一处——`ingest/index.rs` 的 `write_images` 原来直接写文件，现与 `write_index` 同款先建 `media/`。

**D120——反向检查输出附 whisper 转写文本（`asr_text`）：** 只给 asr_permille 分数时，低于 0.9 无法判断是 TTS 读错还是 whisper 听错。改成转写文本原样存进锁条目与 `Outcome`（`to_json()` 加 `"asr_text"` 字段，`clip resynth --json` 与 web `POST /api/resynth` 两处自动带出）；文本行 `detail` 只在 `asr_permille < 900` 时附 ` · whisper 听到：「<原文>」`（新合成与缓存命中同一口径），通过时不占注意力。原则⑧⑤②：低于 0.9 时人必须一眼判断，让人重跑 whisper、翻音频、猜错听位置是在烧人的注意力；转写文本与分数是同一次转录的产物，同住锁条目，不另建记录；文本只在需要判断时才推到人眼前。锁里存全文的理由：缓存命中也要能报出文本，否则复查低分还得重跑 whisper；一句话的长度，锁不膨胀；旧条目无此字段读作 None、写回逐字节不变。转写文本原样存、不加工——专名错听本身就是判断读错还是听错的证据。转录失败时无文本（asr_text 为 None，JSON 里为 null）。`core-store` 的 `raw::Tts` 同步加 `asr_text: Option<String>`（只读），否则新锁因 `deny_unknown_fields` 加载失败。

**D121——`{gen:}` 引用顺序陷阱：execute 不替 L2 新建 music 键，报错给明确指引：** 复现（先测后修）：段落节拍原本就没有 music 键、music 条目 execute 时，输出“已锁定 M1（引用未写入：段落 S2 里没有 music 槽位，引用无处写）”，汇总“锁定 1 条”，content.yaml 一字不动，随后 validate 通过——片里根本没有配乐，静默缺失。第二次 execute（D104 补写路径）同样读不到槽位、跳过不补写。修法二选一，选 B（不自动补写 music 键；文案改准、指引给清），不选 A（execute 自动给节拍补 `music: {gen: …, fit: bars}`）：原则⑤⑦①——content.yaml 是 L2 的源文件，节拍有没有配乐、用哪种 fit 是 L2 的决策，execute 按 D88 一贯口径只做“原位换”，从不新建键；execute 的行为须可预判，一旦它有时新建键，用户无法从输出预判 content.yaml 会被改成什么样（加在哪一拍？fit 取什么？）；配乐落在哪一拍是决策，execute 不做决策，只执行。改动：`core-collab` 的 `gen_ref.rs` 两处无槽位错误追加下一步（`write_music_ref` 的“引用无处写”与 `read_slot_ref` music 臂的“引用无处读”，均加“先在 content.yaml 里给该段落的节拍加上 music 槽位（music: {cue: 配乐 id, fit: bars}），再跑 clip execute 补写引用”）。一处改，首次锁定分支与 D104 补写分支同时受益。顺序陷阱的另一半已验证为既有行为、无需改：content.yaml 里先写了 `{gen:}` 引用、还没跑 execute 时，validate 报“gen 引用还没锁定（lock_ref 为空）”，fix 为“跑 clip execute 锁定后再编译”。未决：execute 汇总“锁定 N 条”是否区分“引用未写入”的条目（未改计数口径）；visual 无槽位错误未同步加指引；锁已建但无任何槽位引用的“孤儿条目”validate 不告警（加警告要动 load，另案定）。

**D122——镜头切分阈值保持 0.4，不改检测器（九素材 × 四阈值实测）：** 2026-12-06 冰雹样片上报“同一门廊 13.15s 切成两镜”，实测证明 13.15 是真切点，不是切错：12.5s 固定广角（两把摇椅）→ 13.5s 手持门框特写，ABC 角标由 `abc` 变 `abc NEWS Nov. 22, 2026`，VLM 两镜主体不同；second 上 ffmpeg 6.1.1 原样命令也只出 `pts_time:13.1465`，非版本差异；成片时间线佐证：V1 相邻用了同一文件的 0~5.52s 与 13.15~18.45s——“同一门廊出现两次”是 solver 相邻选用了真切点两侧的段，不是 ingest 切错。九素材 × 四阈值（0.3/0.4/0.5/0.6）镜头数：arkansas 4/2/2/1、columbus 8/8/5/4、dymer 14/13/11/10、waves 7/3/2/1，其余五素材全阈值均为 1。0.5 修不好上报点（arkansas 13.15 分数 0.533 仍过阈），却丢已验真切点 waves 16.02（0.408，海浪→日落山景）、columbus 7.84（0.402，车头→车底碎片）；0.6 才修好 arkansas，但 columbus 8→4、dymer 13→10；0.3 多出已验假切点（arkansas 19.29 摇镜、cruise 18.01 右摇）。真切点分数 0.30~1.0，假切点 0.30~0.41，区间重叠；0.40~0.41 一档内同时有已验真切点与已验假切点（columbus 5.0=0.407 是假切点），任何单阈值都分不开。2fps/160px 灰度跨切 MAD 也分不开（真切点 3.1~90.1、假切点 32.1~46.5、镜内基线 0.9~69.6，完全重叠），不实现。原则⑦⑤④⑧：阈值是全局常量、不按工程配——同一素材在任何工程里切分结果必须相同，否则索引缓存（原则③）无法复用；镜头边界是索引的事实，归 ingest 所有，“同一地点、不同机位算不算同一场景”是判断，不能用一个数字假装由检测器说了算；单阈值已到天花板，再调数字就是凭感觉改数；把问题推给阈值会在别的素材上丢真切点、制造更多人工复核，错修比不修贵。只改 `SCENE_THRESHOLD` 的注释钉住结论；`merge_short_shots`（MIN_SHOT_S=0.5s）未动——九素材在 0.4 下无任何 <0.5s 镜头，合并规则一次未触发，无证据表明它有问题。未决（属 solver lane）：同源相邻去重 / 人工合并入口 / 维持现状，三选一未立项；0.4 漏切 arkansas 6.14（0.302，疑似真切点），降阈净亏，不做；以后要做同场景合并需新信号（切点前后相邻帧比较，或 VLM 同场景判断），另立任务。

**D123——export 产物各归其主，清单内容变才写：** `clip export` 只写 `export.otio`，`clip export --mp4` 只写 `export.mp4`，互不碰对方；共享的只有编译缓存（两边都刷新，本就是同一份编译结果）与署名清单（同一份清单，内容变才写）；**不删除对方产物**（用户留着 export.otio 可能是给 NLE 往返用的，静默删除是丢用户数据，原则⑧）。导出成功后向 stderr 报一行提示“另一产物为之前导出的产物，本次未更新”，按清单 `changed` 分流打印“署名清单 …”/“署名清单 … 未变”；JSON 输出字段不变，提示走 stderr，JSON stdout 保持干净。原则⑤⑦：一个文件只由一个写入方负责，才不会出现“两个文件都躺着、分不清哪个是新的”；两次导出行为一致，用户不用记两种模式各有什么例外。`attribution.rs` 清单头由“与 export.otio 对应”改为“与本次导出对应（export / export --mp4 共用）”，口径不变。已定：Web 发 attribution.txt 见 D128；`--out` 指到别处时另一产物提示以 `--out` 同目录为准；不建“最后一次导出方式”标记文件。

**D124——锁里 `failed_check` 字段 load 必须接受（D112 残留收口，2026-12-07 协调人补）：** resynth 在 `asr_permille < 100` 时写 `failed_check: true` 进锁条目（D112，`skip_serializing_if = "is_false"`，只在触发时序列化），但 `core-store` 的 `raw::Tts` 没有这个字段，`deny_unknown_fields` 导致下次 `clip validate`/`compile` 整体加载失败（exit 2，已实测复现）。修法：`raw::Tts` 加 `#[serde(default)] pub failed_check: bool`，只读、编译不消费；旧锁无此字段读作 false。原则⑤⑦：锁是反向检查事实的唯一主人，读侧必须接受写侧写出的字段，否则一次失败检查会把整个工程锁死——检查失败本应只进待决、不阻塞。注意：D112 说的“进待决队列”目前只有 resynth 输出 `note` 里的文字，load/compile 并没有把 `failed_check` 转成 queue 条目——队列接线仍未决，另案定。

**D125——人工合并相邻同源镜头段（`clip merge-shots`，U25 已定 2026-12-07）：** D122 定了 13.15s 是真切点、ingest 不动；“同一门廊出现两次”要在 solver 层解决，用户选 B：solver 不自动合并，给一个手动入口。命令 `clip merge-shots <工程> <镜头A> <镜头B>`（参数顺序无关，时间在前的存活、时间在后的被吸掉）。只合相邻、同源（同一 src 文件）的两段：不同源 / 中间有空缺 / 重叠 / 自己合自己一律拒绝（退出 1），文案一次说清哪一条不满足。合并口径（确定函数，不猜）：in/out 取两段外沿；desc 逐键合并，相同留、不同拼成“前值→后值”（时间顺序，信息不丢；如冰雹样片的景别“远→特写”）；cut_points 拼接（两段的可剪点都在段内，拼接仍升序；共享边界本身不再是切点，丢掉）；words 按素材坐标拼接、不改写；被吸掉段名下的事件/标记改指到存活段（事件 id 保留旧编号，只改 shot 字段）；focus/quality 取首段的、无则取后段的（原始实测值不平均，平均是编数字）；authorized 按 false 赢、其次 true、最后 None（任一半授权失效，合并段就不视为已授权）。派生同步：vectors.bin 里被吸掉段的条目删掉；存活段描述变了、它的向量也删掉（desc_hash 对不上，留着是 stale 向量），跑 `clip embed` 重算（下次 embed 本来也会清悬空条目，D102）；描述没变则向量保留；provenance/sources 表按 src 键，两段同源所以一行不动。引用守门：任一段被 content.yaml 里 visual 槽位的直接 `shot:` 引用指着就拒绝（冻结段里的槽位给“先 `clip unfreeze`”的指引；普通槽位也拒绝——合并会删掉 id，留着引用会让工程读不进去）；被 `locks/generate.lock.json` 里 `entry_ref` 指着也拒绝（锁已落地，须先处理锁）；未锁定 gen 条目的 `candidate` 仍指向被吸掉段时只警告（执行它会报 stale，重新 Generate 即可），不拒绝。合并不提供 undo（删除的 id 与旧描述无法从合并结果还原）；工程若在 git 里，`git diff media/index.yaml` 可审、可用 git 恢复。写盘顺序：先 vectors.bin、再 index.yaml（vectors 写失败时 index 还没动；index 写失败时重跑可重试，vectors 清理是幂等的）。build/ 产物不管（下次 compile 重算；solver.lock 若报区变化，按既有流程 `clip lock accept` 确认）。未决（另案）：content.yaml 引用重定向——已入槽的镜头想合并，须同时改槽位的 from/len 才保真（只改 shot 会让槽位从合并段的开头取片，画面错位），不在本命令做；想合不相邻的两段（中间隔了别的段），先处理中间的段，不放宽“相邻”定义。原则①⑦⑤④③⑧：合不合是剪辑意图（哪两段算“同一段”），决定权留给人，solver 不替人选；入口形式、拒绝条件、合并口径全是确定函数，同一输入同一结果，不依赖阈值猜测；每条事实只有一个主人——合并只改库（index + vectors sidecar），content.yaml 的槽位引用不动，改引用是另一条命令的事；不平均实测值、不编造描述，数字只来自已入库的分析；复用 ingest 已算好的词/可剪点/画质，不重跑分析；拒绝文案一次说清哪条不满足、去哪修，不让人猜。

**D126——`failed_check` 进待决队列的接线（U26 已定 2026-12-07）：** D112 定的“待决队列 = 锁文件里 verdict 为 `failed_check` 的条目”此前只有 resynth 输出 `note` 里的文字，`clip queue`/`sync` 看不到。接线落点选 `core-collab::queue::build()` 末尾（与 `rule_patch_advisories`/`rule_suggestions` 同款派生提醒项），不选 `load()`/`compile()`：`load()` 产出的是 Project 模型、不拥有 queue.yaml；`compile()` 从不写 queue.yaml；队列的生成逻辑本来就全在 `build()`，`failed_check` 只是多一路派生源；两把锁文件已在 SourceSet 里，`build()` 直接读得到，不必另开通道。读法：TTS 锁 `locks/tts.lock.json` 条目 `failed_check == true`（`asr_permille` 随条目附上，有 `asr_text` 时 note 里附 whisper 听到文本，D120 的判断证据）；generate 锁 `locks/generate.lock.json` 锁记录 `check.verdict == "failed_check"`（`total_permille`、`slot`、`entry_ref`、检查 note 随条目附上）。条目 id `q:failed_check:<来源条目 id>`（TTS 用旁白 id，generate 用 gen id，前缀不同不撞）；形态与 `rule_vs_patch` 提醒项同款——`code: "failed_check"`、`blocking: false`、`decidable: "human_only"`、`assignee: "human"`、`options: []`、`source: "<锁文件>#<条目 id>"`；AI 不替人回答（空 options，`expand` 报 invalid），锁一字不动（仍锁定、不阻塞、不删除，D112 口径不变）。幂等不靠去重状态：`sync_text` 每次全量重算，同一批锁永远产出同一批条目，重复同步不追加（BTreeMap 顺序确定）。条目消失的唯一路径是底层检查修好（重合成通过、换图重锁），下次同步按锁现状重算即消失；`close` 关不掉它（`close` 只关 `q:ask:*` 提问，不碰队列条目）。边界：锁文件损坏时该来源无条目——损坏本身由 `load()`/`execute` 报错，不由队列兜底（TTS 锁损坏时 `load()` 已先失败）；music/video 不设失败档（D112），但接线按 verdict 认、不按 kind 认，将来有别的 kind 写出 `failed_check` verdict 时同样进队列。原则⑤⑦⑧：锁是反向检查事实的唯一主人，队列只是派生视图、不复制事实；同一输入同一队列、逐字节稳定；失败一次推到人眼前、附上分数与来源引用，不让人翻 resynth 输出找。测试：`queue.rs` 新增 3 个（TTS 条目进队列、image 锁条目进队列、重复跑不追加且干净工程无此类条目）。

**D127——execute 汇总拆分“引用未写入”、visual 无槽位错误同步指引、孤儿锁条目 validate 告警（U27 三项收口，2026-12-07）：** 都是 D121 暴露的“状态不透明”，三项只改输出与警告、不改锁定语义（锁还是真的、引用还是只原位写、validate 还是不阻塞）：
- (a) execute 汇总：`ItemResult` 记 `ref_written`（锁定分支写引用成功才为真；D104 补写为真；其余为假），汇总拆成“锁定 N 条（引用已写入 X 条，引用未写入 Y 条），跳过…，拒绝…”（X+Y=N 恒成立；backfilled 单列、不进锁定计数），引用未写入时另起一行点名 id；--json 同款加 `locked_ref_written` / `locked_ref_missing` / `locked_ref_missing_ids`，locked/backfilled 条目带 `ref_written`。旧汇总文案的断言同步改（execute_cli 3 处、calibration_cli 1 处）。
- (b) visual 无槽位错误：`gen_ref.rs` 里 visual 的 4 处无槽位落点（`read_slot_ref` 与 `write_visual_ref` 各两处：找不到 visual 键、visual 项数不够）照 D121 music 文案风格追加下一步（“先在 content.yaml 里给该节拍加上 visual 槽位（visual: [{shot: 镜头 id, role: a-roll}]），再跑 clip execute 补写引用”；项数不够时报“补上第 N 项”）。读路径用“引用无处读”、写路径用“引用无处写”，与 music 两臂一一对应；自验失败（`verify_gen_ref`）不是无槽位错误，不动。
- (c) 孤儿条目：load 里 `content_gen_refs` 扫 content.yaml 出现过的 `{gen:}` id，`warn_orphan_gen_locks` 读锁文件（只认带 `entry_ref` 的记录、与 `build_gen_tables` 的 `locks` 表同口径；锁文件缺失/损坏/格式不对时静默返回、不抢错），无槽位引用的锁记录记一条 `gen_orphan_lock` 警告（`cx.warn` → `Project.warnings` → 编译报告 warnings，D27 漂移警告同通道）；`clip validate` 文本与 --json 都打印 warnings（文本每条一行“警告：文件: 位置: 消息”，JSON 加 `warnings` 数组，退出码仍 0）。建议动作写清：对应槽位写上 `{gen: id}` 后再跑 `clip execute` 补写引用，暂不用可先留着（不影响编译）。扫描只在严格 load（resolve_gen）跑，`load_for_execute` 不扫；content 里一个 `{gen:}` 都没有时也扫（锁表照读，D121 纯 music 案全是孤儿）；只看槽位写了什么、不看解析成败——槽位写了引用就不算孤儿（解析失败的错已另记）。
原则⑤⑦⑧：锁是锁定事实的主人、content.yaml 槽位是引用事实的主人，汇总把“锁了”与“引用写进去了”混成一个数，等于把两个主人的事实报成一个，人才会误以为配乐已进片——拆开报，两个事实各归其主；汇总形状固定（X+Y=N 恒成立）、警告不改变任何锁定/编译行为，用户从输出能预判状态，不用猜；引用没写进去、锁成了孤儿，都是“现在不处理、以后以静默缺失/无用锁的方式还回来”的事，报错时当场给下一步、validate 时当场点名，比让人事后翻文件便宜——警告不阻塞，删锁还是补槽位是人的决策，警告不替人做。

### 7.4.4 Web 导出署名清单与 MCP resynth（D128–D129，2026-12-08）

**D128——Web 发 attribution.txt：另开 `GET /api/export/attribution.txt`，不打包 zip，不改 `GET /api/export`：** D116 的待定残留收口。二选一，选另开接口，不选打包下载。原则⑤⑦⑧④：清单生成逻辑的唯一主人是 `attribution::build_attribution`，Web 与 CLI 共用它，不另起一套；两个下载出口各归其主（OTIO 归 `/api/export`、清单归新接口），呼应 D123“各归其主”，不另造一个同时拥有两份文件的 zip 容器；`/api/export` 的响应（.otio 字节流、文件名、Content-Type）保持不变，现有 UI 链接、达芬奇往返与脚本都不受影响，改成 zip 是破坏性变更；新链接放在导出按钮旁，一点即得，不改动已有导出习惯，zip 则要解压、再把 .otio 喂给 NLE，多一步且容易丢清单；复用现有函数，不手写 zip 编码器——工作区无 zip/flate2 依赖、Web 层只用标准库，手写 STORE/CRC32 是新增未经验证的格式代码。实现：`web.rs` 抽出 `compile_timeline_for_export()`（编译 + D27 gate，供两导出端点共用）；新接口经 `load_for_execute` 取 provenance 表、复用 `used_srcs` + `build_attribution` 生成清单，`text/plain; charset=utf-8`、附件 `attribution.txt`，D27 gate 阻塞时同样 409；`web_ui.html` 导出按钮旁加“下载署名清单”链接。残留：两次下载是两次编译，工程未改时求解器确定、结果相同；若两次点击之间改了工程，各取当前结果（与 CLI 两次 export 的行为一致）。如需“一次导出锁定一对文件”的强一致性，需另立决策（例如服务端缓存上次编译结果），本次未做。

**D129——MCP 新增 resynth 工具，直接复用 CLI `clip resynth` 的同一条管线：** 阶段 5 遗留 T2-06 收口。工具 `resynth`（第 9 个工具），参数 `id`（可选，只合成这句）与 `dry_run`（可选布尔，只算成本预估）；返回值 `outcomes[]`（每句 `Outcome::to_json()`：status / detail / dur_cs / asr_permille / asr_text / words_estimated）、`failed` 计数、`text` 摘要、`next` 菜单；`dry_run` 时直接返回 `resynth::dry_run` 的 JSON。直接复用 `resynth::run()`（MimoProvider::from_env + WhisperAsr::resolve，与 CLI、web `/api/resynth` 同款接线），D119 stub 自动生成、D120 asr_text、指纹/缓存判定全在 resynth.rs 里，MCP 层只做薄的 JSON-RPC 适配。原则④⑤③⑦⑧⑨②①：判定逻辑留在 resynth.rs，MCP 不复制；锁与指纹的主人是 resynth 管线，MCP 不写自己的锁语义；resynth 不改源文件、只写 locks/ 与 gen/，租约挡的是 propose/commit 对源文件的修改，所以不查租约（冻结段仍由 resynth_one 按句拒绝，与 CLI 一致）；缓存命中直接复用、不重复合成，同一 run() 使 MCP 与 CLI 结果确定一致；dry_run 先算成本再决定；单句失败只进 outcomes 里的 failed，不整个拒绝调用；状态全在磁盘锁文件里，MCP 不持有 resynth 状态；返回结构化 outcomes，AI 按需读，不读音频；重合成是执行已有旁白文字的决策，不产生新意图，所以不走 propose/commit 变更集。错误语义：`run` / `dry_run` 的 Err → `Reject invalid`（旁白不存在、工程无效、缺 MIMO_API_KEY，各带 fix 提示）；单句合成失败不是工具错误，是 outcomes 里的 failed。残留：真实 MiMo 合成未用真实 key 调过网（测试只覆盖 stub / cached / dry_run 路径，真实合成路径复用 resynth.rs 已有 Mock 测试覆盖）。

### 7.5 库的物理形态

#### 7.5.1 素材文件存在哪

代码现状（读码确认）：`run_ingest` 把输入文件**复制**进工程 `media/`（平铺，原文件名；
同名不同内容改名 `<stem>-<hash 前 8 位>.<ext>`），`src` 即工程内相对路径。注意一个如实写出的出入：
design.md §3.1 第 3 条写“只引用，不复制”，而 C-M1 已实现的 ingest 是复制——本文沿用 ingest 现状
（复制口径），§3.1 的“只引用”是否要修订，交 parent 定，不在本文硬编（见未决 U19）。

**D57：素材文件按来源分子目录存放在工程 `media/` 下（`media/user_upload/`、`media/pixabay/`、
`media/openverse/`、`media/x/`、`media/youtube/`、`media/incompetech/`、`media/fma/` …）；
过渡期（分子目录未落地前）先按 ingest 现状平铺入库，来源只由 `provenance` 表记录，不靠目录。**
原则⑤⑨：目录即来源的可读标记：人在文件管理器里一眼看到文件从哪来；工程文件夹整体移交 / 备份时，
目录结构本身就是记忆的一部分（原则⑨）。平铺过渡期是诚实的降级：`run_ingest` 今天把目标路径写死为
`media/<dest_name>`，分子目录要改目标路径生成（待实现阶段核实），在改动落地前不靠目录认来源——
`provenance` 表是唯一的来源真相源，目录只是可读的冗余。

#### 7.5.2 库是每工程一份，还是跨工程共享

| 方案 | 利 | 弊 |
|---|---|---|
| 每工程一份（推荐） | 工程自包含：文件夹整体可 git / 备份 / 移交（design.md §3.1“一个工程 = 一个文件夹”）；删除 / 重跑 / 授权变更的归属清晰；`vectors.bin` 与本工程 `index.yaml` 的 `desc_hash` 一一对应 | 同一文件进两个工程时，VLM 描述与 embedding 各算一次；多占磁盘 |
| 跨工程共享库 | 省磁盘、省重复调用 | 谁有权删 / 重跑 / 改授权说不清；一个工程的 `drop_src` 会误伤另一个工程的锚点；`vectors.bin` 与多个 index 的一致性是持续成本；违背“记忆存在工程里” |

**D58：库每工程一份——素材文件、`media/index.yaml`、`provenance` 表、`media/vectors.bin` 全在工程内；
工程外只允许一个“下载缓存”（按内容哈希去重的原始文件暂存），缓存只做下载层去重，不参与任何事实
（索引、`provenance`、向量都不读它）。** 原则⑤⑨③：共享库会让两个工程对同一文件的描述、授权、向量
各执一词；记忆存在工程里（原则⑨）：工程文件夹是记忆的单位，不是共享库。重复计算的代价是可接受的
（原则③：看是一次性成本，同一文件进两个工程各算一次描述 / 向量，是有界的一次性成本；反之共享库的
一致性维护是无界的持续成本）。缓存暂不建（见 D111）；共享库如果以后要做，应是
“库本身作为一个工程”的另一个设计，不是本文改口径。

### 7.6 图片 VLM 入库命令（D98）

**D98——`clip ingest-image <DIR> <FILE...>`：图片的正式入库命令（已定 2026-12-03）：**
- 此前 `clip collect` 只落图片文件 + provenance + sidecar JSON，没有任何命令写 `media/images.yaml`
  （U24 live 的 images.yaml 须手写）；本命令是图片的正式入库入口，与视频/音频的 `run_ingest` 平行。
  用法：`clip ingest-image <DIR> <FILE...> [--no-vlm] [--force] [--json]`。
- 复制与去重：文件复制进 `media/<来源子目录>/`，D57 同款（内容哈希去重、同名不同内容改名
  `<stem>-<hash 前 8 位>`；sidecar 定平台与 provenance 行、risk 按 D31 重算；复用只在旧 src 有图片行时成立）。
  扩展名只认 jpg/jpeg/png/webp（mp4 等必须先拦——`probe_image` 会误读视频流的宽高）。
- 尺寸：`probe_image`（ffprobe 读第一个视频流的宽/高，读不到或为 0 报“不是图片文件”；图片无时长，
  不走要求 duration 的视频 `probe`）。
- 描述：走 C-M1 已有的 VLM 链路（`describe_image`：同一模型 Nemotron 3.5 Super VL、同一四字段结构、
  推理默认关、同一防幻觉句、同一景别标尺），但**单图只发一次**：新提示词 `PROMPT_IMAGE` 由 3 帧版
  `PROMPT` 派生，只把“3 帧”换成“一张图片”，其余同款；不复用 `describe` 的 3 帧调用——3 张相同图
  等于 3 倍 token 买零信息（原则②③）。`--no-vlm` 或无密钥时 desc 留空 + warning；VLM 失败只记
  warning 不中断整批；缺描述的行不进候选（D71 同款）。镜头之间 sleep 4 秒（`VLM_SLEEP`，免费档限流，
  与视频同款）。
- id：`img:<sanitize_stem>`（改名时加 `_<hash 前 8 位>`）；复用时不重调 VLM（`--force` 才重描述，
  与视频复用口径一致）；写 `media/images.yaml` 行（`write_images`，BTreeMap 排序、逐字节确定）+
  sources/provenance 进 index.yaml（读 existing、插 `sources[src]=hash` 与 provenance 行、调既有
  `write_index`；复用时旧 provenance 行原样保留，缺失才补，D44）。`risk=unknown` 的行照常入库
  （provenance 如实记），`lookup_images` 默认不返回 unknown（既有口径，不在本命令另设过滤）。
- **向量（D102，见 §7.7）**：写完 images.yaml 后调 `embed_fresh_items` 给新鲜图片算向量
  （整描述一条 + 三字段各一条；失败只记 warning，不中断整批，与视频钩子同款；无密钥时跳过）。
  D98 初版“向量明确不写”的口径已作废（当时 `run_embed` 会清掉非镜头键，见 D102）。
  原则③：看是一次性成本——描述算一次永久缓存进 images.yaml，复用不再算。

### 7.7 图片向量进 vectors.bin（D102）

**D102——图片向量正式进 vectors.bin（D98 残留收口，已定 2026-12-04）：**
- 问题：D98 定了向量明确不写，原因是 `run_embed` 会把 vectors.bin 里非镜头键全清掉，现在写会被下次
  `clip embed` 静默删掉；且 `lookup_images` 纯文本匹配、向量无人读。
- 定案：条目键放宽为条目 id——`shot:…`（镜头整描述）、`img:…`（图片整描述）、`img:…#subject|#action|#environment`
  （图片单字段向量）。`VectorEntry.shot` 字段名保留（文件格式不变），文档注明存的是条目键。
  模型/维度/哈希口径不变（Qwen3-Embedding-8B，4096 维，`desc_hash` 绑定文本；force 全重算）。
- 清理口径：`run_embed` 与 `embed_fresh_shots` 的 retain 改为“键属于 index shots，或属于 images.yaml
  图片（含 `#field` 派生键，其主人是图片行）”——图片删了派生键一并清掉（原则⑤：条目只有一个主人
  index/images.yaml，sidecar 不能比它多出条目）。
- 写入两路：`clip ingest-image` 写完 images.yaml 后调同一嵌入钩子（`embed_fresh_items` 泛化版）给新鲜
  图片算向量（整描述一条 + 三字段各一条，见 `image_embed_items_for`；失败只 warning）；`clip embed`
  回填时镜头与图片同跑一次（`plan_embed` 泛化为条目 (key, text) 列表 `plan_embed_items`），图片键不再被清掉。
- 向量读方：`lookup_images` 仍是纯文本匹配（Generate 的 lib-image produce 用，不接向量）；向量召回
  走 `clip find`（D105：整描述向量召回下限 0.55）与生图反向检查（D103：`img:<id>#field` 键供字段余弦）。
  原则②③：向量是入库时一次性算好的缓存（原则③），检查与召回只读存量、零 token（原则②）；一个向量
  两处读（find + 检查），不重复算。

## 8. 反向检查

总口径：反向检查是 §8 五步里“生成/查找”之后、“锁定”之前的一道关，但**关的严厉程度按 kind 分档**——
只有“错了会进成片、且系统无法纠正”的才拒绝；能纠正的警告并标注；模型自己写的东西（描述、转录）不可全信，
检查结果本身也要留痕。检查结果一律写进该产出的记录（锁文件条目或查找结果的理由字段），不只打印在终端上。

已核实的现状（本节的事实底座）：
- **TTS 反向检查**（`crates/clip/src/resynth.rs`，已实现）：本地 faster-whisper 转录后与原文比对，
  `similarity_permille`（归一化字符级编辑距离）；`ASR_WARN_PERMILLE = 900`；相似度 < 0.9 时只警告并标注
  （`detail` 里写“低于 0.9，可能有读错的字”），**不阻塞锁定**；转录失败时标注“反向检查未完成”，
  仍锁定，词时间回落到等比估算（`words_estimated: true`）。词时间对齐另有 `ALIGN_MIN_PERMILLE = 500`
  的回落门，与反向检查的 0.9 是两个门，不要混用。
- **音乐入库**（`crates/clip/src/ingest/music.rs`，已实现）：`MusicDraft { src_file, bpm, meter,
  first_bar_s, bars, confidence }`；拍号固定 4/4（`METER = 4`）；BPM 取整 `snap_bpm`；小节数
  `bars_for`；置信度门 `CONFIDENCE_MIN = 1.5`，低于 1.5 **拒绝写音乐条目**并提示用 `--bpm` 指定。
  1.5 是实测标定值（白噪声约 1.01–1.04，真实 BGM 1.58），注释自认“余量不大，仍是暂定口径，
  需更多真实曲目校准”。**这个 1.5 是入库时的节拍检测门，不是反向检查的响度阈值**，两者不要混用。
- **VLM 描述链路**（`crates/clip/src/ingest/vlm.rs`，已实现）：模型
  `openrouter/nvidia/nemotron-3.5-super-vl:free`（走 Magpie）；请求体 `temperature: 0`、
  `max_tokens: 500`、`reasoning: { effort: "none" }`（推理默认关是硬性要求）；每镜头抽 3 帧
  （25%/50%/75% 处）；提示词含防幻觉句“只写画面里能看到的，不要推断画面外的具体地名、人名、事件原因”；
  返回四字段 `{景别， 主体， 动作， 环境}`，景别经 `normalize_scale` 确定性归一化，再过
  `validate_brief` 校验。
- **Generate 现状**（`crates/core-collab/src/lib.rs:689-706, 848-854`，已实现）：`apply_generate`
  只认 `tts`，其余 kind 走 `generate_missing` 拒绝。
- **响度现状**：仓库里**没有**针对音乐文件的实测响度字段。`core-compile` 的 `loudness_db` 是另一回事——
  段落内人声与音乐 `level` 的电平差（`0 - level`），不是对音频文件量的响度。本节响度的“量与阈值”
  因此全部写待定（见 D63、未决 U13）。
- **验收方法先例**（`docs/c-m2-recall.md` §12）：排序修复先在真实向量上跑模拟得预期，再在 second 本机
  live 重跑、逐项比对一致；不一致时修实现、不改断言。本节的库查找类验收沿用同一做法。

### 8.1 TTS：沿用 resynth 现状，C-M3 里不变

**D59（TTS 反向检查口径不变）**：C-M3 不改 `resynth.rs` 已实现的口径——ASR（本地 faster-whisper）
转回文字与 `narration.yaml` 原文比对，`similarity_permille`；≥ 0.9 通过，< 0.9 只警告并标注
（`asr_permille` 写入锁文件条目，`detail` 写明低于 0.9），**不阻塞锁定**；转录失败标注
“反向检查未完成”，仍锁定。原则⑦、⑧：同一口径在所有 kind 里行为一致，不因 C-M3 改动而漂移；
警告要写清数值与后果，不静默接受，也不拿一次转录失败阻塞整句旁白。

**D60（TTS 检查只在“新合成”时跑，缓存命中不重跑）**：锁文件哈希命中（文本与声音包未变）时直接复用，
不重新调 ASR。原则③、⑦：同一音频的转录结果已随锁文件存下，重跑是重复花钱；缓存命中与否不改变检查结论。

**D61（TTS 检查结果的归属）**：`asr_permille` 与 `words_estimated` 只写进锁文件条目，不写回
`narration.yaml`。原则⑤：文字是 `narration.yaml` 的，检查结果是锁文件的。

### 8.2 音乐：节拍复用入库结果，响度已校准（D96）

**D62（音乐节拍检查 = 复用入库时已算的值，不重算）**：反向检查的节拍侧直接读 `MusicDraft` 入库时写进
索引的 `bpm / meter / bars`，与槽位要求（`fit: bars` 所需小节数、段落切点吸附的目标）做确定性比对；
小节数不够用时拒绝进入该槽位候选，理由写明“需 N 小节、实有 M 小节”。原则③、④：节拍检测是一次性成本，
入库时已算过；C-M1 的 `CONFIDENCE_MIN = 1.5` 门已在入库时把不可信的 BPM 挡在库外，反向检查不再重复检测；
小节数够不够是算术，交给程序，不靠模型判断。

**D63（音乐响度检查：只定“在哪量、存在哪、什么处置”，量与阈值已定，见 D96）**：响度在**入库时量一次**、
以数值字段存进音乐条目（与 `bpm` 同口径），查找/反向检查时只读这个数，不对音频文件重算。
量与阈值已按真实配乐库实测校准后定（D96，未决 U13 已结掉），仿 `c-m2-recall.md` §6 的做法
（真实分布定阈值，不拍脑袋）；仓库现有工具链核实：`scripts/music_beats.py` 只做节拍检测、无响度函数，
本机 ffmpeg 8.1.2 带 `loudnorm` 滤镜，可直接产出该量——所以接 ffmpeg，不另起助手脚本。处置分两档（见 D64）。

**D64（音乐响度处置：可纠正的警告，不可纠正的拒绝）**：响度偏离但在系统可纠正范围内的（即调
`content.yaml` 的音乐 `level` 能补回来的，`level` 是 design.md §6.8 已有的机制），只警告并标注，
同时在检查结果里给出建议 `level` 值，**不阻塞、不拒绝**；响度落在不可纠正区间的（近静音或削波，
区间边界见 D96），拒绝进入候选，理由写明实测值与区间。原则④、⑦：电平可调是系统的事，
不拿它为难人；警告与拒绝的边界是确定的规则，不是临场判断；与 D59 同款的“警告不阻塞”口径。

**D96（音乐响度校准值，U13 已定 2026-12-03）**：量 = ffmpeg loudnorm 的综合响度（LUFS，`input_i`）
+ 真峰（dBTP，`input_tp`），EBU R128 单次测量，不做归一化、不写文件；RMS dBFS 作对照实测后弃用
（与 LUFS 走势一致、差约 3.5 dB，但无感知加权、无门限，loudnorm 是标准量且代码已实现）。
样本 10 个真实音频文件（2 首独立配乐、3 个成片混音、3 条开罗实拍音轨、2 段旁白；
见 `~/workspace/clip-acceptance/u13-u20-calibration/CALIBRATION-REPORT.md`）：
- 目标响度 `LOUDNESS_TARGET_LUFS = -16.0` LUFS（播客/语音主导标准；落在两首独立配乐 -13.08 / -23.52 之间：
  vibe-bgm 高 2.92 dB → 警告建议 level -3 dB，yangguan 低 7.52 dB → 通过）。
- 可补最大衰减 `LOUDNESS_MAX_ATTEN_DB = 12.0` dB（拒绝线 -4 LUFS：最响真实音乐 -13.08 离线 9 dB；
  商业母带最响约 -8 LUFS 仍可纠正；0 dBFS 正弦波实测 -2.95 LUFS 落在拒绝区）。
- 近静音下限 `LOUDNESS_SILENCE_FLOOR_LUFS = -60.0` LUFS（最静真实音频 -43.92，离下限 16 dB；
  -60.05 LUFS 探针被拒绝；数字静音 loudnorm 给 `-inf`，解析后非有限值 → NotMeasured，不进拒绝档）。
- 削波真峰上限 `LOUDNESS_CLIP_TRUE_PEAK_DB = +1.0` dBTP（旧测试常量 -1.0 被证伪：10 个真实文件里
  4 个真峰高于 -1.0，含 C-M1 校准曲 vibe-bgm -0.75 与开罗实拍 +0.34；最高实测 +0.34，+1.0 留 0.66 dB 余量）。
- 处置：偏响且差值 ≤ 12 dB → 警告 + 建议 level（-diff 取整，-60..0）；差值 > 12 dB、或 < -60 LUFS、
  或真峰 > +1.0 dBTP → 拒绝，理由写明实测值与区间；比目标轻但高于静音下限 → 通过
  （level 只能衰减，补不回来也不为难人）。
- 落盘：`analyze` 在节拍草稿建成后调 `attach_loudness` 实测一次，写进 `MusicDraft` →
  `IndexMusic` → `media/index.yaml` 的 music 行（`loudness_lufs` / `true_peak_db`，保留一位小数；
  测不出记 None，不写字段、未动条目逐字节不变）；core-model `Music` 与 core-store raw `Music`
  同款贯通（旧库行无字段 → None）。检查（`clip execute`）只读存量，不对音频重算；
  锁记录 check 写 `loudness`（pass/warn/reject/not_measured）+ 实测值 + 警告档的 `suggested_level_db`。
- 旧库处置：无响度字段的音乐条目 → NotMeasured → Incomplete，标注后继续锁定；
  回填走 `clip ingest --force` 全重算（既有机制，哈希一致复用旧条目时不量，所以必须 --force），不新开命令。
原则③（入库量一次永久复用）、⑤（响度事实只有一个主人：入库时的实测值）、⑦（分档是确定的算术）。

**D65（音乐检查不碰 C-M1 的 1.5 门）**：入库置信度门 `CONFIDENCE_MIN = 1.5` 维持原样、仍是入库时的
拒绝条件；反向检查不复核置信度、不改该阈值。原则⑦：同一数字只在一个地方做决定，不在两个环节重复裁决；
1.5 本身仍是暂定口径、待更多真实曲目校准（C-M1 遗留，见 U21），C-M3 不借反向检查之名悄悄改它。

**注记（2026-12-02 执行命令 lane 的临时口径，已由 U13/U20 lane 结掉）**：
- **响度 NotMeasured（旧库）**：D63 定响度在入库时量、检查只读存量；旧库音乐条目无响度字段时
  响度走 `classify_loudness(None, …)` 的 NotMeasured → check 记 Incomplete（D10：标注后继续锁定），
  note 写“响度未实测：旧库无响度字段（`clip ingest --force` 回填），本次不阻塞锁定”。
  新入库的条目已有响度字段，按 D96 分档。
- **interim 阈值 500（已作废）**：生图比对的总分阈值曾用 interim 值 **500‰**（U20 未校准前的临时值，
  与 resynth 的 `ALIGN_MIN_PERMILLE = 500` 同量级）；2026-12-03 按真实图片库校准为 **300‰**（D97），
  2026-12-04 度量换成语义后重校准为 **650‰**（D103，D97 的 300‰ 作废）；
  所用阈值写进锁记录的 check 里（`threshold_permille: 650`）。

### 8.3 生图：库图用入库描述比对，VLM 现场重写只留给生成槽位

先讲清本节最容易误解的一点：**C-M3 库优先阶段没有生图服务商，所以“生图反向检查”没有生成物可查**。
本节把它拆成两段，分别落地：

**D66（库里找来的图：反向检查 = 入库描述与 spec 的字段比对，零 token、零新 VLM 调用）**：库图在
C-M1 入库时已有 VLM 四字段描述（`vlm.rs` 链路，存进索引）；查找命中后，反向检查直接拿这份**已存描述**
与 `gen` spec（§8 例：`spec: { subject, framing }`）做字段比对，不重新调 VLM 写描述。
原则③、②：描述是入库时一次性付过的成本；对同一张图反复调 VLM 写描述是重复花钱；比对只读四字段文本，不读像素。

**D67（比对内容：四字段逐字段比对，景别是硬项、其余三字段是分项）**：`framing` 对 `景别`
（经 `normalize_scale` 同款归一化后等值比较，不等即本项不通过）；三字段**字段对字段**算相似度：
spec 的主体对入库 `主体`、spec 的动作对入库 `动作`、spec 的环境对入库 `环境`（各算
`similarity_permille`，度量复用 `resynth.rs` 已有的同名函数、同一口径，不另起一个相似度）。
总分取三字段相似度的**最小值**（短板决定，不用均值掩盖某一字段完全跑偏）。
注记（2026-12-02 实现阶段澄清）：D67 初版“`subject` 对 `主体 / 动作 / 环境` 三字段逐字段算相似度”
按字面读成“一个 subject 短语分别比三个字段、取最小值”时，总分几乎恒为 0（一个短语不可能同时像动作
又像环境），降级恒成立、检查失去意义；唯一能让“最小值规则”与“降级注明低了哪一字段”同时成立的读法
是字段对字段。一句话 spec（只有 subject）**不展开**——展开缺口已定，见 D100。
总分语义与阈值按字段对字段的读法定，不再按字面读法。
原则④、⑤、⑦：比对是确定性程序，不靠模型再判断一次；比对的输入只有两方：spec 与入库描述，
不引入第三份描述；最小值规则是确定的，不随字段多少漂移。

**D68（库图比对低于阈值：降级并注明理由，不硬过滤；景别明确冲突除外）**：总分低于阈值的库图不从候选里删除，
只在排序里降级、理由写明哪一字段低了多少分（与 `c-m2-recall.md` D13/D14“已用降级、画质只 tiebreak”的
同款做法）；但 `framing` 与入库 `景别` 明确冲突（超出相邻一档，C-M2 D29/D30 同款容差）时硬过滤。
阈值已按真实图片库校准为 **650‰**（D103，U20 已结掉；D97 的 300‰ 是字符级 Levenshtein 分数的阈值，已作废），换描述模型重校准。原则⑧、①：描述是模型写的、
可能错，硬过滤会错杀正确答案；降级让人一眼看到为什么沉底；用户明确写出的景别是意图的一部分，冲突即不合法。

**D100——一句话 spec 的 brief 展开缺口：不展开，只比已指定字段（已定 2026-12-03）：**
- 问题：D67 注记原要求“调用方先把一句话 spec 展开成四字段 brief 再比对”，但 execute 从未展开，
  只记 `spec_fields` 区分“未指定”与“不匹配”——一句话 spec（只写 subject）时 action/environment
  空串比对得 0，总分恒 0、恒降级（U13+U20 lane 留下的设计缺口）。
- 定案：**不展开**。比对只能检验用户实际写出的意图；没写的字段不是要求。`compare_image_desc` 加
  `specified: &[&str]` 参数（由 `expand_image_brief_fields(spec_fields)` 从 `spec_fields` 算出，
  framing 不进总分）：只比写了的字段，没写的字段不参与总分、记 `None`（不编 0 分），总分 = 已指定字段
  相似度的最小值；一个字段都没写时总分 0、降级并注明“无可比对字段”；理由只写已指定且低于阈值的字段。
  `ImageDescCheck` 的 subject/action/environment_permille 由 i64 改为 `Option<i64>`；execute 调用点
  传 specified，`LockCheck` 的三个 permille 字段直接透传 Option。
- 未采纳的建议（留档）：“execute 侧把一句话 spec 展开成四字段 brief 再比对”：展开规则必须是确定性程序
  （原则④⑦），不能靠模型临场判断；而一句话里没有的动作/环境，任何确定性程序都编不出来——展开等于
  编造用户没写的要求，再拿编出来的要求去降级，违背原则⑤（意图的主人是用户写出的 spec）和⑧
  （没写 ≠ 错写）。未指定与不匹配的区分保留：`spec_fields` 照常进锁记录 check，理由只提已指定的字段。
- 残留：字符级 Levenshtein 看不懂同义词的度量局限已结（D103，见下：字段相似度改余弦，阈值重校准为 650‰）。

**D103——字段相似度换成语义度量，阈值重校准为 650‰（U20 残留收口，已定 2026-12-04）：**
- 问题：`compare_image_desc` 是字符级 Levenshtein，live 实测“大火” vs “燃烧的车辆和浓烟”主体 0‰，
  同义词完全看不懂，阈值修不了（U20 既有残留；D97 的 300‰ 是按 Levenshtein 分数定的，换度量后不能沿用）。
- 定案：字段相似度换成基于 embedding 的余弦相似度（复用 C-M2 的 Qwen3-Embedding-8B 向量与余弦口径，
  `cosine_permille = round(cos × 1000)` clamp [0, 1000]）；总分仍是已指定字段相似度的最小值（D67/D100
  不变）；函数保持纯函数，调用方传 spec 字段向量与入库字段向量（`FieldVecs`，按 subject/action/environment
  顺序）；任一侧缺失 → 该字段 `None`（不参与总分，不编 0 分，与 D100 同款）；已指定字段无向量可比 →
  Demote 警告“无语义向量可比”，仍锁定（D68 同款：降级不删除候选）。
- 向量来源（原则③：入库时算好，检查零 token）：入库字段向量来自 vectors.bin 的 `img:<id>#field` 键
  （D102，入库时算好）；spec 字段向量由 execute 时一次批量 embed（每条 image 条目至多一次调用）；
  无密钥/调用失败 → spec 向量全 None → Demote。
- 阈值 **650‰**（D97 的 300‰ 作废）：校准样本与 U20 同款语料（A7 样片 5 镜头 + C-M1 验收库 + U24 两张真帧，
  匹配 10 对、跨事件不匹配 58 对），在 second 上调 Magpie embeddings（`openrouter/qwen/qwen3-embedding-8b`）
  实测 160 条文本、4096 维。字段总分（3 字段余弦的最小值）：匹配 10 对 [0.77, 0.78, 0.78, 0.8, 0.848,
  0.863, 0.898, 0.906, 0.928, 1.0] 最低 0.77；跨事件不匹配 58 对最高 0.545、p50 0.461、p90 0.512；
  同事件不同镜头（同一场火不同机位）最高 0.928——是同一事件、不是误判。阈值扫描 0.55/0.60/0.65/0.70/0.75
  均匹配通过 10/10、跨事件误通过 0/58；650 落在间隙 (0.545, 0.77) 正中。旧度量下 3 对匹配失败
  （0、166、166）在新度量下全部通过（同义词对余弦 [0.88, 0.86, 0.88] → 860‰）。
  校准脚本与完整报告见 `~/workspace/clip-acceptance/u102-calibration/`（`u102-calibrate.py` +
  `CALIBRATION-REPORT.md`）。换描述模型重校准（D68/D97 同款口径保留）。
- 原则①⑦：度量局限说清、不拿阈值冒充语义理解（D97 的教训）；阈值是确定的、可复现的数（校准分布在案）。

**D114——D103/D105 阈值样本扩充后仍维持（已定 2026-12-04）：** D103 的匹配样本只有 10 对，
太小。用真实图片/描述扩充后重跑阈值扫描（补充报告见
`~/workspace/clip-acceptance/u102-calibration/CALIBRATION-SUPPLEMENT-2026-12-04.md`，原报告与原
向量未动）。新增匹配 15 对（C-M1 库未进 matched 集的镜头：arkansas.2、columbus.2/.4/.5/.6/.7/.8、
dymer.2/.3/.5/.7/.9/.11/.12/.13，手写同义 brief）+ 跨域描述 4 条（min_explainer：主持人/演播室、
工厂/黄昏、报表/办公室）；匹配 10→25 对、跨事件不匹配 58→440 对、新增跨域 100 对、同事件不同镜头
32→160 对；新嵌 136 条文本（4096 维，同一模型，走 second 上 Magpie）。结果：匹配最低 0.638
（columbus.4，查实是 brief 写松了——环境 brief 加了描述里没有的“撞坏的”），跨事件最高 0.629，
间隙从 (0.545, 0.77) 收窄到 (0.629, 0.638) 只剩 0.009；650 时匹配通过 24/25、跨事件误通过 0/440；
不降到 600（会让 0.629 那对误通过，错图静默锁定更坏）。整描述余弦：匹配最低 0.750，跨事件最高
0.646，≥0.55 有 24/440（U102 报告“0/58”是小样本假象），但全部误召回排在真匹配之下，0.55 维持
（下限的活是截长尾、精度由排序保证；升到 0.70 会逼近真匹配最低 0.750，有漏真图风险）。**结论：
650‰ 与 0.55 下限都维持，不改。** 原则⑦：阈值只按实测分布定；间隙收窄是事实，如实写进报告，
不因为“间隙变小”就去挪阈值凑好看——650 仍在间隙上沿、误通过仍为 0。

**D97（生图比对阈值校准值，U20 已定 2026-12-03）**：阈值 **300‰**（interim 500‰ 作废）。
样本：真实 VLM 描述 20+ 条（A7 样片 5 个镜头 + C-M1 验收库 15+ 个镜头 + U24 两张真帧）；
匹配样本 10 对（同一画面意思的同义改写 brief vs 同一描述），总分
`[0, 166, 166, 400, 428, 500, 545, 555, 571, 1000]`；不匹配样本 90 对（i 号 brief × j 号描述，
i≠j），其中跨事件 58 对**全部恰好为 0**，同事件 32 对分布 0–500。
推导：阈值 300 时匹配通过 7/10、跨事件误通过 0/58；interim 500 时匹配仅通过 5/10、跨事件误通过同样 0/58；
300 落在平台区（166, 400] 正中——该区间内匹配通过率与跨事件误通过率都不变，300 取整、居中。
阈值只管降级线（D68：低于阈值降级注明理由，不删除候选；景别明确冲突另走硬过滤），写进锁记录 check
（`threshold_permille: 300`）。
**作废（2026-12-04，D103）**：300‰ 是字符级 Levenshtein 分数的阈值，度量换成余弦后不能沿用；
本段只留档（校准方法与样本仍有效，数值已换成 D103 的 650‰）。原残留均已结：① 3 对匹配失败
（0、166、166）是字符级 Levenshtein 看不懂同义词（“着火的楼” vs “燃烧的建筑物”、“撞坏了停着不动”
vs “车头损毁静止”）的度量局限，已由 D103 的语义度量结掉；② 一句话 spec（只写 subject）时
action/environment 空串比对得 0、总分恒 0 恒降级，已由 D100 结掉（不展开，只比已指定字段）。
校准脚本与完整报告见 `~/workspace/clip-acceptance/u13-u20-calibration/`（`u20-calibrate.py` +
`CALIBRATION-REPORT.md`）。原则⑦（阈值是确定的、可复现的数）、①（度量局限说清，不拿阈值冒充语义理解）。

**D69（生成槽位接通后，生图反向检查才启用 VLM 现场重写）**：将来接上生图服务商时，对每张生成图：
用 C-M1 已有的 `vlm.rs` 链路（同一模型、同一提示词、推理默认关、同一四字段结构）现场写描述，再按
D67 同款字段比对与 spec 比较；低于阈值的生成图按 D68 同款处置（降级并注明理由，是否重生成由调用方按成本
决定，本文不定）。在 C-M3 库优先阶段，**这条只留槽位与 provider 包抽象，不实现、不跑、不测 live**。
原则④、③：检查逻辑与 provider 无关，同一比对函数服务库图与生成图；现在没有生成物，提前为不存在的图
跑 VLM 是无收益的成本。

### 8.4 视频：库命中不另做反向检查

**D70（视频库命中：不新增反向检查，入库结果就是检查结果）**：§8 没有单独写视频的反向检查，本文明确：
库查找命中的视频**不做**额外的反向检查。入库时已有的描述（VLM 四字段）、画质评分、ASR 词文本就是它的
检查结果；查找时只复用 C-M2 召回（向量/实体/时间/规则四路）与硬过滤（授权、景别、时长），不再为“检查”
多跑一次模型。原则③、②：入库时已理解一次，再查一次没有新信息，只有新成本；查找只读索引文本，不读帧。

**D71（缺描述的视频不进图像路候选）**：索引里没有四字段描述的视频（人工未填、VLM 未跑），不进入按描述召回
的候选；它仍可经时间/规则路（同 src 邻居）出现，但理由须注明“无描述”。原则⑦、⑤：缺数据不悄悄放行
（`c-m2-recall.md` D6 同款）；描述缺失是事实，写进理由，不编一个假描述顶上去。

**D72（视频生成槽位接通后的反向检查，只留槽位）**：将来接上生视频服务商时，对生成视频抽帧走 VLM 描述
（D69 同款链路）+ 音轨走 ASR（如有语音），再按 D67/D68 同款比对；C-M3 阶段不实现。原则④：与 D69 同款。

### 8.5 图表/地图：只校验数据，数据源是 spec

**D73（图表/地图反向检查 = 数据等值校验，不看画面）**：校验三项，且只校验这三项——（a）数值：渲染所用的
每个数据值与源描述里写的值逐项相等；（b）标签与单位：轴标签、图例、单位与源描述一致；（c）范围：时间范围、
数值范围与源描述一致。不校验配色、字号、布局美观（那是风格包的事，不是数据的事）。原则④、①：
等值比较是程序能做的确定性检查；§8 原文“图表只校验数据”的直接落地；图表的意义就是数据，画面只是执行结果。

**D74（数据源的唯一主人是源描述）**：待校验的数据只能来自 `generators.yaml` 里的 gen spec（确定型生成
只存源描述，§8）；插件（若接，见 §9）必须随产物返回一份“渲染所用数据回执”（它实际画了什么数），
比对是 spec 与回执的逐项等值；回执与 spec 不一致时拒绝入库并报错，不静默接受。原则⑤、⑦：数据归 spec，
插件只负责画；不一致就报错，不猜哪边对。

**D75（不接插件时没有数据可校验，也就没有“检查通过”的图表）**：若最终决定不接 geo-base 插件
（§9 分支 B），chart kind 直接按 §9.4 的拒绝文案拒绝，不存在“先放一张占位图、以后再校验”的中间态。
原则⑦：没有数据源就没有可校验的图表，不编一个假通过。

### 8.6 失败档：failed_check（D112）

**D112——反向检查“失败即进待决队列”的阈值（U7 已定 2026-12-04）：** D10 的例外（产出与源描述
完全无关时记 `failed_check`）里“完全无关”的阈值按真实失败样本校准，不是拍脑袋。校准报告见
`~/workspace/clip-acceptance/u7-calibration/CALIBRATION-REPORT.md`。
- TTS：`asr_permille < 100` 时记 `failed_check`（锁记录 `locks/tts.lock.json` 条目加 `failed_check:
  true`，只在触发时序列化；旧条目无此字段，读作 false、写回逐字节不变）。校准：正确配对 960–1000‰
  （锁文件旧记录 n:S1.1 为 666，本次重跑同一音频得 1000——同一音频两次转录可差 334‰）；交叉错配 6 对
  0–80‰（最高 80）；静音 0；英文访谈 vs 中文原文 0。失败档 100 落在 (80, 666) 之间，远离正确配对
  下沿（转录抖动 334‰ 够不到 100）。TTS 仍保留“< 900 警告”一档（低于 900 只警告并标注）。
- image：execute 时 `compare_image_desc` 总分 < 200‰ 时 verdict 记 `failed_check`（不是 `warn`）。
  校准：540 对不匹配全部 ≥222‰，200 低于全部不匹配，是保守 tripwire；匹配侧最低 0.638，失败档远在
  其下。零字段总分 0 不算失败（无可比对字段是“无证据”，不是“完全无关”）：判定要求至少一个字段有分。
- music / video 不设失败档：music 节拍不够与响度拒绝在 execute 里已是拒绝锁定（比 `failed_check`
  更强）；video 不新增检查（D70），只验条目仍在库里。
- 失败档的后果：**仍锁定、不阻塞、不删除**；锁记录 `check.verdict` 记 `failed_check`；execute 汇总
  行单列“失败检查 N 条”；待决队列 = 锁文件里 verdict 为 `failed_check` 的条目（不另建文件）。
  原则⑧：检查的目的是让人看见问题，不是让程序替人决定产出能不能用——失败档只记一笔、不替人删锁。

## 9. geo-base 确定型生成插件的接缝（只写接口形态，不决定接不接）

本节只定插件长什么样、落在管线哪一步。**接不接是待定①，等用户定**，下面两个分支是条件分支，
不是二选一的结论。

### 9.1 插件要暴露的接口

**D76（插件接口：一个纯渲染函数 + 版本号）**：插件暴露一个函数形态的接口（语言内调用或子进程均可，
实现阶段定，不影响接口形状）：
- 输入：`{ spec, style_pack, plugin_version }`，其中 `spec` 是源描述（含 chart kind、数据表、
  标题/标签），`style_pack` 是风格包引用，`plugin_version` 是插件版本号。输入里**没有随机种子**——
  确定型生成不需要种子；输入里**没有时钟、没有网络**。
- 输出：`{ artifact, cache_key, rendered_data, plugin_version }`，其中 `artifact` 是渲染产物
  （文件路径或字节），`cache_key` 是输入的哈希，`rendered_data` 是 D74 要求的数据回执（插件实际画了
  什么数），`plugin_version` 是实际渲染的插件版本。
- 确定性要求：**同一输入 → 同一字节的产物**；插件不得读时钟、不得用随机数、不得调网络；版本号写进缓存键，
  插件升级后旧缓存不悄悄复用（与 design.md §7.6 求解器版本锁同款做法：版本变了要显式确认或重算）。
- 原则⑦、④：确定型产出必须逐字节可复现；渲染是程序行为，接口里不留模型自由发挥的口子；§8（确定型
  “只存源描述，产出是可丢弃的缓存”）。

**D77（风格包与内容分离在插件侧的体现）**：`spec` 只写内容与数据，风格（配色、字体、字号、布局）
只由 `style_pack` 传入；插件不得把风格写进 `spec`，不得为迁就风格改数据（例如为凑布局删数据点）；
同一 `spec` 换 `style_pack` 只换 `cache_key` 与产物，不改 `rendered_data`。§8 原文“风格和内容分开：
提示词只写主体，风格由主题包统一注入”；原则⑤：风格归风格包、数据归 spec，各只有一个主人。

### 9.2 插件的产出落在管线五步的哪一步

**D78（落在“生成”步，锁定步只存源描述）**：§8 五步中，插件渲染发生在**生成**步（命中缓存就复用，
缓存键是 `cache_key`）；**锁定**步对确定型只存源描述（`generators.yaml` 里的 spec + `style_pack`
引用 + `plugin_version`），不锁定产物本身；**入库**步把产物当可丢弃缓存登记（可删、可重算，删了不丢事实）。
**解析**步负责合入风格包与声音包、算哈希（`cache_key` 在此算出）。§8 的分类表（确定型冻结方式就是
“只存源描述，产出是可丢弃的缓存”）；原则⑨、③：事实是 spec，不在插件的缓存里；产物可丢弃重算，
所以“看/算”仍是一次性成本。

**D79（插件产物的缓存失效只认三样东西）**：`spec`、`style_pack`、`plugin_version` 任一变了，缓存失效重算；
其余任何东西（包括上次产物的字节、调用时间）都不影响缓存。原则⑦、⑤：失效规则确定、可预测；
缓存键的主人是这三样输入，不多不少。

### 9.3 分支 A：如果接

**D80（接插件后 `Generate` 的 chart kind 走插件路径）**：`generate chart {…}` 的路径为：描述
（spec 进 `generators.yaml`）→ 解析（合入风格包、算 `cache_key`）→ 生成（插件渲染，缓存命中复用）
→ 锁定（只存源描述）→ 入库（产物登记为缓存，随后跑 D73 数据校验；校验不过拒绝入库）。dry-run 成本预估为零
（本地渲染、零 token，见 §10 验收 A3）。`generate_missing` 里 chart 一行的“没有图表生成管线”文案随之划掉。
§8 五步的直接套用；原则②③：确定型本地渲染不花 token。

**D81（接插件不改变其它 kind 的路径）**：image/video/music 仍走库查找、TTS 仍走 resynth；插件只接
chart/diagram/graph 三种 kind，不扩权。原则⑦：一个插件只干它被点名干的事，§15 样片点名 geo-base
为“确定型生成器”，不是通用生成器。

### 9.4 分支 B：如果不接

**D82（不接时 chart kind 的拒绝文案）**：`Generate` 的 chart/diagram/graph kind 继续拒绝，文案改为
（替换 `generate_missing` 现有的一行）：
> “生成图表：geo-base 确定型生成插件未接入。图表/地图暂不支持生成；可先用图片库查找找一张现成的图。”
并附下一步菜单：`[1] 用库查找找图 [2] 改用 TTS/图片 [3] 取消`。原则⑧、D75：拒绝要一次说清缺什么、
还能怎么办，不让人猜（`generate_missing` 现有注释的同款要求）；没有插件就没有可校验的图表，不给假希望。

**D83（不接不影响已锁定的其它素材）**：分支 B 的决定只关 chart kind 的门，不动 TTS 锁、不动库查找、
不动已锁定的任何素材。§8（换服务商/接不接插件不覆盖已锁定素材）；原则⑤：锁文件的归属不受插件决定影响。

## 10. 验收标准（与 stage6-plan.md C-M3 里程碑验收逐项对齐）

验收方法总则（仿 `c-m2-recall.md` §12）：凡涉及库查找排序/召回的，先在真实库、真实向量/描述上跑
离线预期（夹具或脚本），再在 second 本机 live 跑同一输入逐项比对；两者不一致先修实现、不改断言。
数字阈值已校准冻结成断言（D96/D97），不再只断言“有阈值、有记录、可复现”。

### 10.1 里程碑验收逐项

- **A1：`Generate` 四类 kind（tts/image/video/music）不再报“没有管线”**
  - 怎么测：单元测试直接调 `apply_generate`（`core-collab`）或其 C-M3 后的等价入口，四种 kind 各一次；
    集成测试走 `generate <kind> {…} slot:…` 操作（design.md §12.3 动词已存在），kind 分别为 `tts`、
    `image`、`video`、`music`。夹具：黄金样例工程 + 一个含 3 张图、2 段视频、2 段音乐的最小测试库
    （描述齐全、授权 clean）。
  - 断言：四种 kind 的返回里均**不含**“没有图片/视频/配乐生成管线”字样；`tts` 保持现有行为
    （改 voice 引用）；image/video/music 进入库查找路径（命中或“库里没有”，见 A2）。
  - 通过标准：四种 kind 全部不断言失败；`generate_missing` 的 image/video/music 三行文案被替换
    （chart 行按 §9 分支处理，见 A6）。
- **A2：image/video/music 找不到时报“库里没有”**
  - 怎么测：同一最小测试库，查一个库里肯定没有的描述（例如“火星表面行走”），三种 kind 各一次；
    再查一个库里有的描述作对照。离线预期与 second live 各跑一遍、逐项比对（§12 方法）。
  - 断言：未命中时返回文案含“库里没有”且含本次查询的描述与已搜条数（例如“库里没有：未找到与
    ‘火星表面行走’匹配的图片（已搜 3 张）”）；退出码/返回状态为“未找到”（不是错误，仿 `clip find`
    查不到时退出码 0 的口径，`c-m2-recall.md` D22）；对照查询命中且返回候选卡。
  - 通过标准：三种 kind 的未命中文案全部符合模板、无“没有管线”字样；对照命中正常。
- **A3：dry-run 给成本预估（库查找为零）**
  - 怎么测：对四种 kind 各跑一次 dry-run（TTS 复用 `resynth.rs` 已有的 `dry_run` 形态：字数、
    估算时长、`price: null` 附说明；image/video/music 走 C-M3 新增的同款 dry-run 输出）。
  - 断言：image/video/music 的 dry-run 里成本字段为零（token 0、费用 0，附注“库查找零 token、零费用”）；
    TTS 的 dry-run 保持现有输出（`price: null` 与 MiMo 限时免费说明不变）；chart kind 的 dry-run
    按 §9 分支：分支 A 为零（本地渲染），分支 B 直接报 D82 的拒绝、不给假预估。
  - 通过标准：四种 kind 的 dry-run 均有输出、无缺字段；库查找三项成本确为零。
- **A4：生图反向检查（描述比对）有结果**
  - 怎么测：用 D66/D67 的比对函数（纯函数，单测）+ 一次集成：对最小测试库里的一张图跑库查找命中，
    再跑反向检查，输出检查记录。VLM live 调用**不进**本验收（C-M3 库优先阶段 D69 的现场重写未实现；
    检查用的是入库时已存的描述）。
  - 断言：检查记录含四字段逐项比对结果（景别等值与否、三字段各自的 `similarity_permille`、总分=最小值）、
    阈值（已校准 650‰，D103）与结论（通过/降级/硬过滤）；低于阈值的图在候选里降级且理由写明低了哪一字段（D68）。
  - 通过标准：检查记录字段齐全、数值可复现（同一输入两次跑同一结果）；降级行为与理由一致。
- **A5：已锁定的素材换服务商不被覆盖**
  - 怎么测：夹具工程先锁一份 TTS（`locks/tts.lock.json` 有条目、音频在 `gen/`）与一份库查找锁定的素材
    （锁形态见 U22，仿 TTS 锁：哈希+产物路径）；然后改声音包/服务商配置（换 provider 名或换包），
    重新跑 `Generate`/编译/锁定流程。
  - 断言：锁文件条目与 `gen/` 产物字节（哈希）逐字节不变；新服务商只影响**新**生成/查找，不碰已锁条目。
  - 通过标准：换服务商前后锁文件与产物哈希全部一致（§8 原文“换服务商不会自动覆盖已锁定的素材”的直接断言）。
- **A6：chart kind 按 §9 分支验收（二选一，只验走通的那支）**
  - 分支 A（接）：`generate chart` 走 D80 插件路径，产物可复现（同一 spec 两次渲染字节一致），
    D73 数据校验有记录（逐项等值结果），dry-run 成本为零。
  - 分支 B（不接）：`generate chart` 返回 D82 文案全文 + 下一步菜单，不含“没有图表生成管线”旧文案；
    且不产生任何产物文件与缓存。
  - 通过标准：已定分支 B，只验分支 B 一组断言，分支 A 不验、也不得在验收里写成已实现。

### 10.2 阶段级验收的衔接

- **A7（样片全流程跑通，已通过 2026-12-02）**：§15 样片全流程——从入库到编译到 OTIO 导出，全程无手写 `media/index.yaml`。
  样片题材已定（U2）：**新闻类——开罗环城路大火三机位实拍**（2026-12-02 用户点选）；样片组成为 3 段实拍 + TTS 旁白主轴，无地图/图表段落。
  验收只断言流程（入库→编译→导出全通、无手写 index），题材本身由用户验收时裁决。
  - 怎么测：按 stage6-plan.md 阶段级验收原文跑一遍全流程；断言 `media/index.yaml` 由 `clip ingest`
    生成（无手写痕迹）、编译通过、OTIO 导出有产物。
- **A8（测试 + 黄金保持全过）**：`cargo test` 全过、`cargo run --quiet -- golden run` 全过、
  `cargo fmt --check` 与 `clippy --all-targets` 干净。基数说明：stage6-plan.md 写的是 2026-11-30 基线
  （182 个单元测试 + 19 个黄金用例）；C-M2 完成时测试总数已涨到 279 个——验收断言的是**当前总数全过**，
  不冻结为 182，新增测试计入总数。
- **A9（考试口径不变）**：本阶段不改题库；T2-06 / t3.montage 的“生成素材”分支仍标不在范围，
  启用评估留给下一阶段（stage6-plan.md 原文）。
- **A10（冻结钉子真机验证一并带上，已通过 2026-12-03）**：阶段 4 遗留项，阶段 6 验收时一并带上（stage6-plan.md 原文）：
  冻一段、真机看钉子。样片部署 second（clip-web-a7.service 8124 + nginx 100.92.255.94:8081），用户真机验过，改 S2 后 S1 纹丝不动。

## 11. 测试清单（按 C-M1/C-M2 惯例）

惯例说明：纯函数进单元测试（`#[cfg(test)]`，不读文件、不调网络、不调模型）；CLI/跨模块行为进集成测试
（`crates/clip/tests/`，仿 `find_cli.rs`）；阈值类测试先测边界行为（函数存在、比较方向正确），
数值本身等校准后冻结（仿 `c-m2-recall.md` §10 的 `tier_boundaries` 做法）。

### 11.1 单元测试

| 测试 | 覆盖 |
|---|---|
| `library_lookup_hit_returns_candidates` | 库查找命中：描述匹配的图/视频/音乐进入候选，附理由（复用 C-M2 `recall`，只测 C-M3 的适配层） |
| `library_lookup_miss_reports_empty` | 库查找未命中：返回空候选 + “库里没有”文案要素（查询文本、已搜条数），不是错误 |
| `library_lookup_unknown_auth_excluded` | risk 过滤：授权 `unknown` 的素材默认不进干净库召回（stage6-plan.md 决策 6 的授权分档）；`authorized: false` 硬过滤不出现（C-M2 D1 口径复用） |
| `library_lookup_attribution_flagged` | risk 过滤：授权 `attribution` 的素材可出现，但理由须注明“须署名” |
| `dry_run_library_cost_is_zero` | 成本预估：image/video/music 三种 kind 的 dry-run 成本字段全为零，附“零 token”说明 |
| `dry_run_tts_unchanged` | 成本预估：TTS dry-run 保持现有输出（`price: null`、MiMo 说明），C-M3 不动它 |
| `locked_asset_survives_provider_change` | 锁定不覆盖：换 provider 配置后，已锁条目哈希与产物字节不变（A5 的单元级） |
| `tts_asr_below_threshold_warns_not_blocks` | 反向检查 TTS 分支：相似度 < 0.9 时结果为警告并标注、状态仍为已锁定（复用 `resynth.rs` 现有测试，不重复造；此处是 C-M3 的回归断言） |
| `tts_asr_failure_marks_incomplete` | 反向检查 TTS 分支：转录失败时标注“反向检查未完成”，仍锁定（复用现有测试） |
| `image_desc_compare_fieldwise` | 反向检查生图分支：四字段逐项比对，景别等值、三字段 `similarity_permille`、总分取最小值（**已存在**，`generate_check.rs`，执行命令 lane 只接线、不重复造） |
| `image_desc_compare_low_score_demotes` | 反向检查生图分支：低于阈值降级并注明低了哪一字段，不删除候选；景别冲突时硬过滤（**已存在**，`generate_check.rs`） |
| `music_beat_shortage_rejected_from_slot` | 反向检查音乐分支：小节数不够的音乐拒绝进入该槽位候选，理由写明需/实有小节数（**已存在**，`generate_check.rs`） |
| `music_loudness_correctable_warns` | 反向检查音乐分支：响度可纠正偏离时警告并给出建议 `level`，不拒绝；已校准常量（D96）+ 真实值断言（vibe-bgm -13.08 LUFS → 建议 level -3dB，yangguan -23.52 LUFS → 通过）（2026-12-03 U13 校准后更新，`generate_check.rs`） |
| `music_loudness_uncorrectable_rejected` | 反向检查音乐分支：响度落入不可纠正区间时拒绝进入候选（已校准常量 D96；另含未测量记 NotMeasured、数字静音 -inf 记 NotMeasured 的断言；真实最高真峰 +0.34 dBTP 不拒绝的校准点）（2026-12-03 U13 校准后更新，`generate_check.rs`） |
| `image_check_threshold_calibrated_650_semantic` | 反向检查生图分支：阈值 650‰（D103，语义度量）——同义改写总分 930 通过、跨事件不匹配总分 450 降级、同义词对（旧 Levenshtein 0‰）总分 860 通过（2026-12-03 U20 校准新增为 `image_check_threshold_calibrated_300`，2026-12-04 D103 改名并翻转：度量换成余弦、阈值重校准为 650‰，`generate_check.rs`） |
| `cosine_permille_maps_cosine_to_permille` | 反向检查生图分支：余弦 → permille 的映射（1.0→1000、0.65→650、0.0→0、负值 clamp 0、0.1234→123）（2026-12-04 D103 新增，`generate_check.rs`） |
| `image_embed_items_for_builds_whole_and_field_keys` | D102：图片向量条目——整描述一条 + 每个非空字段一条（键 `img:<id>` 与 `img:<id>#field`）；空字段不建条目（2026-12-04 新增，`ingest/mod.rs`） |
| `vector_key_alive_keeps_image_keys_and_drops_stale` | D102：清理判定——图片在则整描述键与 `#field` 派生键都活着；主人不在的镜头/图片/`#field` 键都清掉（2026-12-04 新增，`ingest/mod.rs`） |
| `plan_embed_items_reuses_image_entries_by_hash` | D102：镜头与图片同跑一次回填，复用判定只看模型 + 哈希，与键种类无关（2026-12-04 新增，`ingest/mod.rs`） |
| `read_slot_ref_visual_states` | D104：`read_slot_ref` visual 三态——gen 在 → `Some`、只有 `shot:` → `None`、槽位缺失 → `Err`（2026-12-04 新增，`core-collab/gen_ref.rs`） |
| `read_slot_ref_music_states` | D104：`read_slot_ref` music 三态——都没写 → `None`、都写了同一个 → `Some`、部分写了 → `Err`（不猜）；段落里没有任何 music 槽位 → `Err`（2026-12-04 新增） |
| `find_returns_image_via_entity_route_without_vectors` | D105：无查询向量时实体路召回图片（查询子串命中描述）；`kind` 为 image、tier 为 None、分数 0.0；向量表读整描述向量（`img:` 键）（2026-12-04 新增，`tools.rs`） |
| `find_returns_image_via_vector_route_above_threshold` | D105：整描述余弦 0.9 ≥ 0.55，进向量路、高档；0.3 的不进；未授权的即使命中也不出现（2026-12-04 新增，`tools.rs`） |
| `find_image_unknown_hidden_by_default_and_shown_with_flag` | D105/D46：缺 provenance 行的图片默认隐藏并 warning；`--include-unknown` 放行（2026-12-04 新增，`tools.rs`） |
| `find_image_authorized_false_never_returned` | D105：`authorized == Some(false)` 硬过滤，`--include-unknown` 也不解除（2026-12-04 新增，`tools.rs`） |
| `merge_find_candidates_interleaves_by_band_shot_first_on_tie` | D105：分数带高者在前；带相同则镜头在前；截断在合并后；n=0 → 空（2026-12-04 新增，`tools.rs`） |
| `derive_risk_follows_mapping_and_cc_by_needs_attribution` | D106：`own` → clean，`user_upload` 例外已删——license 不明就是 unknown、cc-by 有署名就是 attribution，不因上传变 clean（2026-12-04 更新，`ingest/index.rs`） |
| `provenance_risk_warnings_flags_mismatch_only` | D109：存盘 risk 与推导值不符的行记一条 warning（带 src 与两边的值、指引 `clip provenance set`）；相符的行不报；空表无 warning（2026-12-04 新增，`ingest/index.rs`） |
| `apply_set_rewrites_risk_and_keeps_fetched_at` | D107：改 license + attribution 后 risk 重算为 attribution；旧行 fetched_at 保留；只改给出的字段（2026-12-04 新增，`provenance.rs`） |
| `apply_set_cc_by_without_attribution_demotes_risk_with_warning` | D107/D37：CC BY 缺署名 → risk=unknown + warning，仍写入（2026-12-04 新增，`provenance.rs`） |
| `apply_set_new_row_stamps_fetched_at_and_rejects_empty` | D107：新行填 fetched_at；一个字段都不给 → 输入错误；非法 license → 输入错误（2026-12-04 新增，`provenance.rs`） |
| `plan_backfill_splits_four_buckets` | D108：user_upload 下缺行 → backfilled、其他缺行 → skipped、unknown+user_upload 旧行 → migrated、其余已有行 → reused（2026-12-04 新增，`provenance.rs`） |
| `plan_backfill_covers_image_srcs` | D108：images.yaml 的 src 同样纳入判定集（2026-12-04 新增，`provenance.rs`） |
| `image_failed_check_needs_score_below_floor_and_a_comparable_field` | D112：总分 <200 且有字段分 → 失败；零字段总分 0 是“无证据”不算失败；总分 ≥200 不算失败（2026-12-04 新增，`execute.rs`） |
| `asr_unrelated_marks_failed_check_but_still_locks` | D112：反向检查相似度 <100‰（产出与原文完全无关）→ 仍锁定，锁记录 `failed_check: true`、note 写清已进待决队列（2026-12-04 新增，`resynth.rs`） |
| `music_need_never_passes_tags` | D110：Generate 侧 `music_need` 的 tags 恒为空（mood/style 自由文本不接线到 provenance tags；tags 筛选只供直接调 `lookup_music` 的调用方）（2026-12-04 新增，`core-collab`） |
| `finish_collect_deletes_staging_on_success_and_keeps_it_on_failure` | D111：成功删暂存、失败留现场且 Err 里带暂存路径（2026-12-04 新增，`collect.rs`） |
| `relink_candidates_image_unique_hit` | D115：图片按 src_hash 重找；同哈希两张图都命中（调用方判多命中）；无命中为空（2026-12-04 新增，`relink.rs`） |
| `relink_candidates_video_window_disambiguates` | D115：同文件双镜头时 src_hash alone 有歧义，窗口消歧；窗口未记时两镜头都命中（多命中门把关）（2026-12-04 新增，`relink.rs`） |
| `relink_candidates_music_unique_hit` | D115：配乐按 src_hash 重找唯一命中（2026-12-04 新增，`relink.rs`） |
| `resolve_current_returns_none_for_missing_or_bad_id` | D115：引用不在库里、id 不合法、kind 未知 → None；正常 id 解析到条目（2026-12-04 新增，`relink.rs`） |
| `used_srcs_collects_clip_srcs_deduped` | D116：时间线各 track 片段的 `src` 去重收集（2026-12-04 新增，`attribution.rs`） |
| `build_attribution_lists_attribution_and_unknown_not_clean` | D116：clean 不列、attribution 必列、unknown 标来源不明、缺行按 unknown、`gen/` 合成产物不进清单（2026-12-04 新增，`attribution.rs`） |
| `project_json_includes_placeholders_with_slot` | D117：`/api/project` 带 placeholders 数组，每条带同 id 的 generator 条目的 slot；无表时为空数组（2026-12-04 新增，`web.rs`） |
| `attach_loudness_measures_and_stores_lufs` | U13 入库：`attach_loudness` 对真实 wav 量出响度并写进草稿；数字静音测不出（-inf）时草稿保持 None、不拦入库；无 ffmpeg 时跳过（2026-12-03 U13 新增，`ingest/music.rs`） |
| `music_loudness_round_trips` | U13 落盘：响度字段随 music 行落盘、读回（一位小数）；无响度字段的旧库行不写字段、逐字节不变（2026-12-03 U13 新增，`ingest/index.rs`） |
| `chart_data_mismatch_rejected` | 反向检查图表分支：回执数据与 spec 任一值不等即拒绝入库并报错（**已存在**，`generate_check.rs`） |
| `chart_data_match_passes` | 反向检查图表分支：回执与 spec 逐项相等即通过，记录校验结果（**已存在**，`generate_check.rs`） |
| `entry_hash_is_deterministic_and_sensitive` | 执行命令：锁记录确定性——同一输入两次 entry_hash 相同；换一个条目描述则 entry_hash 变（2026-12-02 执行命令 lane 新增；U4 lane 从 `execute.rs` 搬进 `core-store/entry_hash.rs`，execute 与 load 调同一个函数） |
| `library_version_is_deterministic_and_sensitive` | 执行命令：同一输入两次 library_version 相同；index 或 images 字节变了则变（2026-12-02 执行命令 lane 新增） |
| `required_bars_derives_from_duration_and_bpm` | 执行命令：所需小节数从 duration 下限与 BPM 推导（`ceil(分/ (240/bpm))`）；BPM 为 0 时不编数字（2026-12-02 执行命令 lane 新增） |
| `lock_file_merge_keeps_untouched_entries_byte_stable` | 执行命令：锁文件合并后未动条目逐字节不变（仿 TTS 锁口径；2026-12-02 执行命令 lane 新增） |
| `geobase_plugin_deterministic_same_bytes` | geo-base 分支 A：同一输入两次渲染字节一致；换 `style_pack` 只换产物不改 `rendered_data` |
| `geobase_cache_key_covers_inputs` | geo-base 分支 A：`spec`/`style_pack`/`plugin_version` 任一变即缓存失效 |
| `geobase_not_connected_chart_rejected` | geo-base 分支 B：chart kind 返回 D82 文案全文 + 下一步菜单，不产生产物文件 |
| `gen_visual_and_music_resolve_to_locked_entries` | U4：`{gen:}` 解析到锁定的库条目（visual → shot，music → cue），`Project` 里就是真实 id（2026-12-02 U4 新增，`core-store/load.rs`） |
| `gen_resolved_beat_matches_direct_shot_and_cue` | U4：`{gen:}` 解析出的节拍与直接写 `shot:`/`cue:` 的节拍逐字段相同（2026-12-02 U4 新增） |
| `gen_unlocked_is_rejected_with_execute_hint` | U4：未锁定 gen（`lock_ref` 为 null）拒绝编译，错误含 gen id 与“跑 `clip execute` 锁定”提示（2026-12-02 U4 新增） |
| `gen_missing_lock_file_is_rejected` | U4：`lock_ref` 已指向锁文件但 `locks/generate.lock.json` 不存在，拒绝并报清（2026-12-02 U4 新增） |
| `gen_missing_lock_record_is_rejected` | U4：锁文件里没有该 gen id 的记录，拒绝并报清（2026-12-02 U4 新增） |
| `gen_deleted_entry_is_rejected` | U4：锁记录的 `entry_ref` 指向的库条目已不在库里，拒绝并报清（2026-12-02 U4 新增） |
| `gen_unknown_id_is_rejected` | U4：generators.yaml 里没有该 gen id，拒绝并报清（2026-12-02 U4 新增） |
| `gen_mixed_with_shot_or_cue_is_rejected` | U4：`{gen:}` 与 `shot:`/`cue:` 同一槽位混写，拒绝并报清，不猜（2026-12-02 U4 新增） |
| `gen_image_entry_in_visual_resolves_to_image` | U24/D90：锁向图片条目（`img:…`）的 `{gen:}` 写进 visual 槽位，解析到图片（U4 的拒绝断言已翻转；2026-12-03 U24 新增，`core-store/load.rs`） |
| `direct_image_visual_loads_and_rigid_is_rejected` | U24/D90/D91：槽位可直接写 `{image: img:…}`；rigid 图片拒绝（2026-12-03 U24 新增） |
| `image_only_beat_without_duration_source_is_rejected` | U24/D91：节拍里只有 fill 图片、没有旁白/视频/fixed 时拒绝；给 fixed + len 就放行（2026-12-03 U24 新增） |
| `unauthorized_image_is_rejected_at_load` | U24/D91：authorized=false 的图片 load 时直接拒绝（2026-12-03 U24 新增） |
| `visual_shot_and_image_mixed_is_rejected` | U24/D90：同一槽位同时写 `shot:` 与 `image:` 拒绝（三选一；2026-12-03 U24 新增） |
| `still_fills_slot_and_never_shorts` | U24/D91：求解器 Still 填满节拍给出的空位（rec_len = src_len = 节拍长，Exact，不缺；2026-12-03 U24 新增，`core-solver`） |
| `still_does_not_drive_beat_length` | U24/D91：Still 不决定节拍长度（旁白 4s + still 仍是 4s；Rigid 视频 10s 会撑到 10s，对照组；2026-12-03 U24 新增，`core-solver`） |
| `still_does_not_cap_elastic_max` | U24/D91：elastic_max 的 fit_all 跳过 Still（2026-12-03 U24 新增，`core-solver`） |
| `image_visual_fills_voice_beat_like_video` | U24/D91/D92：fill 图片填满旁白节拍，总长与直接用视频时一致，不报 visual_shortfall（2026-12-03 U24 新增，`core-compile`） |
| `image_fixed_visual_holds_its_len` | U24/D91：fixed 图片按槽位 len 持有 3s（src_len = rec_len = 3s，src_in = 0；2026-12-03 U24 新增，`core-compile`） |
| `frozen_image_visual_warns_on_changed_ref` | U24/D92：冻结段里的图片槽位改指另一张图 → `frozen_visual_changed`，画面仍以冻结快照为准（2026-12-03 U24 新增，`core-compile`） |
| `image_replaces_image_in_place` | U24/D95：image 臂与 video 同款行编辑（`image:` 原位换成 `gen:`，`replaced` 记旧图片 id）；旧键以槽位现有的为准（video 写图片槽位、image 写镜头槽位都照常写；2026-12-03 U24 新增，`core-collab/gen_ref.rs`） |
| `image_rigid_slot_is_refused_at_decide` | U24/D95：image + rigid 槽位在锁定决策时拒绝（decide 层的独立守卫；2026-12-03 U24 新增，`clip/src/execute.rs`） |
| `gen_drift_warns_but_compiles_with_locked_entry` | U4：`entry_hash` 变了仍编译通过，报告带 `gen_entry_drifted` warning，时间线仍用锁定的旧版引用（2026-12-02 U4 新增） |
| `gen_missing_entry_hash_warns_but_compiles` | U4：锁记录缺 `entry_hash` 时无法判定漂移，记 `gen_entry_hash_missing` 警告后继续，不报错（2026-12-02 U4 新增） |
| `load_for_execute_ignores_unresolved_gen` | U4：未锁定的 gen 引用，严格 load 拒绝，`load_for_execute` 放行；槽位保留，shot/cue 填结构占位 id（候选条目）（2026-12-02 U4 新增） |
| `generators_yaml_ignored_without_gen_refs` | U4：content.yaml 里没有 `{gen:}` 键时，generators.yaml/锁文件不读——缺文件/坏内容也不影响 load（懒读口径；2026-12-02 U4 新增） |
| `gen_malformed_generators_yaml_is_rejected` | U4：content.yaml 里有 `{gen:}` 且 generators.yaml 语法损坏，拒绝并报清（2026-12-02 U4 新增） |
| `gen_refs_compile_same_as_direct_shot_and_cue` | U4：`{gen:}` 编译出的时间线与报告与直接写 `shot:`/`cue:` 的逐字节一致（2026-12-02 U4 新增，`core-compile`） |
| `gen_unresolved_refuses_compile` | U4：未锁定 gen 引用进 `compile()` 仍拒绝（load 层已拦，编译层回归断言；2026-12-02 U4 新增，`core-compile`） |
| `gen_drift_warning_reaches_report_but_timeline_unchanged` | U4：漂移 warning 进编译报告，时间线与无漂移时逐字节一致（2026-12-02 U4 新增，`core-compile`） |
| `frozen_section_with_gen_freezes_without_gen_refs` | U4：含 `{gen:}` 的冻结段，`frozen/<段落>.json` 里不含 `{gen:}` 引用（2026-12-02 U4 新增，`core-compile`） |
| `freeze_with_unresolved_gen_is_rejected` | U4：冻结时 `{gen:}` 解析失败，freeze 拒绝并报清（2026-12-02 U4 新增，`core-compile`） |
| `frozen_section_gen_edit_warns_and_keeps_frozen_picture` | U4：冻结后改 content.yaml 里的 gen 引用，画面与时间仍是冻结时的，报告带 `frozen_visual_changed` 警告（2026-12-02 U4 新增，`core-compile`） |
| `visual_replaces_shot_in_place_and_keeps_rest` | 写侧 D88：visual 槽位 `shot:` 原位换成 `gen:`，其余键与行尾注释原样保留（2026-12-03 写侧新增，`core-collab/gen_ref.rs`） |
| `visual_writing_same_gen_twice_is_stable` | 写侧 D88：同一 gen id 再写一次，文本逐字节不变，`replaced` 记旧 gen id（2026-12-03 写侧新增） |
| `visual_mixed_shot_and_gen_is_rejected` | 写侧 D88：槽位同时有 `shot:` 与 `gen:`，拒绝不猜（2026-12-03 写侧新增） |
| `visual_slot_without_shot_or_gen_is_rejected` | 写侧 D88：槽位既无 `shot:` 又无 `gen:`，拒绝（2026-12-03 写侧新增） |
| `visual_index_out_of_range_is_rejected` | 写侧 D88：visual 下标越界，拒绝并报清（2026-12-03 写侧新增） |
| `music_writes_every_beat_with_a_music_slot` | 写侧 D88：music 槽位写进段落全部带 music 的节拍，`replaced` 按节拍记旧 cue（2026-12-03 写侧新增） |
| `music_beat_without_music_slot_is_left_alone` | 写侧 D88：段落里没有 music 的节拍不动（2026-12-03 写侧新增） |
| `music_section_without_any_music_slot_is_rejected` | 写侧 D88：段落里一个 music 槽位都没有，拒绝（2026-12-03 写侧新增） |
| `generate_keeps_old_shot_execute_writes_ref_then_compiles` | 写侧 D88：Generate 后 content.yaml 仍是旧 shot 且编译通过；execute 写引用、记 `replaced`，编译出的时间线与直接写 shot 的对照组逐字节相同（2026-12-03 写侧新增，`gen_ref_write_cli.rs`） |
| `music_execute_writes_ref_into_all_section_beats` | 写侧 D88：music execute 后两处 music 都是 `{gen:}`，时间线与直接写 cue 的对照组逐字节相同（2026-12-03 写侧新增） |
| `repeat_generate_hit_supersedes_unlocked_entry` | 写侧 D89：同槽位重复 Generate 且新条目命中，旧条目 `superseded`、占位卡删除；执行新条目后引用指向新 gen id（2026-12-03 写侧新增） |
| `repeat_generate_miss_does_not_supersede_hit` | 写侧 D89：同槽位重复 Generate 但新条目未命中，旧 hit 不动、仍可执行锁定（2026-12-03 写侧新增） |
| `frozen_section_visual_execute_skips_whole_lock` | 写侧 D88：visual 槽位所在段落已冻结，整条锁定跳过（不写锁、不删占位卡、不改 content.yaml）（2026-12-03 写侧新增） |
| `frozen_section_music_execute_still_writes_ref` | 写侧 D88：音乐不冻结，冻结段里的 music 引用照常写、改动即生效（2026-12-03 写侧新增） |
| `image_execute_locks_and_writes_ref` | 写侧 D88/U24/D95：image 锁定成功后引用照常写进 visual 槽位（旧键 `shot:` 原位换成 `gen:`，`replaced` 记旧 shot）；compile → export 全流程通过，OTIO 里有图片片段；时间线与直接写 `{image:}` 的对照组逐字节相同（2026-12-03 U24 新增，原 `image_execute_locks_but_writes_no_ref` 翻转） |
| `direct_image_fills_voice_beat_and_exports_otio` | U24/D90–D92：直接写 `{image:}`，fill 图片填满旁白节拍，compile → export 通过，OTIO 里有图片片段（src_in=0；2026-12-03 U24 新增，`image_timeline_cli.rs`） |
| `fixed_image_holds_three_seconds` | U24/D91：fit: fixed + len: 3s 的图片按槽位 len 持有 3s（2026-12-03 U24 新增，`image_timeline_cli.rs`） |
| `image_only_beat_without_duration_is_refused` | U24/D91：节拍里只有 fill 图片、没有旁白/视频/fixed 时拒绝编译（2026-12-03 U24 新增，`image_timeline_cli.rs`） |
| `rigid_image_is_refused` | U24/D91：图片 fit: rigid 拒绝编译（2026-12-03 U24 新增，`image_timeline_cli.rs`） |
| `frozen_image_slot_change_and_delete_warn` | U24/D92：冻结段里的图片槽位改指另一张图 → `frozen_visual_changed`；删槽位 → `frozen_visual_missing`；画面仍以冻结快照为准（2026-12-03 U24 新增，`image_timeline_cli.rs`） |
| `trim_on_image_slot_is_rejected` | U24/D92：Trim 拒绝图片槽位（静帧没有媒体窗口可修整；2026-12-03 U24 新增，`image_timeline_cli.rs`） |
| `execute_twice_is_idempotent_and_ref_stays` | 写侧 D88：已锁定条目再次 execute 时跳过，content.yaml 与 generators.yaml 一字不动（2026-12-03 写侧新增） |
| `frozen_section_visual_slot_deleted_warns` | U4：冻结后删掉 visual 槽位，报告带 `frozen_visual_missing` 警告（2026-12-02 U4 新增，`core-compile`） |
| `swap_guard_rejects_gen_and_image_slots` | 打包 lane D99：gen 槽位 / 图片槽位 / 混写槽位 Swap 拒绝，普通 shot 槽位放行（2026-12-03 新增，`core-collab`） |
| `one_sentence_spec_only_scores_specified_fields` | 打包 lane D100：只写 subject 且匹配 → Pass、总分 1000、动作/环境 None；主体不匹配 → Demote、理由里无“动作”；零字段 → Demote + “无可比对字段”；`expand_image_brief_fields` 本身（2026-12-03 新增，`generate_check.rs`） |
| `discard_entry_text_*`（5 个） | 打包 lane D101：丢弃未锁定并删占位卡、拒绝已锁定、丢弃 superseded、幂等、缺条目报错（2026-12-03 新增，`discard.rs`） |
| `images_yaml_round_trips` / `images_yaml_missing_file_is_empty_and_bad_row_errors` | 打包 lane D98：images.yaml 写盘 → 读盘往返、行排序、逐字节确定；缺文件为空表、缺 src 的行报 Err（2026-12-03 新增，`ingest/index.rs`） |
| `image_prompt_is_single_image_same_four_fields` | 打包 lane D98：单图请求体只有 2 个 content 块、四字段结构与 3 帧版同款（2026-12-03 新增，`ingest/vlm.rs`） |

### 11.2 集成测试

| 测试 | 覆盖 |
|---|---|
| `generate_four_kinds_no_missing_pipeline` | `generate` 四种 kind 均不报“没有管线”（A1 的 CLI 级，仿 `find_cli_no_key_end_to_end` 的子进程形态） |
| `generate_library_miss_end_to_end` | 三种 kind 查不到时 CLI 输出“库里没有”+ 已搜条数，退出码为“未找到”而非错误（A2 的 CLI 级） |
| `generate_dry_run_library_zero_end_to_end` | dry-run 输出里三项库查找成本为零（A3 的 CLI 级） |
| `generate_locked_asset_survives_provider_change_cli` | 换服务商配置后重跑，锁文件与产物哈希不变（A5 的 CLI 级） |
| `execute_library_hit_end_to_end` | 执行命令：库命中 → execute → 锁落盘 → lock_ref 非 null → 占位卡已删；锁记录字段齐全（U22 字段表、check 含已校准阈值 650、音乐响度 Incomplete 不阻塞锁定）（2026-12-02 执行命令 lane 新增，2026-12-03 阈值 500→300，2026-12-04 阈值 300→650（D103 语义度量）、无密钥时 image 检查降级警告仍锁定，`execute_cli.rs`） |
| `execute_one_sentence_spec_passes_when_subject_matches` | 执行命令：一句话 spec（只写 subject）只比写了的字段、未指定字段为 null、spec_fields `["subject"]`；D103：测试环境无密钥，语义比对降级警告、仍锁定（verdict 为 warn、总分 0）；语义 Pass 路径由 `generate_check.rs` 固定向量单测与 second live 覆盖（2026-12-02 执行命令 lane 新增；2026-12-03 打包 lane D100 改名并翻转：原 `execute_one_sentence_spec_demotes_but_locks` 的“恒降级”是 D67 展开缺口；2026-12-04 D103 改断言） |
| `execute_image_framing_conflict_refused` | 执行命令：景别冲突拒绝锁定（commit 后库描述漂移）；不写锁、占位卡 reason 更新、条目存 check、lock_ref 保持 null；再次执行同一结果、文件不再重复写（2026-12-02 执行命令 lane 新增） |
| `execute_music_beat_shortage_refused` | 执行命令：节拍不够拒绝锁定（M1 first_bar 2s 的库：propose 按总长命中，execute 按小节数拒绝；first_bar=0 时该缺口走不到）；占位卡 reason 更新（2026-12-02 执行命令 lane 新增） |
| `execute_library_miss_skipped_and_file_untouched` | 执行命令：miss 项跳过（lock_ref 保持 null、文件一字节不动、不建锁文件）；`--json` 输出同款 JSON（2026-12-02 执行命令 lane 新增） |
| `execute_only_id_and_second_run_idempotent` | 执行命令：`--id` 只执行指定的一条；二次执行幂等（第二次跑完 generators.yaml 与锁文件字节与第一次跑完后完全一致）（2026-12-02 执行命令 lane 新增） |
| `execute_video_entry_deleted_is_stale_ref` | 执行命令：库条目已删 → 拒绝锁定，占位卡 state 改为 `stale_ref`、reason 写“库条目已删”（2026-12-02 执行命令 lane 新增） |
| `execute_missing_provenance_refused` | 执行命令：锁定时 provenance 缺行 → 拒绝锁定，不编造快照（2026-12-02 执行命令 lane 新增） |
| `execute_no_generators_yaml_exits_zero` | 执行命令：没有 generators.yaml 的工程退出 0，注明“没有待执行的 generate 条目”（2026-12-02 执行命令 lane 新增） |
| `backfill_fills_upload_missing_migrates_old_and_skips_unknown` | D108：a 补 own/clean 行、c 迁为 own、d 复用、b 跳过不编造；回填后 find 里 a/c/d 出现、b 仍隐藏；再跑幂等（2026-12-04 新增，`provenance_cmd_cli.rs`） |
| `backfill_on_min_explainer_keeps_d46` | D108/D46：手写夹具无 sources、无 provenance——全跳过；默认 find 仍返回空 + warning 有数（2026-12-04 新增，`provenance_cmd_cli.rs`） |
| `set_rewrites_risk_and_keeps_other_tables_byte_stable` | D107：改 license + attribution 后 risk 重算为 attribution；shots 表逐字节不变；fetched_at 保留；该镜头仍可召回、署名进理由（2026-12-04 新增，`provenance_cmd_cli.rs`） |
| `set_creates_row_for_image_src_without_reanalysis` | D107：images.yaml 的 src 无行时 set 建新行并填 fetched_at；images.yaml 本身不动（2026-12-04 新增，`provenance_cmd_cli.rs`） |
| `set_rejects_unknown_src_empty_changes_and_bad_enum` | D107：src 不在索引里、一个字段都不给、非法 license —— 都是输入错误退出 2（2026-12-04 新增，`provenance_cmd_cli.rs`） |
| `find_warns_on_hand_edited_risk_without_blocking` | D109：存盘 risk 被手改（cc-by 有署名应为 attribution、存盘写 clean）：find 成功、候选照常出现（存盘值胜出）、warning 带两边的值与修复指引（2026-12-04 新增，`provenance_cmd_cli.rs`） |
| `gen_refs_execute_then_compile_same_as_direct` | U4：真二进制端到端——`{gen:}` 引用编译前拒绝（未锁定，退出 2 并提示跑 `clip execute`）；execute 锁定后编译通过，时间线与报告与直接写 `shot:`/`cue:` 的对照组逐字节一致，时间线里不含 `gen:`（2026-12-02 U4 新增，`clip/tests/gen_ref_cli.rs`） |
| `export_no_placeholders_succeeds` | D27：无占位卡时 `clip export` 照常，退出 0、`build/export.otio` 落盘（2026-12-02 D27 新增，`export_guard_cli.rs`） |
| `export_library_miss_blocked` | D27：`library_miss` 占位卡默认阻塞，退出 1，报错列出 id/kind/state/spec_summary/fallback 与三个选项，不写 `export.otio`（2026-12-02 D27 新增） |
| `export_library_miss_blocked_json` | D27：同上，`--json` 输出 `export_blocked` 结构（2026-12-02 D27 新增） |
| `export_stale_ref_blocked` | D27：`stale_ref` 占位卡默认阻塞，退出 1（2026-12-02 D27 新增） |
| `export_generating_waits_not_blocked` | D27：只有 `generating` 时文案是“正在生成中”不是“阻塞”，JSON 为 `export_waiting`（2026-12-02 D27 新增） |
| `export_mixed_placeholders_blocked_not_waiting` | D27：`generating` + `library_miss` 混在一起时按阻塞算，不按等待算（2026-12-02 D27 新增） |
| `export_exclude_unresolved_flag_passes` | D27：`--exclude-unresolved` 显式放行，退出 0、`export.otio` 落盘（2026-12-02 D27 新增） |
| `export_blocked_by_unresolved_placeholders` | D27：Web `/api/export` 有未解决占位卡时返 409 + `export_blocked` JSON，不返 OTIO（2026-12-02 D27 新增，`web.rs` 单元测试） |
| `export_waiting_while_generating` | D27：Web `/api/export` 只有 `generating` 时返 409 + `export_waiting` JSON（2026-12-02 D27 新增，`web.rs` 单元测试） |
| `sample_flow_no_handwritten_index` | 阶段级衔接：新闻类样片（开罗环城路大火）从入库到编译到 OTIO 导出全通，`media/index.yaml` 由程序生成（A7 的 CLI 级；已通过 2026-12-02） |
| `golden_and_unit_still_green` | 质量门：`cargo test` 全过、`golden run` 全过（A8，不新增断言，只作为验收前置） |
| `music_loud_warn_suggests_level` | U13/D96：真实值 vibe-bgm（-13.1 LUFS / TP -0.8）→ 警告、建议 level -3dB，警告后继续锁定；锁记录 check 含实测值与 `suggested_level_db`（2026-12-03 U13 新增，`calibration_cli.rs`） |
| `music_quiet_passes` | U13/D96：真实值 yangguan（-23.5 LUFS / TP -2.2）比目标轻但高于静音下限 → 通过（2026-12-03 U13 新增） |
| `music_old_library_incomplete` | U13/D96：旧库无响度字段 → Incomplete，标注后继续锁定；回填走 `clip ingest --force`（2026-12-03 U13 新增） |
| `music_over_loud_refused` | U13/D96：-2.0 LUFS（比目标高 14 dB > 可补 12 dB）→ 拒绝锁定，不写锁、占位卡留着（2026-12-03 U13 新增） |
| `music_near_silent_refused` | U13/D96：-65.0 LUFS（低于静音下限 -60 LUFS）→ 拒绝锁定（2026-12-03 U13 新增） |
| `music_true_peak_refused` | U13/D96：真峰 +1.5 dBTP（高于上限 +1.0 dBTP）→ 拒绝锁定（2026-12-03 U13 新增） |
| `image_total_333_passes_at_calibrated_threshold` | U20/D97→D103：阈值 650‰（D103 已校准）；测试环境无密钥，spec 向量算不出，spec 主体“工厂” vs 漂移后的入库主体“废弃的工厂区”降级警告、仍锁定，check 含 `threshold_permille: 650`；近似命中在 650 下通过由固定向量单测与 live 覆盖（2026-12-03 U20 新增；2026-12-04 D103 改断言） |
| `execute_backfills_deleted_ref_for_locked_entry` | D104：已锁定条目再次 execute 时被手删的引用补写（outcome `backfilled`、汇总“补写引用 1 条”、`replaced` 记旧图片 id）；第三次 execute 引用已在、仍跳过、不再补写（2026-12-04 新增，`execute_cli.rs`） |
| `execute_does_not_overwrite_ref_pointing_at_other_entry` | D104：引用已在、但指向另一条目时跳过不覆盖（原则⑤），content.yaml 里的另一条引用原样保留（2026-12-04 新增，`execute_cli.rs`） |
| `embed_keeps_image_keys_and_prunes_stale` | D102：`clip embed` 不清图片键（整描述 + `#field` 派生键都保留），只清主人已不在的 stale 键（镜头与图片同款）；全部复用时不调网络、不要求密钥（2026-12-04 新增，`embed_cli.rs`） |
| `ingest_image_without_key_writes_yaml_but_no_vectors` | D102：无密钥时 ingest-image 照常写 images.yaml、向量留空、不中断入库；`--no-vlm` 时描述为空、没有可 embed 的文本，故不建 vectors.bin（有描述文本但无密钥时的 warning 路径需 live VLM，second live 覆盖）（2026-12-04 新增，`embed_cli.rs`） |
| `find_cli_returns_image_via_entity_route` | D105：无密钥时实体路召回图片；人类文本以 `[图片]` 标记；JSON 候选 `kind=image`、`duration_s` 为 null、带 `src`（2026-12-04 新增，`find_cli.rs`） |
| `find_cli_image_unknown_filtered_by_default` | D105/D46：缺 provenance 行的图片默认不返回并 warning；`--include-unknown` 放行（2026-12-04 新增，`find_cli.rs`） |
| `discard_unlocked_removes_placeholder` / `discard_locked_refused_and_files_untouched` / `discard_twice_is_idempotent` / `discard_missing_entry_exits_two` / `discard_last_placeholder_unblocks_export` | 打包 lane D101：丢弃未锁定删占位卡、已锁定拒绝退出 1 且文件不变、两次丢弃幂等、缺条目退出 2、丢弃最后一张占位卡后 D27 出口放行、导出成功（2026-12-03 新增，`discard_cli.rs`） |
| `swap_on_gen_slot_rejected` / `swap_on_image_slot_rejected` / `swap_on_shot_slot_passes` | 打包 lane D99：gen 槽位 / 图片槽位 Swap 拒绝、shot 槽位对照通过（2026-12-03 新增，`swap_cli.rs`；`clip propose --json` 的拒绝走 stdout JSON） |
| `ingest_image_writes_row_and_provenance` / `ingest_image_rejects_non_image` / `ingest_image_same_name_different_content_renames` | 打包 lane D98：写 images.yaml 行 + provenance 行、复用不重复建行、非图片退出 2、同名不同内容改名入库（2026-12-03 新增，`ingest_image_cli.rs`；`--no-vlm` 走确定性路径，VLM 真调用只在 live 验收跑） |
| `collect_direct_unreachable_url_fails_and_keeps_staging` | D111：直链下载失败时暂存保留、路径写进 stderr（2026-12-04 新增，`collect_cli.rs`） |
| `relink_image_unique_hit_rebinds_and_syncs_candidate` | D115：图片迁移（id 与 src 路径都变、内容哈希不变）→ 唯一命中重绑，entry_ref 与 generators.yaml 的 candidate 同步改新 id，entry_hash 重算；二次 relink 幂等（2026-12-04 新增，`relink_cli.rs`） |
| `relink_image_content_changed_reports_not_found_and_leaves_lock` | D115：内容变了（sources 哈希不同）→ 找不到，退出 1，锁文件原样不动（2026-12-04 新增，`relink_cli.rs`） |
| `relink_image_two_same_content_reports_ambiguous_and_leaves_lock` | D115：两张图同一内容哈希 → 多命中，退出 1，不静默错锁，锁文件原样不动（2026-12-04 新增，`relink_cli.rs`） |
| `relink_video_window_disambiguates_same_file_shots` | D115：同文件双镜头（B.2 3–5.5s、B.3 12–18s）→ 按窗口消歧，只绑对的那条（2026-12-04 新增，`relink_cli.rs`） |
| `export_writes_attribution_txt_next_to_otio` | D116：真实 `clip export` 写出 `build/export.otio` 的同时写 `build/attribution.txt`（clean 不列、attribution 必列、unknown 标来源不明；JSON 含 attribution 计数）（2026-12-04 新增，`attribution_cli.rs`） |
| `export_with_custom_out_keeps_attribution_beside_otio` | D116：`--out` 改路径时 attribution.txt 跟 .otio 走（同目录），不写默认位置（2026-12-04 新增，`attribution_cli.rs`） |

## 12. 未决

以下决策找不到 §1 九条原则的直接依据，或数字须实测校准，**不硬编**，列在这里等实现阶段或用户定：

- **U1（geo-base 接不接，已定 2026-12-02，用户点选分支 B：不接）**：chart kind 保持拒绝（D82 文案，分支 B；A6 只验这一支）。定案理由：clip 的定位是通用型编辑器（原文记事、Vlog、新闻、任何形式都有可能），不定位用户的具体使用环境；geo-base 是地理垂直的确定型生成器，让它当 chart 的唯一实现等于让通用工具绑在一个题材上。D80 插件槽位本身是通用的，以后如有通用 chart 插件再议；geo-base 只作其中一个可选插件的候选，不作默认。原先“建议：接”的口径作废——那是从 §15 样片复用角度提的，不是 clip 需要它。
- **U2（样片题材，已定 2026-12-02，用户点选新闻类）**：新闻类样片——开罗环城路大火三机位实拍；A7 已通过，验收报告见 `~/workspace/clip-acceptance/a7-news/ACCEPTANCE-REPORT.md`。
- **U3（图片库能否复用 `recall()`，已定 2026-12-03，见 D94）**：不复用。静帧不进 `media/index.yaml`
  的 shots 表；独立 `media/images.yaml` + `media/vectors.bin` sidecar（键是图片 id）+ provenance 表管风险；查找走独立的 `lookup_images`（确定性文本匹配），不走 `recall()` 的 ShotView/向量/时间/规则四路。
- **U4（已定 2026-12-02）——`{gen:}` 引用怎么进 `content.yaml`、编译器怎么读：**
  ① 引用落点与形状（D84）：visual 槽位接受独立的 `{gen: <gen-id>}` 键，`shot:` 改为可选；music 槽位
  接受独立的 `{gen: <gen-id>}` 键，`cue:` 改为可选（与 visual 平行）。同一槽位只许一个：两者都写 →
  拒绝，两个都不写 → 拒绝。不把 gen id 塞进 `{cue:}`——cue id（如 `M1`）与 gen id（如 `gen:mus.S2`）
  是两个命名空间，塞进同一个键要靠前缀猜，违反原则⑦。模型里的 `Visual` 是 `shot` / `image` 二选一
  （U24，D90）；槽位修饰照常，走与直接写 `shot:`/`{cue:}` 完全相同的下游路径。边界：visual 的
  `{gen:}` 按锁记录 `entry_ref` 前缀分辨，`shot:…` 解析到镜头、`img:…` 解析到图片（U24 已接线）。
  ② 编译器在哪一步解析（D85）：`load()` 时解析（唯一入口），compile 只认真实 id。解析链：
  generators.yaml 条目的 `lock_ref` 指针 → 锁记录 → 锁记录的 `entry_ref`（以它为准，不以条目的
  `candidate` 为准）→ 库表。读盘：`SourceSet` 已有 `generators.yaml`（复用）；`locks/generate.lock.json`
  补进 `SOURCE_FILES`（最小的读入口，只读不写）。懒读：只有 content.yaml 里真有 `{gen:}` 键时才读这两份
  文件，没有的工程行为一字节不变。锁链缺任一环都拒绝编译并报清（gen id 不存在 / 未锁定 / 锁文件缺失 /
  锁记录缺失 / 条目已删 / 指针格式不对）；`{gen:}` 与 `shot:`/`cue:` 混写同样拒绝，不猜。漂移
  （`entry_hash` 变了但条目还在）：不阻塞，默认继续用旧版引用（锁记录快照为准，§5.8），记一条
  `gen_entry_drifted` warning（D86：`Project.warnings` → 编译报告的 `warnings` 数组；锁记录缺
  `entry_hash` 时另记 `gen_entry_hash_missing` 警告后继续）。`clip execute` 走 `load_for_execute`
  跳过 `{gen:}` 解析（它只读库、不消费节拍，且它正是生产锁的命令——严格解析会死锁）；跳过时槽位保留，
  shot/cue 填结构占位 id（候选条目；候选不可用时取库里第一条；库是空的才删槽位），占位只保结构。
  ③ 冻结段里的 gen 引用（D87）：冻结时解析进快照（`freeze()` = load + compile，同一条解析路径；
  `frozen/<段落>.json` 不存 `{gen:}` 引用、也不存 shot id）；冻结时解析失败 → load 报错 → freeze
  拒绝并报清。冻结后 content.yaml 里的 gen 引用被人改了：load 仍正常解析，但画面与时间以冻结文件为准、
  改动不生效；编译的 assemble 阶段把恢复出的镜头的 `src` 与冻结片段存的 `src` 比对——不一致 → 警告
  `frozen_visual_changed`；槽位被删了 → 警告 `frozen_visual_missing`。音乐不冻结（D-10），冻结段里的
  music 引用仍读 live content.yaml，改动即生效，不警告。冻结段解析失败仍拒绝（不是 warn+丢槽位）：
  `shot_of_clip` 与 `place_music` 要靠恢复出的 id 定锚点/放音乐，丢槽位会谎报锚点或丢掉冻结音乐。
  未采纳的建议（留档）：任务原文“冻结期间 content.yaml 里的 gen 引用不再重复解析”——未采纳：load 只有
  一条解析路径，冻结段 load 也要走它（原则⑦）；冻结文件本身已保证画面不改，不另设冻结专用分支。
  §5.2 原文“条目被删 → 占位卡 + 待决项，编译不阻塞”与本 lane 的“load 阶段拒绝”看似冲突，实为两条口径：
  前者是 execute 发现删除时写 `stale_ref` 占位卡的处置（见 §6.1），后者是编译入口遇到已删的锁定引用时
  的诚实拒绝。写侧已结（2026-12-03，D88/D89）：引用由 execute 在锁定成功时写进 content.yaml（Generate 当场写行不通：未锁定引用 load 即拒绝，见 D88）；同槽位重复 Generate 时新命中取代未锁定旧条目（D89）；旧 shot/cue 记进条目 `replaced`。残留已结（2026-12-04，D104，见 §4.4）：已锁定条目再次 execute 时，content.yaml 里对应槽位缺引用（被手删）时补写；引用已在则仍跳过幂等；引用指另一条目时跳过不覆盖；冻结段跳过。“取消 Generate / 丢弃条目”正式命令已接（2026-12-03，D101：`clip discard`，见 §4.4）。D27 的导出阻塞 hook 不在本 lane（见 D27 残留）。
- **U24（图片条目怎么进 visual 槽位 / 图片进时间线，已定 2026-12-03，见 D90–D95）：** visual 槽位仍走
  `Visual`，`shot` 改为可空 + 另存 `image: Option<ImageId>`，三选一（`shot:` / `image:` / `{gen:}`）；`{gen:}`
  按锁记录 `entry_ref` 前缀分辨图片还是视频。图片时长：`fit: fill`/`bars` 走求解器新 kind `VisualKind::Still`
  （对节拍自然长度贡献 0，只填满节拍给出的空位）；`fit: fixed` + `len` 按 Fixed(len) 走，时长主人是槽位的 `len`；
  `fit: rigid` 拒绝；只有 fill 图片、无旁白、无视频、无 fixed 的节拍 load 时拒绝（时长无人定）。编译：assemble
  图片分支（src 取图片 src，src_in = 0，src_len = rec_len，跳过可剪点与 shortfall）；`Clip` 补 `image` 字段；
  OTIO 不改（通用 Clip 形状）；冻结比对另建 `image_of_clip`，警告码与视频同一对。反向检查与库查找现状已够（D66–D68、
  `lookup_images`），U24 不补；`clip find` 已返回图片候选（2026-12-04，D105，见 §4.4）；图片向量已进 vectors.bin
  （2026-12-04，D102，见 §7.7）。图片 VLM 入库命令已接
  （2026-12-03，D98：`clip ingest-image`，见 §7.6）。
- **U5（Lyria 3 Pro 的 SynthID 不可闻水印与成片“不带 AI 标识”口径的关系，已定
  2026-12-06）**：不可闻水印不算 AI 标识，接受。「不带 AI 标识」口径限定为可见/可闻
  标识（画面水印、片头标注之类）；不可闻的机器可检水印不算。Lyria 3 Pro 保持配乐
  生成首推；Veo 3.1 的可见水印仍为冲突、排除。
- **U6（锁引用（D24 方案 A）的跨工程复用，已定 2026-12-04，见 D115）：** 选 (a) 按内容重找，不选
  (b) 导出/拷贝时打包文件。锁记录新增 `src_hash`（`media.sources` 表里的 src 内容哈希）+ 视频的
  `src_in`/`src_out`（flicks，消歧）；显式命令 `clip relink <DIR>`（不在 load 时自动改）；唯一命中
  才重绑（重算 `entry_hash`、同步改 generators.yaml 的 `candidate`），零命中/多命中/旧锁无 `src_hash`
  都干净报错、不静默错锁；漂移条目只报数、不处理；仍断链时退出 1。
- **U7（反向检查“失败即进待决队列”的阈值，已定 2026-12-04，见 D112）：** TTS `asr_permille < 100`
  记 `failed_check`（锁记录 `locks/tts.lock.json` 条目加 `failed_check: true`，只在触发时序列化）；
  image 总分 < 200‰ 记 `failed_check`（零字段总分 0 不算失败）；music/video 不设失败档（music 拒绝锁定
  已更强、video 不新增检查）。后果：仍锁定、不阻塞、不删除；待决队列 = 锁文件里 verdict 为
  `failed_check` 的条目（不另建文件）；execute 汇总行单列“失败检查 N 条”。校准报告见
  `~/workspace/clip-acceptance/u7-calibration/CALIBRATION-REPORT.md`。
- **U8（占位卡在时间线/脚本视图里的具体渲染，已定 2026-12-04，见 D117）：** 三点按界面惯例定（没有
  §1 原则可推导，如实写、不硬编）：第一帧画 spec 一句话（中性灰斜纹底，不画纯色块、不画生成图）；
  时长未知时按槽位节拍的 body 时长画（画面槽位 `visual[0]` → V1、`visual[1]+` → V2，配乐槽位 → A2
  整段）；≤640px 只留脚本视图时占位卡折叠成一行（种类 + spec 一句话 + 状态），细节隐藏。数据由
  `GET /api/project` 的 `placeholders` 数组供（每条带 slot）。
- **U9（`license` 枚举是否加 `own` / `user` 值，已定 2026-12-04，见 D106）：** 加 `own`（不选 `user`）；
  D31 加行 `own → clean`、删 `user_upload` 例外行；新上传行 `license` 写 `own`；旧行由 D108 回填迁移。
- **U10（`provenance` 的轻量修补入口，已定 2026-12-04，见 D107）：** 入口是 `clip provenance set`
  子命令（不选 `ingest --provenance`）；只改元数据、不重算分析；无 `--risk` flag，`risk` 改后重算；
  `fetched_at` 旧行保留；`entry_hash` 不变、不触发漂移。
- **U11（`risk` 重算校验，已定 2026-12-04，见 D109）：** 不一致记 warning，不报 Err；运行时用存盘值；
  落点是 `load_find_inputs` 全量重算（纯函数，零 token）；`read_existing` 不改签名，`execute` 不重算。
- **U12（配乐风格 / 情绪 tags 的落点，已定 2026-12-04，见 D110）：** 落点是 `provenance.tags`
 （`IndexMusic` 不加字段）；tags 从 collect sidecar 来（Pixabay 取 `tags` 首项 / 音乐取 `tags` 数组或
  `genre`+`mood`）；`lookup_music` 的 tags 匹配全命中才可用；Generate 侧 `mood`/`style` 不接线
  （自由文本 vs 来源受控分类，匹配语义无法用确定函数定义）。配乐描述向量召回不在 C-M3 做（D55 已定）。
- **U13（音乐响度，已定 2026-12-03，见 D96）**：量 = ffmpeg loudnorm 综合响度 LUFS + 真峰 dBTP；
  目标 -16.0 LUFS、可补 12 dB、静音下限 -60.0 LUFS、削波上限 +1.0 dBTP（10 个真实音频文件实测校准，
  旧测试常量 -1.0 dBTP 被证伪）。入库时量一次存字段，检查只读存量；旧库无字段 → Incomplete，
  回填走 `clip ingest --force`。能量 / 情绪仍无音频分析器，不在本 lane 做。校准报告见
  `~/workspace/clip-acceptance/u13-u20-calibration/CALIBRATION-REPORT.md`。
- **U14（收集器实现细节，已定 2026-12-04，见 D111）**：子命令 `clip collect`；暂存
  `temp_dir()/clip-collect-<pid>-<毫秒时间戳>/`，成功删、失败留（路径写进 Err）；sidecar
  `<下载文件>.provenance.json`，`run_ingest` 的 `read_sidecar` 读它；下载缓存暂不建；Brave key 无 CLI
  配置位置（以后真接从环境变量 `BRAVE_API_KEY` 读）；Pixabay key 只从环境变量读。
- **U15（旧索引迁移，已定 2026-12-04，见 D108）：** 回填命令是 `clip provenance backfill`（思路同
  `clip embed` 的向量回填）；缺行且在 `media/user_upload/` 下的补写 `own`/`clean` 行，定不了的留缺行
  不编造；`license=unknown` ∧ `source_platform=user_upload` 的旧行迁移为 `own`；手写夹具
  `min_explainer` 全 `skipped`，D46 行为不变。
- **U16（署名在成片发布时的拼装，已定 2026-12-04，见 D116）：** `clip export` 在写 `export.otio`
  的同时写同目录的 `build/attribution.txt`（`--out` 改路径时跟走）；按时间线实际用到的 src 对
  provenance 表拼：clean 不列、attribution 必列、unknown 标“来源不明，需人工复核”（缺行也算 unknown）；
  `gen/` 合成产物不进清单。Web 发 attribution.txt 见 D128（另开 `GET /api/export/attribution.txt`）。
- **U17（Pixabay 图片 1280px 上限，已定 2026-12-06）**：不申请 full API access。
  成片输出 720×1280，1280px 图片够填槽位；要原图走第二来源 Openverse（CC0、无 key）。
  等实测出 1280px 不够用的具体案例再申。竖屏视频无 `orientation` 参数的召回率，
  等有 key 实测 collect 时顺带量。
- **U18（成片商用前的人工复核流程，已定 2026-12-05，用户点选软提醒）**：clip 只记 `risk`、不裁决合法性（D50）；`unknown` 素材进成片前的复核由用户本人做，形式就是现状的软提醒：导出时 `build/attribution.txt` 里标“来源不明，需人工复核”，用户自己看、自己决定用不用；不阻塞导出、不留复核记录。复核后想改档可用 `clip provenance set`（D107 已有），但不是必经流程。
- **U19（design.md §3.1“只引用，不复制”与 ingest 复制的口径，已定 2026-12-05，用户点选澄清）**：§3.1 第 3 条只约束层与层之间的引用（上层引用语义单位，不复制下层内容）；ingest 把文件复制进 `media/` 是媒体入库行为，不归这条管。代码一字不动；文档改两处：§3.1 加一句限定，§3.2 写明 `media/` 是入库复制。D24（锁引用）的原则依据是⑤，不依赖 §3.1 的解读。
- **U20（生图比对阈值，已定 2026-12-03，见 D97；2026-12-04 度量换成语义，见 D103；同日样本扩充后
  仍维持，见 D114）**：阈值 **650‰**（D97 的 300‰ 是字符级 Levenshtein 分数的阈值，已作废）。校准：
  字段总分（3 字段余弦的最小值）匹配 10 对最低 0.77、跨事件不匹配 58 对最高 0.545，650 落在间隙
  (0.545, 0.77) 正中，匹配通过 10/10、跨事件误通过 0/58。扩充后（D114）：匹配 25 对最低 0.638、
  跨事件 440 对最高 0.629，间隙收窄到 (0.629, 0.638)，650 仍在间隙上沿、匹配通过 24/25、跨事件误
  通过 0/440，维持。整描述余弦下限 0.55 同样维持（D114：扩充后匹配最低 0.750、跨事件最高 0.646，
  ≥0.55 误召回 24/440、但全部排在真匹配之下）。换描述模型重校准。残留已结：字符级 Levenshtein
  看不懂同义词（3 对匹配失败）已由 D103 的语义度量结掉；一句话 spec 恒降级是 brief 展开缺口
  （D67 注记），已定见 D100（2026-12-03：不展开，只比已指定字段）。
- **U21（C-M1 音乐置信度 1.5 的重校准，已定 2026-12-04，见 D113）：** 1.5 维持不变，不改。校准：
  通过侧 4 首节拍清晰配乐全部 ≥1.581（vibe-bgm 1.581、kulakovka 1.805、atlas 1.908、vaitsez 2.630），
  拒绝侧全部 BPM 不可信（白噪声 10 样本上限 1.046、古琴 1.164、氛围垫子 1.019、混音 1.27–1.34、
  实拍音轨 1.02–1.07）；降门到 1.2 会放进错 BPM，升门到 1.6 会拒掉 vibe-bgm。校准报告见
  `~/workspace/clip-acceptance/u21-calibration/CALIBRATION-REPORT.md`。旁白 1.507 略过门是已知局限
  （置信度量周期性强弱、不是“是不是音乐”），音乐入库只对配乐文件跑，不改门。
- **U22（库查找锁的形态，已定 2026-12-02）**：锁文件 `locks/generate.lock.json`，与 TTS 锁同族形状
  `{"entries": {"<gen: id>": <记录>}, "format": 1}`，pretty JSON + 末尾换行；写盘在 core-store 加
  `write_generate_lock`（仿 `write_tts_lock`），因为 `write_edited` 拒绝写 locks/、变更集绝不能写锁
  （D22）。`lock_ref` 是 generators.yaml 条目里的指针字符串 `"locks/generate.lock.json#<gen: id>"`，
  不再为 null；记录本身只存锁文件里。锁记录字段：沿用 `generate::LockRecord` 的 provider（包 id）/
  model / fingerprint / kind / slot / entry_ref（命中的条目 id）/ created_by（占位卡里的 created_by，
  没有则 `"human"`），再加 `entry_hash`（FNV-1a hex，对条目索引记录 + 其 src 内容哈希
  （`media.sources` 表）做规范化哈希，确定性可算）、`library_version`（FNV-1a hex，对
  `media/index.yaml` 字节 + 有 `media/images.yaml` 时其字节做哈希；**只作审计，不做漂移判定**，
  漂移只看 entry_hash）、`pick`（条目的 1-based pick）、`provenance`（该 src 的 8 字段快照 + 有
  `content_id` 时带上；若 src 无 provenance 行则拒绝锁定、不编造）、`check`（本次反向检查记录：
  kind、结论、数值、理由）。`model` 的取值与条目 `fingerprint` 的 model 段一致，即包 id
  （如 `lib-image`；lib-music 无模型，生产者就是确定性筛选本身，不编一个模型名）。
  TTS 锁形态套不上的地方如实记下：TTS 锁的是产出字节（audio 路径 + dur + hash + 词级时间），
  库引用锁的是引用（entry_ref + entry_hash + library_version + 快照），所以只复用文件级形状
  （`{entries, format}` + pretty JSON），不复用条目形状；LockRecord 的扩展字段就是为此加的。
  原则依据：⑤（库条目是事实、锁只是引用，不复制；来源快照的主人是 provenance 表，锁里只存快照）、
  ⑦（指纹/哈希全是确定性程序，同一输入同一锁；库版本只审计、不参与漂移判定）、
  ⑨（锁就是记忆，锁文件与 TTS 锁同族放在 locks/ 下，变更集写不到它）。字段表与执行时漂移注记见 §5.2。
- **U23（视频生成槽位反向检查细节）**：抽帧数、是否跑 ASR、比对阈值，待生成服务商接入时再定；
  C-M3 只留 D72 的槽位。
- **U25（同源相邻段去重，已定 2026-12-07，见 D125）**：用户选 B：solver 不自动合并；人工合并入口
  `clip merge-shots <工程> <镜头A> <镜头B>` 已接（只合同一 src 文件里时间相邻的两段，时间在前的
  存活；desc 逐键合并、事件/标记改指、vectors 同步清理；被槽位/冻结段/generate 锁引用的段拒绝合并）。
  content.yaml 引用重定向与“合不相邻”另案。
- **U26（`failed_check` 进待决队列的接线，已定 2026-12-07，见 D126）**：D112 说的“进待决队列”
  由 `core-collab::queue::build()` 落地：TTS 锁条目 `failed_check == true` 与 generate 锁记录
  `check.verdict == "failed_check"` 在每次队列同步时全量重算成 `q:failed_check:<条目 id>` 提醒项
  （`human_only`、无选项、不阻塞）；锁不动，重复同步不追加。
- **U27（execute 汇总与孤儿 gen 条目，2026-12-07 D127 已定）**：execute 汇总按引用是否写进 content.yaml 拆分（文本与 --json 同款，引用未写入的条目点名）；visual 无槽位错误照 D121 music 口径同步加指引（读/写两路径各两处）；锁已建但无槽位引用的孤儿条目在 load 里记 `gen_orphan_lock` 警告（D27 漂移警告同通道，不阻塞），`clip validate` 文本与 --json 都打印 warnings。

## 13. 建议的 `design.md` 改动（不直接改，由 parent 合）

1. **§8 示例的 `slot: {aspect: 16:9, dur: fill}` 改写成 `spec` 字段**（D19 的推论）：
   > `slot` 只表示目标（装进哪个节拍/段落），约束（aspect、dur）进 `spec`；§8 的 `gen:img.S2.1`
   > 示例同步改写，避免同一个词在动词语法与 YAML 条目里是两种意思。
2. **§5.3/§5.4 补记 recall 已实现的形态**：`c-m2-recall.md` §9 已有三条建议（已用镜头改为降级、
   排序元组补记、阈值校准口径），本文不再重复；实现 C-M3 时若 `recall` 的排序元组或硬过滤有变，
   同步更新那三条。
3. **§3.1“只引用，不复制”的澄清**：U19 已定 2026-12-05（用户点选澄清）：§3.1 第 3 条加一句限定（只约束层间引用），§3.2 写明 `media/` 是入库复制；代码不动。
4. **§3.2 工程目录加一行**（U4，2026-12-02）：`locks/generate.lock.json`——`clip execute`
   写的生成锁文件，`load()` 读它解析 `{gen:}` 引用（只读不写；写锁仍是 execute 的事）。
5. **§12.3 动词表补 `merge-shots`**（D125，U25 已定 2026-12-07）：人工合并相邻同源镜头段，
   `clip merge-shots <工程> <镜头A> <镜头B>`；拒绝条件与合并口径见本文 D125。

## 附：决策编号一览（D1–D129）

| 编号 | 决策（一句话） | 原则依据 |
|---|---|---|
| D1 | 五步切分点固定，不得跳步/合并②③ | ⑦、④ |
| D2 | ③ 是唯一允许不确定的步骤，④ 负责冻结不确定性 | ⑦、③ |
| D3 | 抽取顺序：先抽②指纹与④锁读写，再抽③包接口 | ⑦ |
| D4 | resynth 的 TTS 行为抽取后一字不改 | ⑦、⑨ |
| D5 | 指纹五项构成固定，任一项变则缓存失效 | ⑤、⑦ |
| D6 | 无种子时随机型包必须锁产出本身 | ③、§8 分类表 |
| D7 | 库查找两层指纹：候选列表缓存（build/）与 pick 锁（locks/）分开 | ②、design.md §3.2 |
| D8 | 候选缓存失效默认重召回；锁定的 pick 失效进队列问人 | ⑧、⑦ |
| D9 | 包注册必填八项 + 两项运维声明，缺项不许注册 | ④、⑦ |
| D10 | 反向检查三态（通过/警告/未完成），不静默接受、不代人决定 | ⑧、resynth 先例 |
| D11 | `tts-mimo` 抽取只搬运不改写 | ⑦、④ |
| D12 | 三个库查找包按 kind 分，不按供应商分 | ⑤、④ |
| D13 | 库查找包的 connected 以“库索引已建成”为判据 | ⑧、④ |
| D14 | 三个未来包只记四项接入点，不写调用代码 | ⑦、④ |
| D15 | 生成包接通后 Generate 升为 High，须人确认 | §11.3、⑧ |
| D16 | 拒绝文案按缺什么分三档，不许一句“没有管线”盖住 | ④、⑧ |
| D17 | 库查找找不到时拒绝里必须带召回统计 | ④、§5.4 |
| D18 | chart 分支二选一由用户定，确认前按分支 B 实现 | 权限边界（U1，不硬编原则） |
| D19 | slot 只认目标，约束一律进 spec | ⑦、⑤ |
| D20 | style/variants/pick 是管线级字段，不是包级字段 | ④、§5.5 |
| D21 | pick 缺省 1，variants 缺省生成 3 / 查找 5；pick 越界报 invalid | ⑦、§5.5 |
| D22 | Generate 写 generators.yaml 与 content.yaml 引用，不写锁、不调网络 | ⑤、① |
| D23 | 服务商切换永不自动失效旧锁 | ⑦、⑨ |
| D24 | 库查找命中锁引用，不复制文件；配漂移处理 | ⑤ |
| D25 | 确定型 lock_mode 为 description，产出是缓存不是资产 | ②、③ |
| D26 | 占位卡与正式资产共用同一 gen: id，原地替换 | ⑤、⑧ |
| D27 | 占位卡不阻塞剪辑与编译，只阻塞导出 | ⑧、§11.5 |
| D28 | dry-run 总价只汇总可执行已知成本；null / 预留 / 0 三者分开 | ⑧、④ |
| D29 | gen_estimate 扩展只加分支，不改 tts 分支 | ⑦ |
| D30 | risk 粒度是 src（文件级），镜头继承 | ⑤ |
| D31 | license → risk 默认映射表 | ④ |
| D32 | find 默认只返回 clean/attribution；unknown 须显式指定（硬过滤） | ④、⑦、⑧ |
| D33 | clean 与 attribution 排序同等；risk 只进理由不进排序 | ①、⑦ |
| D34 | 显式包含后 unknown 同等排序，候选卡注明 risk=unknown | ①、⑧ |
| D35 | 默认模式下 unknown 镜头不能成为时间/规则路种子 | ④ |
| D36 | risk 与 authorized 是两个独立硬过滤，AND 叠加；--include-unknown 不解除 authorized | ④、⑦ |
| D37 | CC BY 类缺 attribution 的，risk 记 unknown 并 warning | ⑦、④ |
| D38 | 新增顶层 provenance 表，sources 保持 src→哈希不变 | ⑤、⑦ |
| D39 | provenance 的键是 src，不是 shot id；8 字段全是文件级 | ⑤ |
| D40 | license 与 source_platform 枚举值写死 | ④、⑦ |
| D41 | risk 由收集器按映射表推导，禁止手写；读盘重算校验见 D109 | ⑤ |
| D42 | source_url 只存稳定原始页面；密钥、签名 URL 不写入索引 | ⑨、⑤ |
| D43 | index.rs 内三处改动（ExistingIndex/read_existing/write_index/drop_src） | ⑦ |
| D44 | provenance 跟着 drop_src 走；哈希复用时旧 provenance 保留；fetched_at 是首次抓取时间 | ③、⑨ |
| D45 | provenance 缺字段按缺省补；非法枚举值读盘报 Err | ⑦ |
| D46 | 旧索引缺 provenance 时 risk 缺省 unknown，find 默认隐藏并 warning | ⑦、⑧ |
| D47 | ShotView 加 risk 字段，适配层映射，recall() 第一步并列检查 | ④、⑤ |
| D48 | 收集器只产文件 + provenance sidecar；run_ingest 是唯一落盘入口 | ⑤ |
| D49 | 用户上传零改动，走现有 clip ingest；provenance 由上传动作本身定 | ②、③、④ |
| D50 | 下载前先判授权等级，判不了默认 unknown；DRM 不碰；先暂存后入库 | ④、⑦ |
| D51 | Pixabay 图片+视频+音乐同一 key 同一套解析；竖屏后过滤；直链 24 小时过期立即存 | ③、④ |
| D52 | Pixabay 音乐非官方 API 停服时退路是官网手动下载走上传口径 | ⑦ |
| D53 | Openverse 只作图片补充：CC0 直筛、无 key；超限即停不重试 | ④、⑦ |
| D54 | 音乐入库复用 music.rs 的 analyze；IndexMusic 不加字段 | ④、⑤ |
| D55 | 配乐检索走独立确定性筛选，不走 recall()；命中零 token | ①、②、④ |
| D56 | Content ID 标记记 provenance 可选第 9 字段，不进 IndexMusic、不进 risk 三档 | ⑤、⑧ |
| D57 | 素材文件按来源分子目录存 media/ 下；过渡期先平铺，来源只由 provenance 记录 | ⑤、⑨ |
| D58 | 库每工程一份；工程外只允许下载缓存，不参与任何事实 | ⑤、⑨、③ |
| D59 | TTS 反向检查口径不变（< 0.9 警告标注、不阻塞锁定） | ⑦、⑧ |
| D60 | TTS 检查只在新合成时跑，缓存命中不重跑 | ③、⑦ |
| D61 | TTS 检查结果只写锁文件条目，不写回 narration.yaml | ⑤ |
| D62 | 音乐节拍检查复用入库已算的值，不重算 | ③、④ |
| D63 | 音乐响度检查只定结构与处置，量与阈值已定（D96） | 结构已定（U13 已定） |
| D64 | 音乐响度可纠正警告、不可纠正拒绝（区间边界见 D96） | ④、⑦ |
| D65 | 音乐检查不碰 C-M1 的 1.5 门 | ⑦ |
| D66 | 库图反向检查用入库已存描述比对，零 token、零新 VLM 调用 | ③、② |
| D67 | 生图比对四字段逐字段，景别硬项、其余取最小值 | ④、⑤、⑦ |
| D68 | 库图比对低于阈值降级注明理由；景别明确冲突硬过滤；阈值 300‰（D97） | ⑧、① |
| D69 | 生成槽位接通后生图反向检查才启用 VLM 现场重写 | ④、③ |
| D70 | 视频库命中不新增反向检查，入库结果就是检查结果 | ③、② |
| D71 | 缺描述的视频不进图像路候选；可经时间/规则路出现并注明“无描述” | ⑦、⑤ |
| D72 | 视频生成槽位反向检查只留槽位 | ④ |
| D73 | 图表/地图反向检查只校验数据三项，不看画面 | ④、① |
| D74 | 数据源唯一主人是源描述；插件须返回数据回执，不一致拒绝入库 | ⑤、⑦ |
| D75 | 不接插件时没有可校验的图表，不给假通过 | ⑦ |
| D76 | 插件接口：纯渲染函数 + 版本号，同一输入 → 同一字节产物 | ⑦、④ |
| D77 | 风格包与内容分离在插件侧体现 | §8、⑤ |
| D78 | 插件产出落在“生成”步，锁定步只存源描述 | §8、⑨、③ |
| D79 | 插件缓存失效只认 spec/style_pack/plugin_version 三样 | ⑦、⑤ |
| D80 | 接插件后 chart kind 走插件路径 | §8、②、③ |
| D81 | 接插件不改变其它 kind 的路径 | ⑦ |
| D82 | 不接时 chart kind 拒绝文案 + 下一步菜单 | ⑧、D75 |
| D83 | 不接不影响已锁定的其它素材 | §8、⑤ |
| D84 | music 槽位用独立 `{gen:}` 键，不塞进 `{cue:}`（两个命名空间） | ⑦、§4.4 |
| D85 | `{gen:}` 在 `load()` 时解析，compile 只认真实 id；懒读表；`clip execute` 走 `load_for_execute` 跳过解析 | ⑤、⑦、§4.4 |
| D86 | 漂移只记 warning（`Project.warnings` → 报告 `warnings`），默认继续用旧版引用；锁缺 `entry_hash` 另记警告后继续 | ⑧、§5.8、§5.2 |
| D87 | 冻结时解析进快照；冻结后改 gen 引用不生效，编译时 `src` 比对报 `frozen_visual_changed` / `frozen_visual_missing`；音乐仍读 live | ⑦、⑤、⑧、§5.4 |
| D88 | `{gen:}` 引用由 `clip execute` 在锁定成功时写进 `content.yaml`，Generate 当场不写 | ⑤、⑦、§4.4 |
| D89 | 同槽位重复 Generate：新命中取代未锁定的旧条目，删旧占位卡；miss 不取代 | ⑤、§4.4 |
| D90 | 图片槽位三选一（`shot:` / `image:` / `{gen:}`），`{gen:}` 按 `entry_ref` 前缀分辨图片/视频 | ⑤、⑦、§4.4 |
| D91 | 图片时长须有显式主人：fill/bars 走 `VisualKind::Still`，fixed 走 `len`，rigid 拒绝，无主时长拒绝 | ⑤、⑥、⑦ |
| D92 | 图片编译：assemble 图片分支、`Clip.image`、OTIO 不改、冻结另建 `image_of_clip` | §4.4 |
| D93 | 图片召回与反向检查现状已够，不补；`lookup_images` 纯文本匹配，不接向量召回 | §4.4 |
| D94 | 图片库不复用 `recall()`：独立 images.yaml + vectors.bin sidecar + provenance 表 | ⑤、§4.4 |
| D95 | execute 的 D88 写引用对 image 放开：`write_gen_ref` 加 "image" 臂 | ⑤、§4.4 |
| D96 | 音乐响度校准值：目标 -16.0 LUFS、可补 12 dB、静音下限 -60.0 LUFS、削波上限 +1.0 dBTP | §8.2 |
| D97 | 生图比对阈值 300‰（interim 500‰ 作废；2026-12-04 已作废，见 D103） | §8.3 |
| D98 | `clip ingest-image`：图片正式入库命令，VLM 单图一次写四字段描述进 images.yaml；向量明确不写（2026-12-04 已作废，见 D102） | ②、③、⑤、§7.6 |
| D99 | `Op::Swap` 遇 gen / image 槽位拒绝，不正确处理；普通 shot 槽位放行 | ⑤、⑦、§4.4 |
| D100 | 一句话 spec 不展开，只比已指定字段；未指定字段记 `None` 不参与总分 | ④、⑤、⑦、⑧、§8.3 |
| D101 | `clip discard`：丢弃未锁定条目（status 改 discarded、删占位卡）；已锁定拒绝退出 1 | ⑤、⑨、§4.4 |
| D102 | 图片向量进 vectors.bin：条目键放宽为条目 id（`shot:` / `img:` / `img:#field`）；`run_embed` 清理按图片行判定；ingest-image 与 embed 同跑回填 | ②、③、⑤、§7.7 |
| D103 | 字段相似度换成余弦语义度量，阈值重校准为 650‰（D97 的 300‰ 作废）；无向量时 Demote 警告仍锁定 | ①、⑦、§8.3 |
| D104 | 已锁定条目再次 execute 时缺引用补写；引用指另一条目时不覆盖；冻结段跳过 | ⑤、⑨、§4.4 |
| D105 | `clip find` 返回图片候选：向量路（整描述余弦 ≥0.55）+ 实体路；分数带交错合并、带内镜头优先；risk 口径与镜头侧一致 | ①、⑦、§4.4 |
| D106 | license 枚举加 `own`：D31 加行 `own → clean`、删 user_upload 例外行；新上传行 license 写 own | ④、⑤、§7.2 |
| D107 | `clip provenance set`：只改元数据、不重算分析；无 --risk；risk 改后重算；entry_hash 不变 | ③、⑤、§7.2 |
| D108 | `clip provenance backfill`：缺行且在 media/user_upload/ 下补 own/clean 行；定不了留缺行不编造；旧 own 行迁移 | ⑤、⑨、§7.2 |
| D109 | 读盘 risk 重算校验：不一致记 warning 不报 Err；存盘值胜出；落点 load_find_inputs 全量重算 | ⑤、⑦、§7.2 |
| D110 | 配乐风格/情绪 tags 落点 provenance.tags；Generate 侧 mood/style 不接线到 tags | ④、⑤、§7.2 |
| D111 | `clip collect`：暂存成功删、失败留现场且 Err 带暂存路径；sidecar 与下载文件同目录，risk 按映射重算不信任手写 | ⑤、⑦、§7.3 |
| D112 | 反向检查失败档：TTS asr_permille <100、image 总分 <200‰ 记 failed_check，仍锁定、不阻塞、不删除 | ⑧、§8.6 |
| D113 | 音乐节拍检测置信度门 1.5 维持不变（实测分布：通过侧 ≥1.581、拒绝侧 BPM 全不可信） | ⑦、§7.4 |
| D114 | D103/D105 阈值样本扩充后仍维持：650‰ 与 0.55（匹配最低 0.638/0.750，跨事件误通过 0/440） | ①、⑦、§8.3 |
| D115 | 锁引用跨工程复用按内容重找（src_hash + kind + src_in/out），不打包文件 | ⑤、⑨、§5.2 |
| D116 | `clip export` 写 export.otio 的同时写 build/attribution.txt：clean 不列、attribution 必列、unknown 标来源不明 | ⑧、§4.5 |
| D117 | 占位卡渲染：灰斜纹 + spec 一句话，≤640px 折叠一行（界面惯例，无 §1 原则可推导） | §6.1 |
| D118 | ingest 复用判定须有产出条目（shots 或 music），分析失败不算「看过」；MUSIC_PYTHON 回落 WHISPER_PYTHON | ③、⑦、§7.4 |
| D119 | resynth 预检自动补 TTS 锁 stub（0.24s/字、stub-unverified）；init 骨架补齐 generators.yaml 等，不补别人的锁 | ④、⑤、⑧、⑦、§7.4.3 |
| D120 | 反向检查输出附 whisper 转写文本 asr_text（原样存锁条目与 Outcome，<900 时 detail 附文本） | ⑧、⑤、②、§7.4.3 |
| D121 | execute 不替 L2 新建 music 键；无槽位错误追加明确下一步（先加槽位再 execute 补写） | ⑤、⑦、①、§7.4.3 |
| D122 | 镜头切分阈值保持 0.4（九素材 × 四阈值实测：真/假切点分数区间重叠，单阈值分不开） | ⑦、⑤、④、⑧、§7.4.3 |
| D123 | export 产物各归其主：export 只写 .otio、--mp4 只写 .mp4；attribution 内容变才写；不删对方产物 | ⑤、⑦、§7.4.3 |
| D124 | raw::Tts 加 failed_check 字段（只读），load 必须接受锁写出的字段 | ⑤、⑦、§7.4.3 |
| D125 | `clip merge-shots` 人工合并相邻同源镜头段；被槽位/锁指着拒绝；合并口径全是确定函数 | ①、⑦、⑤、④、③、⑧、§7.4.3 |
| D126 | failed_check 进待决队列：queue::build() 末尾派生 q:failed_check:<id>，锁一字不动 | ⑤、⑦、⑧、§7.4.3 |
| D127 | execute 汇总拆分引用已写入/未写入并点名；visual 无槽位错误同步指引；孤儿锁 validate 告警 | ⑧、⑤、§7.4.3 |
| D128 | Web 发 attribution.txt：另开 GET /api/export/attribution.txt，不打包 zip，不改 /api/export；复用 build_attribution | ⑤、⑦、⑧、④、§7.4.4 |
| D129 | MCP 新增 resynth 工具：直接复用 CLI clip resynth 的同一条管线，MCP 层只做薄适配；不查租约、不重写 build/ | ④、⑤、③、⑦、⑧、⑨、②、①、§7.4.4 |





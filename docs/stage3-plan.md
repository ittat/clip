# 阶段 3 规划：从“能改”到“能交付”

定稿：2026-11-29。依据：`docs/design.md` §10（四种视图）、§8（生成素材管线）、
§11.3（单句重合成低风险）；`docs/handoff.md` §8（待定问题）；设计 §15
的阶段表只到阶段 2，阶段 3 是新阶段。
分支：从 main 新开 `stage3-deliver`（stage1-collab 已合 main 且用户定留着不动）。

## 目标（第一性原理）

阶段 2 证明了人能改完片子且 0 静默丢失，但改完的旁白还是“估算”时长
（锁文件占位、标“待重合成”），大纲和素材库两个视图还是空的，时间线也
只是简化版。阶段 3 的目标：**改完的片子能真正交付**——旁白是真合成的，
不再有“估算”标签；四种视图齐全；专业时间线到位。退出标准：

- 改一句旁白 → 真重合成 → 锁文件更新 → 时长不再标估算；连续改 3 句都如此
- 四种视图（大纲/脚本/时间线/素材库）都在，任一视图选中节拍、其他视图同步高亮
- T2 层考试题能考（至少 T2-06 TTS 重合成能跑通）

## 范围候选

做（候选）：
- **A 大纲视图**：拖段落卡片；看预算条和情绪曲线（设计 §10：大纲 = L4 + L3）
- **B 素材库视图**：检索；点任意节拍列出可替换候选（设计 §10：素材库 = 媒体索引）
- **C 真实 TTS 重合成**：改句后真合成、写锁文件、去“估算”标签；单句成本 < ¥0.1
  属于低风险（设计 §11.3）。这是 M1 留下的最大尾巴，也是 T2 考试的前置
- **D 专业时间线**：完整的专业多轨（设计 §10；阶段 2 M2 只做了简化版）
- **E 考试隐藏集 + T2 层启用**：隐藏集还没写；T2 依赖 retext/generate 管线，
  retext 已在 M1 落地，generate 的另一半是素材生成管线（见“不做”）
- **F 收尾小项**：冻结后补丁锚点在待决队列显示 unanchored 的毛边（M4 已知，
  效果已 baked 在快照里、只是队列里看着吵）

不做（延后）：
- 素材生成管线（生图/生视频/AI 配乐，设计 §8）：比 TTS 大得多，另起阶段；
  没有它，T2 里依赖 generate 的题仍考不了，只先打通 TTS 这一半
- 页边缩略图、Tauri 原生预览、移动端布局：阶段 2 已延后，继续延后
  （Tauri 预览对应设计 §15 的 H5，16ms 目标，与阶段 0 并行验证的假设，
  不属于“能交付”的主线）

## 决策表

| # | 决策 | 建议 | 理由 |
|---|---|---|---|
| 1 | 阶段 3 做到哪 | ✅ 已定：A+B+C | 大纲+素材库+TTS（2026-11-29 用户点选） |
| 2 | TTS 接哪个引擎 | ✅ 已定：MiMo，先走通管线 | 速阅线在用的 MiMo 先走通管线（2026-11-29 用户点选）；接口按厂商无关设计（设计 §3.5），换引擎不改上层。实现时需确认 MiMo 的词级时间戳能力（锁文件要逐词时间），没有则用 ASR 对齐补 |
| 3 | 大纲和素材库哪个先 | ✅ 已定：大纲先行 | 先定结构（讲故事层）再换素材（细节层），与阶段 2“脚本视图先行”同理（2026-11-29 用户点选） |
| 4 | 专业时间线进不进阶段 3 | ✅ 已定：延后 | 范围决策 1 已排除 D；简化版已够验收、够用；完整专业多轨是大工程，单独成阶段更干净 |
| 5 | 考试隐藏集 + T2 进不进 | ✅ 已定：延后 | 范围决策 1 已排除 E；M3 落地后 T2-06 技术上可跑，但启用工作不在阶段 3 内 |
| 6 | 分支 | ✅ 已定：从 main 新开 stage3-deliver | stage1-collab 已合 main；阶段 3 从 main 起新分支，干净 |
| 7 | 冻结 unanchored 毛边 | ✅ 已定：随阶段 3 收尾修掉 | 小修，不单独成里程碑 |

## 里程碑（已定）

- **M1 大纲视图**：段落卡片可拖、预算条（空心推导/实心声明）与情绪曲线；
  与脚本视图选中联动。
  （已完成 2026-11-29：同一页脚本视图上方加大纲区；卡片拖动走 `Op::Move`
  变更集落盘 `structure.yaml` 的 `sequence`；预算条空心画推导值、实心画声明值；
  点卡片选中段落、与脚本视图和时间线双向联动；情绪曲线因无真实数据源只画了
  明确标注的占位，见实现记录。）
- **M2 素材库视图**：检索；点任意节拍列出可替换候选；换候选走变更集。
  （已完成 2026-11-29：同一页时间线下方加素材库区；检索按镜头 ID 与 desc
  字段子串匹配；候选复用编译的 `query`（MCP 同一套排序），top 5、附档位理由；
  点候选走 `Op::Swap` 变更集落盘 content.yaml；情绪曲线方案已定 (a)，
  见实现记录与待定节。）
- **M3 真实 TTS 重合成**：改句后真合成、写锁文件、去“估算”标签；
  反向检查（ASR 转回文字比对，设计 §8）；失败时回落到估算并明确标注。
  （已完成 2026-11-29：`clip resynth` 命令 + 网页“重新合成”按钮，手动触发；
  MiMo 预设音色「茉莉」合成、FNV-1a 指纹缓存、ASR 反向检查、词时间按真实总长
  等比估算并标 `words_estimated`；mood 字段与真实情绪曲线一并落地。
  见实现记录。）
- **F 收尾**：冻结后补丁锚点在待决队列显示 unanchored 的毛边随阶段 3 修掉。
  （已完成 2026-11-29，见实现记录。）

## 实现记录（M1，2026-11-29）

- 分支：从 `origin/main`（c2d64aa）新开 `stage3-deliver`，本地做，不推不合。
- 后端（`crates/clip/src/web.rs`）：新增 `POST /api/move`
  （`{"section": "S2", "after": "S1"}`，`after` 为 `null` 或缺失时移到最前），
  走现成的 `Op::Move` 变更集（作者 human，风险 Medium），落盘
  `structure.yaml` 的 `sequence`；`GET /api/project` 不用加字段——卡片要的
  段落 ID、role、节拍数、dur/natural/min/budget（声明/推导）、冻结态都已在返回里，
  且段落数组本身就是 `sequence` 顺序。守卫复用 `Op::Move` 自带的：段落不存在、
  移到自己后面、冻结段重排都被拒。
- 前端（`crates/clip/src/web_ui.html`，同一页、脚本视图上方）：
  - 段落卡片：每段一张，显示段落 ID、role、所含节拍数、时长/预算/最短时长；
    HTML5 拖放（`draggable`，冻结段不可拖），拖动时卡片半透明 + 插入线预演，
    松手提交；原地不动不提交；拖到列表空白处 = 移到最后。提交后状态栏报新顺序
    与变更集编号。
  - 预算条：按设计 §10，推导值画空心（透明底 + 蓝框）、声明值画实心（蓝底），
    另有黑竖线标当前时长、灰竖线标最短时长；刻度上限取推导值 1.5 倍与声明值、
    当前时长三者最大（与脚本视图滑杆同刻度）。
  - 选中联动：选中态扩为“节拍 + 段落”双态（`selected` / `selectedSection`），
    集中到 `applySelection()`：点大纲卡片选段落（脚本视图整段、时间线段落底色、
    大纲卡片同步高亮）；点任意节拍选节拍并自动带出它所属的段落。
  - 情绪曲线：只画了明确标注的占位（“暂无情绪数据”），没有编造数据。
    查明：设计 §3.4 给段落留了 `mood` 字段（structure.yaml 示例
    `{id: S2, role: argument, budget: 40s, mood: 上扬}`），§5.2 也写了
    `mood: 上扬 # 来自 L3`；但 `Section` 模型只有 role/budget/beats 三个字段，
    全仓库代码没有任何一处读 `mood`，夹具的 structure.yaml 也没有标注——
    设计上有字段、实现上没接线，当前没有可用的真实数据源。
- 验证：105 个单元测试全过（新增 5 个 move 测试：移到最前、after 移回、
  未知段落拒、移到自己后面拒、冻结段重排拒）；19 个黄金用例全过；
  fmt/clippy（-D warnings）干净；页面 JS 过 node --check。
  手动实测（夹具复制到 /tmp/clip-m1-accept 跑 `clip web`，仓库夹具未动）：
  S2 拖到最前 → 变更集 cs:20462a9aa8ae（human，中风险），总长 1080cs 不变，
  顺序变 [S2, S1]，`sequence: [S2, S1]` 落盘；`clip history` 里有这条记录；
  未知段落 S9 被拒「段落 S9 不存在」；再移回后顺序与总长恢复，状态 ok。
  浏览器里的真鼠标拖动未在本机实测（无 live browser），拖动逻辑经
  node --check 与接口级验证，待用户在 Windows 上验收时拖一次确认。

## 实现记录（M2，2026-11-29）

- 分支：`stage3-deliver`（M1 的改动在上面，不动它），本地做，不推不合。
- 候选排序（规划待定已决）：**沿用编译的 `query`**（`core-collab::read::query`，
  MCP `query` 工具同一套），不另写一套。`query` 的排序键是
  （长度档 → 角色是否一致 → 是否和别处重复用素材 → 描述相同项数 → ID），
  与设计 §5.4 的元组一一对应、诚实降级：
  - 语义匹配档 → desc 字段相同项数（没有语义向量；字段对字段比对，设计 §5.10
    同款思路）。夹具的 desc 几乎不重叠，S2.b1.visual[1] 的 3 个候选 similar 全是 0，
    这档在夹具上跑不起来，是数据问题、不是代码问题。
  - 节奏契合档 → 无数据（镜头内无运动峰值/事件对齐数据），省略。
  - 时长适配档 → rank 0 够长 / 1 需慢放（≤20%）/ 2 不够长。
  - 画质档 → index 里无画质字段，省略。
  - 连续性 → reuse（别处已用或 src 区间重叠）排后 + 标注。
  - 新鲜度 → 无使用时间数据，省略（reuse 已覆盖“已被使用”）。
  - ID → 字典序兜底。
  - 硬过滤（§5.3）的实际情况：`intent.forbid` 是旁白禁词（夹具为空），模型里
    没有镜头级 forbid 结构；授权字段 index 里没有；`rules.yaml` 的规则作用域
    是 beat/section，没有镜头级禁用。`query` 保留 rank 2 与已用镜头（排最后 +
    标注），不在 web 层另行排除——否则 Web 与 MCP 行为分裂。
  - 理由由档位现拼（前端 `candReason`，与 `query` 返回的 fit/similar/reuse/
    role 字段一一对应），不是编的分值。
- 后端：
  - `core-collab::read` 新增 `media_list(src, q)`（检索；`q` 为空列出全部；
    返回 shot/src/dur/desc/used_by），`desc` 的读取从 `query` 里抽成共用的
    `shot_desc`。`query` 本身一行未改（MCP 与考试继续用同一套）。
  - `web.rs` 新增 `POST /api/media`（`{"q": "..."}`）、`POST /api/candidates`
    （`{"slot": "S2.b1.visual[1]"}`，调 `query` 取 top 5）、`POST /api/swap`
    （`{"target": "...", "shot": "..."}`，走 `Op::Swap` 变更集，作者 human）。
    都是 POST：`serve_conn` 会把 GET 的查询串截掉，POST + JSON 体最稳。
    `GET /api/project` 的节拍 visuals 里补了 `shot`/`role`/`fit`（直接取模型，
    报告的 index 就是枚举位置，与模型顺序一致）。
  - 守卫全复用现成的：`Swap` 自带冻结段拒、镜头不存在拒、槽位越界拒。
- 前端（`web_ui.html`，时间线下方新卡片，与大纲/脚本/时间线选中联动）：
  - 检索框（输完 200ms 搜一次）：镜头卡片显示 desc、时长、src、used_by；
    有选中槽位时每张卡有“换到当前槽位”按钮（冻结段禁用）。
  - 点任意节拍：该节拍每个画面槽位一块，列 top 5 候选卡（镜头、时长、长度档
    徽章、desc、档位理由、“换成这个”按钮）；点槽位头选中槽位，选中态进
    `applySelection()`；候选请求带令牌，选中变了旧返回直接丢弃。
  - 换完重求解、回显总长与冲突（与改句子同一规矩），状态栏报变更集编号。
- 情绪曲线方案（规划待定已决）：**选 (a) 模型加 `mood` 字段逐段标注**，
  与设计 §3.4 一致。实现要动 core-model（`Section` 字段，project.rs:58）+
  core-store（raw `Section`，load.rs:143；唯一构造处 load.rs:875）+ 夹具标注，
  M2 不动模型层，只定方案不实现，留给 M3 时一并做。
- 验证：112 个单元测试全过（原来 105，新增 7 个：read.rs 的 media_list 检索
  1 个、web.rs 的 media/candidates/swap/冻结拒/ visuals 字段 6 个）；19 个
  黄金用例全过；fmt/clippy（-D warnings）干净；页面 JS 过 node --check。
  手动实测（夹具复制到 /tmp/clip-m2-accept 跑 `clip web`，仓库夹具未动）：
  检索“主持人”得 A.1、A.2；S2.b1.visual[1] 的候选顺序 [B.3, A.1, A.2]
  （与 MCP 既有测试钉住的顺序一致）；S2.b1.visual[1] B.2→B.3 落盘
  content.yaml（行内注释保留），变更集 cs:4604485a5701（human，中风险），
  总长 1080→1080、状态 ok，history 里有记录；再换回来恢复；
  另试过一次过短的换法：S2.b2.visual[0] B.3→B.2（需 4.00s、B.2 只有 2.50s）
  也能换，总长 1080→1060、状态 ok——求解器把节拍压短了，不是静默丢失，
  总长变化写在状态栏里；换回 B.3 后恢复 1080、ok；冻结段换镜头被拒
  「段落 S2 已冻结，归 L1 所有」；最后 /tmp 副本的 content.yaml 与
  structure.yaml 与仓库夹具逐字节一致。
  浏览器里的真鼠标点击未在本机实测（无 live browser），接口与 JS 语法已验，
  待用户在 Windows 上验收时点一次确认。

## 实现记录（M3，2026-11-29）

- 分支：`stage3-deliver`（M1/M2 的改动在上面，不动它），本地做，不推不合。
- 触发方式：**只手动触发**，不做每次改字自动调 API。`clip resynth <工程>
  [句子ID]`（不带 ID 则合成全部旁白）与网页每句旁白旁的「重新合成」按钮
  （冻结段禁用）；retext 本身不动（仍先走估算），resynth 成功后替换锁文件
  条目、去“估算”标签、重新求解回显真实总长。自动触发的利弊已论证过：
  改字是高频操作，自动调 API 会误触扣费、遇网络抖动还会在编辑时插队报错，
  手动触发一次只调一次、可预期，符合设计 §11.3（单句重合成 < ¥0.1 属于
  低风险）的前提是“单句”而不是“每次按键”。
- 管线（新文件 `crates/clip/src/resynth.rs`，设计 §8 五步，provider 做成包，
  接口按厂商无关设计）：
  - 描述：narration.yaml 的文字 + voices.yaml 的声音包
    `{provider, voice?, rate?}`；只支持 `mimo` 与 `stub` 两种 provider，
    其他明确报错；stub 声音包直接拒掉（“该声音包是替身，未接真实 TTS”），
    不经过 trait。
  - 解析：文本先经 `spoken_text()` 去标记（`{注定|zhu4ding4}` 只留字、
    `[停0.3]` 整段去掉）再合成；读音标记按默认读音合成、停顿标记目前丢弃
    （v1 局限）。缓存指纹 FNV-1a 64 位，指纹串 `模型:16位十六进制`，输入是
    模型 + 音色 + rate 的 bit 位 + 口语文本。
  - 生成：`TtsProvider` trait（`synth(text, voice) -> wav 字节` +
    `asr(wav) -> 转写文本`）；`MimoProvider` 用 curl 子进程调 OpenAI 兼容
    接口（与速阅线 `tts_mimo.py` 同款做法：同一接口、同一模型、同一重试
    退避），不用 Python 脚本本身。TTS 模型 `mimo-v2.5-tts`（预设音色，
    `audio: {format: wav, voice}`），ASR 模型 `mimo-v2.5-asr`（`input_audio`
    base64 wav）。base 默认为 `https://api.xiaomimimo.com/v1`（环境变量
    `MIMO_BASE_URL` 可改）；密钥先读环境变量 `MIMO_API_KEY`，再读
    `~/workspace/mimo-tts/.env`；找不到就报错，绝不写进代码、日志、锁文件
    或提交里。curl 参数 `-sS --max-time 240 -X POST <base>/chat/completions
    -H "Authorization: Bearer <key>" -H "Content-Type: application/json"
    --data-binary @- -w "\n%{http_code}"`；请求体必须用 spawn 后写 stdin
    再 `wait_with_output()`——直接 `.output()` 会让 curl 一直等 stdin
    （直到 --max-time 超时），这是实现时抓到的一个真 bug。重试 3 次
    （仅 429/5xx/curl 失败，退避 5s、10s），4xx 直接失败并截取错误信息
    （≤200 字）。Base64 自己实现编解码（crates.io 在本机上 403，无 base64
    crate 可用），有 round-trip 测试。WAV 时长只解析 RIFF 头（fmt 块须为
    PCM、采样率与 block_align 非 0；data 块），整数算 flicks（i128 中间值）；
    不是标准 WAV 就报错，不猜时长。
  - 缓存：命中条件是锁文件条目 hash 与指纹一致 **且** 锁文件词文本拼接
    与当前分词一致 → 直接复用（Cached），不调 API。已锁定素材换服务商
    不覆盖（指纹变了才重合成，且只在手动触发时）。
  - 锁定：音频写 `<工程>/gen/n_<ID>.wav`（如 `gen/n_S2.2.wav`），每成功
    一句写一次锁文件（防中途被杀丢进度）；锁文件字段顺序与仓库现有锁文件
    一致（顶层 entries 在前、format 在后；条目 audio、dur、hash、words
    在前，新字段追加在后），`words_estimated` 用 `false 时跳过`、
    `asr_permille` 用 `None 时跳过`，未动过的条目重写后逐字节不变；
    写入用 `to_string_pretty` + 末尾换行。`core-store` 新增
    `write_tts_lock`（只写 `locks/tts.lock.json`，仅重合成管线可用；
    `write_edited` 不写锁文件的守卫原样保留，变更集仍不能写锁）。
  - 入库：编译时读锁文件（已锁定的素材换服务商不覆盖）；重合成不写变更集、
    不记 history（它不改源文件；锁文件的哈希就是审计痕迹）。
  - 词时间：MiMo 不给词戳，本机也没有 whisper（无 whisper.cpp 二进制、
    无 ggml 模型、`faster-whisper`/`openai-whisper` 均未装；速阅线的
    faster-whisper tiny 与 ai_teardown 的 whisper.cpp 都是 macOS 路径），
    所以逐词时间用 `estimate_words(真实总长, 新句字数, 词表)` 等比估算；
    锁文件条目标 `words_estimated: true`；总长是实的、词边界是估算的。
    不编造词时间，也不要为此去装一整套 ASR。
  - 反向检查：合成后用 MiMo ASR 转回文字，与口语文本比对（归一化：只留
    字母数字、ASCII 转小写；Levenshtein 相似度，千分比）。≥900（0.9）
    通过；低于 900 只警告并把 `asr_permille` 写进锁文件，不阻塞锁定；
    ASR 调不通时标注「反向检查未完成」，同样不阻塞。数字读法差异
    （如 2026 读成二零二六）是已知局限，未做中阿数字统一。
  - 失败回落：MiMo 调用失败（计费/网络）时保留估算、明确标注失败原因，
    不把失败写成成功；整句失败时退出码 3（部分失败也 3），全成功/缓存
    为 0，工程格式错为 2（沿用 compile 的映射）。
  - 声音包：mimo 须有 voice（预设音色名）；rate 缺省 1.0，须有限且为正，
    且必须等于 1.0（用 `to_bits()` 比，不用浮点比较——工作区 clippy 禁
    浮点运算与比较），否则明确报错「MiMo 预设调用不支持调速：rate 须为
    1.0，语速由求解器在 ±8% 内调节」。
  - 冻结段：旁白所属段落已冻结时拒绝重合成（“段落 X 已冻结，归 L1 所有：
    先解冻再重合成”），与 M1 的 retext 守卫一致。
- 模型层（mood 字段，方案 (a) 落地）：
  - `core-model` 的 `Section` 加 `mood: Option<String>`；
    `TtsEntry` 加 `words_estimated: bool`。
  - `core-store/load.rs` 的 raw `Section` 加 `mood`（`#[serde(default)]`）、
    raw `Tts` 加 `words_estimated` 与 `asr_permille: Option<i64>`（均为
    `#[serde(default)]`，否则 `deny_unknown_fields` 会拒收新锁文件）；
    `build_tts` 透传 `words_estimated`；`Section` 构造处加 `mood: s.mood`。
  - 夹具：`voices.yaml` 改成 `narrator: {provider: mimo, voice: 茉莉,
    rate: 1.0}`（预设音色「茉莉」真实可用，见 ai_teardown 的
    `voice_audition.py`；「小吴」是 voiceclone、需个人参考音频，不宜进
    仓库夹具；设计 §3.5 的示例 `voice: 小吴` 是旧示例）；
    `structure.yaml` 逐段标 mood（S1：平静，S2：上扬）。**锁文件不动**
    （保持 stub，等手动验证时在 /tmp 副本里重合成）。
  - 编译层本来也给 `VoiceTiming` 加了 `words_estimated`，但 core-compile
    内没有任何一处读它（UI 是从 `p.tts` 直接读的），clippy 报死字段，
    已删掉——权威来源只有一个（`TtsEntry`），不留两份。
- 后端（`web.rs`）：新增 `POST /api/resynth`（`{"id": "n:S2.2"}` 或 `{}`
  表全部）+ `resynth_route`（返回 outcomes + 前后总长/状态 + 刷新后的
  project）；`project_json` 的段落加 `"mood"`、旁白加 `"words_estimated"`
  （从 `p.tts` 直接读，不走报告）；模块头路由文档补上。
- 前端（`web_ui.html`）：静态情绪占位 div 换成动态曲线容器
  （`renderMood(p)`，从 project 的 sections 画 SVG 折线，纵轴是情绪词的
  展示顺序、低落→平静→上扬→高潮，无 mood 时保留占位文案）；每句旁白旁加
  「重新合成」按钮（冻结段禁用，点后 POST `/api/resynth`，状态栏报结果
  并重渲染）；旁白加「词时间估算」标签（`n.words_estimated` 时显示，
  与「估算」标签区分）；页脚补一句重合成说明，并把已过时的「段落预算的
  拖动在 M3」那句改掉（那是阶段 2 的 M3，现易混淆）。
- 验证：127 个单元测试全过（原来 112，新增 15 个：resynth.rs 12 个——
  base64 round-trip、WAV 时长、相似度、指纹、单句合成+缓存、改句后去估算、
  stub 拒、未知 provider 拒、未知句子拒、冻结拒、ASR 不匹配警告、ASR 失败
  不阻塞；web.rs 3 个——project_json 的 mood/words_estimated、stub 声音包
  失败路径、未知句子拒；单元测试里绝不调真实 MiMo API，provider 用
  MockProvider）；19 个黄金用例全过（mood 字段不进求解报告，无需 bless）；
  fmt/clippy（-D warnings）干净；页面 JS 过 node --check
  （先把 `<script>` 块抽出来再 check）。
  手动实测（夹具复制到 /tmp/clip-m3-accept，仓库夹具未动）：
  - 改 n:S2.2（“数据显示，三年里没有一项指标达标。”→“数据出来了，三年里
    没有一项指标达标。”）后编译：`tts_resynth_needed: [{"estimated": true,
    "narration": "n:S2.2"}]`，总长仍 10.80s（估算按旧语速）。
  - 跑 `clip resynth /tmp/clip-m3-accept n:S2.2`（真实 MiMo，12.9 秒）：
    已合成 `gen/n_S2.2.wav`（169KB，ffprobe 3.52s；stub 是 3.2s），锁文件
    该条目 dur 2483712000 flicks、hash `mimo-v2.5-tts:9e5526c5ae75b875`、
    `words_estimated: true`、16 个词、未动过的 n:S1.1/n:S2.1 逐字节不变；
    再编译 `tts_resynth_needed: []`，估算标签消失；总长仍 10.80s——
    S2 被声明预算 8.0s 钉住（自然长 8.12s），求解器把多出的 0.32s 压掉了，
    不是没生效。
  - 再跑一次同一句：0.028 秒，「已缓存」，没调 API。
  - 跑 `clip resynth /tmp/clip-m3-accept --json`（全部，19.0 秒）：
    n:S1.1 合成 3.04s（stub 2.4s）、n:S2.1 合成 3.68s（stub 3.6s）、
    n:S2.2 缓存 3.52s；总长变为真实值 11.44s（1144cs），状态 ok
    （目标 11s ±10% → 9.9–12.1s）；`gen/` 里三段 wav 齐全。
  - 网页（`clip web` 8129 端口，curl）：`/api/project` 里 S1 mood 平静、
    S2 mood 上扬，三句 `estimated: false`、`words_estimated: true`，
    时长 304/368/352cs，总长 1144cs；`POST /api/resynth {"id":"n:S1.1"}`
    返回 cached + 总长 + 刷新后的 project。
  - **ASR 反向检查三次全部失败**：MiMo 返回 402 `Insufficient account
    balance`。TTS 合成正常出音频，ASR 调不通——按设计标注「反向检查未完成，
    已锁定但未校验」，不阻塞锁定。费用：MiMo 限时免费期内，响应里不带计费
    信息，无法从返回里读出本次花费；ASR 的 402 说明该账号在 ASR 模型上
    已无可用余额（或该模型不在免费范围内），是账号/计费侧的问题，不是
    管线问题。**待用户确认：是否给账号充值或换 ASR 校验方式**（否则反向
    检查长期处于“未完成”状态）。
  - 实现时抓到的两个真 bug（已修，有测试钉住）：① `post()` 用 `.output()`
    却不往 stdin 写 body，curl 会一直等输入直到 --max-time 超时，改成
    spawn + 写 stdin + `wait_with_output()`；② 音频文件名多了个 `n_` 前缀
    （`gen/n_n_S2.2.wav`），改成 `gen/{id}.wav`。
  浏览器里的真鼠标点击/拖动未在本机实测（无 live browser），接口与 JS
  语法已验，待用户在 Windows 上验收时点一次「重新合成」确认。

### 补记：反向检查换成本地 faster-whisper（2026-11-29）

用户定“换校验方式”后，MiMo ASR 调用已删（不再调已知 402 的接口），
反向检查与词时间改走本地 faster-whisper。以上“词时间”“反向检查”
两条以本补记为准。

- 助手脚本 `scripts/whisper_asr.py`：ffmpeg 转 16k 单声道 → numpy →
  `WhisperModel("small", device="cpu", compute_type="int8")` →
  `transcribe(audio, language="zh", word_timestamps=True")`，输出全文与
  词戳 JSON。直接传 wav 路径会撞本机 faster-whisper 1.2.1 与 PyAV 的
  版本冲突（`av.open(metadata_errors=...)` 报错），传 numpy 数组绕开
  解码；whisper 常出繁体字（數據/顯示），用 OpenCC 转简体再返回
  （与 backfill 的 align 同款；OpenCC 不可用时原样返回）。
- 接线：`TtsProvider` 只剩 `synth`；新增 `AsrProvider` trait
  （`transcribe(wav 路径) -> Transcript{全文，词戳}`），`WhisperAsr`
  实现它；`MimoProvider` 不再含 ASR。venv 路径由 `WHISPER_PYTHON`
  指定，缺省 `~/workspace/ai-video-editor/data/venv-whisper/bin/python`；
  python 找不到时明确报错、保留估算与“未完成”标注，不把缺环境写成
  合成失败。助手脚本编译进二进制（`include_str!`），运行时写临时文件
  再调；单句超时 600 秒（超时先杀子进程），stdout/stderr 丢弃、结果
  走 out.json 文件（避免管道写满死锁）。浮点只出现在秒 ↔ flicks 换算
  这一处（模块顶 `#![allow(clippy::float_arithmetic)]`，与 otio 同款）；
  超时用的时钟读法按 mcp.rs 的先例加了 allow（只管等多久，不影响
  编译结果的确定性）。
- 词时间真实：whisper 词戳 + backfill 规则对齐到原文（LCS 匹配、
  听错的字按序列位置插值，不改稿子；`align_words` 纯函数）。匹配率
  低于一半（500）视为对不齐，回落到等比估算并明确标注——锚点不到一半
  时，对齐并不比估算多提供真实信息。`words_estimated` 为 false 时锁
  文件里该字段省略（`skip_serializing_if`），界面「词时间估算」标签
  随之消失。
- 实测（/tmp 副本，改 n:S2.2 后跑 resynth）：单句 19.3 秒，反向检查
  0.923、匹配率 0.923、词时间真实；全部三句 29.1 秒（n:S1.1 2.56s/
  1000、n:S2.1 3.36s/1000、n:S2.2 缓存 2.72s/923），总长 10.04s、
  状态 ok；再跑一次全缓存 0.071 秒，没调 API。锁文件三条
  `words_estimated` 均无、`asr_permille` 1000/1000/923；编译
  `tts_resynth_needed: []`；网页 `/api/project` 里 mood 正常、
  `POST /api/resynth` 返回 cached。单句 whisper 约 10 秒
  （模型加载约 5 秒 + 转录约 4 秒）。
- 观察：whisper 会把“数据”听成“书籍”（繁体已转简体，但同音近音词
  仍会错），相似度 0.923 刚过 0.9 线；0.9 阈值对 whisper 的听错较
  敏感，后续可考虑按对齐匹配率另算，但阈值本身不动（等用户定）。
- 测试：133 个单元测试全过（127→133，新增 6 个：对齐 4、解析 1、
  缺 python 回落 1），19 个黄金用例全过；单元测试不调真实 MiMo、
  不跑真实 whisper（转录逻辑用替身测）。

## 实现记录（F 收尾，2026-11-29）

冻结后补丁锚点在待决队列误报 unanchored 的毛边已修掉（编译侧，不动队列层、不动求解器）。

- 根因（复现确认）：冻结 S2 后报告里 ov1、ov3 报 unanchored，ov2 正常为 frozen——
  三条锚点走三条不同的解析路径，坏的是其中两条：
  - ov1（词锚点 `n:S2.1.w2`）：词锚点查 `all_beats(out)` 里的节拍排布，但求解器
    对冻结区只输出区起点、不输出节拍排布（`beats: []`），S2.b1 找不到，解析返回 None。
  - ov3（镜头偏移 `shot:B.3@+1s`）：镜头/事件/标记锚点查 `shot_pos`，在片段里按
    `shot` 找；冻结片段重建时 `shot` 被写死为 None，快照里又不存镜头，所以找不到。
  - ov2（拍子锚点 `bar:M1.2.b3`）本来就通：`place_music` 在 M4 已把冻结节拍算进去，
    M1 的排布还在。它的备选锚点 `ev:B.2.1` 仍为 null——事件在 4.48s，冻结快照里
    该片段经 ov2 裁头后从 4.55s 才开始，事件已不在用到的素材范围内，属实，
    不影响队列（备选锚点不产生冲突）。
- 修法（全在 `crates/core-compile/src/lib.rs` 的 `assemble`/`Resolver`）：
  - 词锚点：`Resolver` 加 `frozen_voice` 表（旁白 → 冻结快照里该句旁白的起点、时长），
    从快照的 A1 片段 + 区起点算；活节拍查不到时回落到这张表，公式与活节拍同构
    （起点 + 词偏移 × 实际时长 / 原速时长，分母即 `voice_timing(...).dur`，
    与求解器 `VoicePlacement.natural` 同源）。快照就是冻结时的求解结果，解析值
    与冻结前逐 flicks 一致。
  - 镜头/事件/标记锚点：`assemble` 里建画面槽位 → 镜头表（从 `content.yaml` 的
    visual 槽位来），冻结片段重建时恢复 `shot`。`Clip.shot` 只被 `shot_pos` 读，
    改动收敛，不影响时间线 JSON（`to_json` 不输出 shot）。
  - 文案：`explain` 里 frozen 状态的说明从「目标在冻结段里，没有应用」改成
    「目标已冻结，效果在冻结快照里，解冻后恢复」——原来那句容易被读成补丁丢了。
    网页补丁列表本来就有「段落已冻结」标签，不用改；待决队列只列报告里的
    conflicts，冻结补丁不再产生 conflict 就自然不在队列里。
  - 真 unanchored 不受影响：解析不到且目标没冻结时仍报 unanchored（G-10 的同款语义；
    加载层还会先校验锚点本身在索引里存在，词不存在、事件不存在都在加载时就拦下）。
- 验证：136 个单元测试全过（133→136，新增 3 个：冻结后三补丁不报 unanchored 且状态
  为 frozen、解冻后恢复 applied、去音乐后 ov2 真报 unanchored）；19 个黄金用例全过
  （G-10 的真 unanchored 期望未动）；fmt/clippy（-D warnings）干净；页面 JS 过
  node --check（未改前端）。
  手动实测（夹具复制到 /tmp/clip-f-accept2，仓库夹具未动）：冻结前三补丁 applied、
  队列「没有待决项」；冻结 S2 后队列仍「没有待决项」，报告 conflicts 为空，三补丁
  状态均为 frozen，且 `at` 与冻结前逐 flicks 一致（ov1 2399040000、ov2 4092480000、
  ov3 5503680000）；`clip explain` 补丁段三行均为「目标已冻结，效果在冻结快照里，
  解冻后恢复」；解冻后三补丁恢复 applied，队列仍空。

## 验收

- 改一句旁白 → 真重合成 → 锁文件更新 → 时长不再标估算；连续改 3 句都如此。
- 四种视图（大纲/脚本/时间线/素材库）都在，任一视图选中节拍、其他视图同步高亮。
- T2-06（TTS 重合成）能跑通（启用工作不在阶段 3 内，只验证管线通）。

## 待定

- TTS 引擎选型：✅ 已定 MiMo，先走通管线（决策 2）。
- 大纲视图的情绪曲线数据从哪来：✅ 已定方案 (a)——模型加 `mood: Option<String>`
  字段 + 加载时解析，structure.yaml 逐段标注（人写，或 AI 在立项/选片时写，
  走变更集）。另两个备选（(b) 从音乐能量与画面简述情绪字段推导、
  (c) 只做段落级 mood）不再考虑。✅ 已实现（M3，见实现记录）：夹具 S1 平静、
  S2 上扬，大纲情绪曲线按 低落→平静→上扬→高潮 画真实数据。
- 素材库视图的候选排序：✅ 已决——沿用编译的 `query`（见实现记录 M2），
  不另写一套；缺数据的档位诚实降级、不编分值。

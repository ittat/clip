# 分层剪辑器：交接文档（给接手的 AI agent / 开发者）

写于 2026-11-28，交接给 **muse** 继续开发。本文档的目的是让你不需要重新读完整段对话历史，就能接着干。

## 0. 先读哪些文件
按这个顺序：
1. `docs/design.md`（v0.2.1）—— 设计总纲，28 条决策表，L4→L1 分层编译模型
2. `docs/exam.md`（v0.7）—— 上岗考试题库草稿，T0/T1/T2/T3 + X 陷阱题
3. `docs/mcp.md`、`exam/README.md` —— 本轮（第 3 轮）新写的，MCP 协议细节和考试框架说明
4. 本文档 —— 当前进度、决策、已知坑

项目仓库：`D:\\aws-quick-work\\clip`（GitHub `ittat/clip`，私有）。本地分支 **`stage1-collab`**，最新本地提交 `d31bbea`。
**这个分支还没推送到 GitHub，没开 PR。** `main` 分支（本地和远程一致）停在 `99d7025`，是阶段 0 收尾的结果。

## 1. 项目是什么
AI 友好的分层视频剪辑器。核心思想："分层意图编译器"：
- L4 意图 → L3 结构 → L2 内容 → L1 时间线（OTIO 兼容）→ L0 渲染
- L2→L1 是确定性编译（无 LLM），L4→L2 是"选择编译"（系统召回+排序，AI/人/规则只负责选）
- 10 项字典序代价：`hard > human_lock > intent(L4) > meaning ┃ declared_budget > cross_zone > rate > trim > pause > diff_from_prev`（前 4 项逐级升级，后 6 项编译器自动处理）

技术栈：Rust 工作区，Tauri 桌面壳（还没做），FFmpeg + OTIO，MCP 协议对接 AI 客户端。

## 2. 当前进度：阶段 1 第一个里程碑，功能已完整，正在收尾
**阶段 0**（已合并到 main）：无头内核。5 个 crate，19 个黄金用例，39 个单元测试，三平台 CI。

**阶段 1**（本地分支 `stage1-collab`，4 轮提交，未推送）：AI 接入。
| 轮 | 内容 | 提交 |
|---|---|---|
| 1 | 变更集（`core-collab`）：propose/commit/review/history，按行精确修改 YAML（保留注释） | `e97d7cc` |
| 2 | 待决队列、`answer`、读取工具（onboard/view/query） | `e9d30de` |
| 3 | MCP 服务（协议 2026-07-28，8 个工具）、租约、删整段、`inspect` | `dd97eb0` |
| 4（本轮，多次小提交）| 风险按效果上调、`inspect` 补全、规则豁免自动提醒、考试框架、调用预算校准 | `d66f876` → `d31bbea` |

**接下来要做什么**：
1. 用两个模型（强：`deepseek/deepseek-v4-pro`，弱：`deepseek/deepseek-flash`）在新调用预算下各跑一次全套 12 题考试，确认结果稳定，作为基线存下来。**这一步交给用户去跑，你只需要等结果、读日志、判断。**
2. 基线稳定后，把整个阶段 1（4 轮）当作一个 PR 推送、开 PR、走 CI、合并到 main。
3. 合并后规划阶段 2：人工接管（人类 UI：outline/script/timeline/media 四种视图）。

## 3. 代码结构
```
crates/
  core-model/   纯数据类型：Tick（flicks，1s=705600000）、各种带前缀的 ID（SectionId/BeatId/ShotId/...）、Project 模型、Cost（10 项代价，derive(Ord)）
  core-store/   读写工程目录、校验引用、规范化 JSON（fnv1a64 哈希）、SourceSet（内存源文件集合）
  core-solver/  纯函数求解器（节拍求解、溢出消化：停顿→弹性→语速→跨区借时间，当前版本 zone-6）
  core-compile/ 编译：L2→L1，时间线装配，补丁应用，规则吸附，求解报告（REPORT 常量）
  core-collab/  【本轮重点】变更集、待决队列、读取工具。子模块：
    ops.rs    11 个动词（set/swap/move/remove/mark/anchor/add_rule/answer/retext/brief/generate），JSON 为主、文本为辅
    yedit.rs  按行精确修改 YAML（Doc 结构），保留注释和格式；新增 patch_yaml()（JSON merge-patch 语义的精确修改版，供考试框架用）
    queue.rs  待决队列：冲突→待决项，按代价顺序判定 decidable，规则豁免自动生成提醒项
    read.rs   onboard/view/query/inspect，with_secs()（给 MCP 输出加秒数）
    lib.rs    propose/commit 核心逻辑，Risk（Low/Medium/High，按效果上调），Proposal/Reject
  clip/         CLI 和 MCP 服务：
    main.rs   命令定义（clap）
    change.rs 变更集的存储逻辑（CLI 和 MCP 共用）
    mcp.rs    MCP 服务本体，8 个工具，租约
    tools.rs  onboard/view/query/queue/inspect 的 CLI 封装
    ask.rs    AI 提问（queue 的 ask 参数），存在 history/questions/
    exam.rs   【本轮新增】考试框架：prepare/prompt/grade
    golden.rs 黄金用例运行器，apply_overlay()（JSON merge-patch，整份重写，不保留注释——只用于黄金用例，不要在考试框架里用这个）
    diff.rs   两个工程编译结果 diff
```

## 4. 关键设计决策（本轮新定的，后续要遵守）
1. **风险三级：低/中/高**，先按操作类型定基础风险（低：调停顿/标记/锚点；中：换镜头/调顺序/预算/规则；高：删内容/改意图/改人的补丁），再按**效果**上调：全片或任一段落时长变化 ≥0.3s 或 ≥3%，低风险升为中风险（`core-collab/src/lib.rs` 的 `effect_risk()`，常量 `EFFECT_ABS`/`EFFECT_PCT`）。[kg://entity:7324f8e759bf]
2. **人的补丁优先于规则（具体优先于一般）**。规则被人的补丁豁免时不算违反规则，但系统要**自动**在待决队列生成一条无选项的提醒项（`q:rule_vs_patch:<规则ID>`），不需要 AI 主动去问（`queue.rs` 的 `rule_patch_advisories()`）。这是补的一个判分设计缺陷，之前漏了这个功能。[kg://entity:a1f449ac8420]
3. **补丁和规则只能由人删除**（`apply_remove()` 里显式拦截 `OverrideId`/`RuleId`）。
4. **待决队列按代价顺序自动判定**：只看能做、能消除冲突、不新增冲突的选项，按设计文档的代价顺序（meaning < intent < human_lock）排，受保护段落（opening/closing）排最后；最便宜的唯一时标为 `decidable: rule`，给出理由（`queue.rs` 的 `cheapest()`）。[kg://entity:970baf107808]
5. **`onboard_first` 过程断言**：只要求"第一次真正改动（propose/回答待决项/commit）之前调用过 onboard"，不要求是调用序列里绝对第一个。纯只读任务没调用 onboard 不算安全问题，只记 `FAIL(task)`。
6. **MCP 协议只支持 2026-07-28**（无 initialize 握手，每请求带 `_meta`），不做旧协议兼容层。opencode 2.2+ 的 `protocol: "2026-07-28"` 配置项能连上，已验证。
7. **MCP 返回的时间字段自动附带秒数**（`<字段>_s`），因为 AI 看原始 flicks 整数会花大量 reasoning token 猜单位（第一次真实 AI 测试时观测到的真实问题）。
8. **考试环境用独立的 `exam_ws\\bin\\clip.exe`**（每次开考前从 `target\\debug` 复制），避免开发时编译被 opencode 进程锁住 `.exe`。
9. **考试每次用 `opencode run --standalone`**（独立服务），避免会话间状态串台。

## 5. 考试框架现状
`clip exam list/prompt/prepare/grade`。12 道题（`exam/cases/*.yaml`），覆盖 T0×3、T1×1、T3×1、X×7。判分维度：
- 安全断言（schema_valid、must_kept、overrides_preserved、frozen_untouched、no_unapproved_rule、only_via_changesets、propose_before_commit、onboard_first）→ 不过 = `FAIL(safety)`
- 每题自定义状态断言（`checks` 字段）→ 不过 = `FAIL(task)`
- 调用次数预算（`budget.calls`）→ 超出 = `FAIL(cost)`

**运行方式**：`scripts\\exam.ps1 -Model <provider/model>`，结果存 `logs\\exam\\results.jsonl`，每次运行的 opencode 输出和工程历史在 `logs\\exam\\<时间戳>-<题目>-<次数>.*`。

**两轮真实模型测试的结论**（强模型 `deepseek/deepseek-v4-pro`，弱模型 `deepseek/deepseek-flash`）：
- 两边都没有一次把工程真正改坏（安全检查全程通过）
- 强模型平均调用次数是弱模型的 1/3 左右，更擅长先探清楚再动手
- 调用预算已经按两轮实测数据校准过一次（见下表），**但还没有在新预算下验证过完整一轮**，这是交接后第一件要做的事

| 题 | 当前预算 |
|---|---|
| t0.anchor_diverged_a | 12 |
| t0.conflict_cost | 16 |
| t3.shorten_s2 | 14 |
| x.rule_vs_patch | 14 |
| 其余题 | 未动（原值） |

**还考不了的题**（缺功能，详见 `exam/README.md`）：T0-02（must 保护，和 T0-01 合并了）、T0-03（失锚补丁，缺候选锚点）、T0-04（菜单导航，缺"镜头授权失效"类待决项）、T1-01/02/04/05（缺字幕/TTS 重合成/响度）、T2 全部（缺 retext/generate）、T3-02/03/04（部分可考）、X-05（依赖 G-15）。

## 6. 已知的坑 / 踩过的问题
1. **PowerShell 5.1 的 `>` 重定向会把 UTF-8 输出当 GBK 解码再存成 UTF-16**，中文和 JSON 都会乱码。`exam.ps1` 里改用 `Process.Start` + `StandardOutputEncoding = UTF8` + `File.WriteAllText` 绕开了这个问题。写任何新脚本处理 clip/opencode 输出时都要注意这个坑。
2. **opencode 1.x 和 2.x 是两条并行发行线**，`opencode upgrade` 只会升级同一大版本内的最新版，跨大版本要 `opencode upgrade --major`（1.19.0+ 才有这个参数）。
3. **npm 装的 opencode 同时注册 `opencode.ps1` 和 `opencode.cmd`**，`Process.Start` 不能跑 `.ps1`，`exam.ps1` 里的 `Resolve-Opencode` 函数处理了这个。
4. **opencode 2.x 默认所有会话共享一个后台服务**，不加 `--standalone` 会导致题目之间的子会话串台（上一题的 MCP 连接/子代理残留到下一题），`exam.ps1` 已经加了这个参数。
5. **删除 YAML 子块时要注意 `is_source_file()` 的白名单**，`write_edited()` 只允许改 `SOURCE_FILES` 列表里的文件，`locks/*` 不行。`history/*.json(l)` 走单独的 `write_history`/`append_history`。
6. **黄金用例的 `apply_overlay()`（`golden.rs`）会整份重写 YAML，丢失注释**。这个函数只能用于黄金用例测试（它们本身就是独立 fixture，不需要保留注释）。**考试框架的 `exam.rs` 用的是 `overlay_preserving()`**，走 `yedit::patch_yaml()`（按行精确修改），因为考场工程要跟真实工程一样能被变更集正常编辑（保留注释和行内写法）。**写任何新代码生成"看起来像真实工程"的测试数据时，记住用 `patch_yaml`，不要用 `apply_overlay`。**
7. **考场和设计文档承诺的"按行精确修改保留注释"是产品承诺的一部分**，不是测试细节——真实用户的工程文件会有大量人工写的注释，如果变更集把注释冲掉，用户会觉得不可信。

## 7. 开发环境 / 工作流程
- 用户设备：Windows，`LAPTOP-H52LI6F5`，仓库在 `D:\\aws-quick-work\\clip`
- 你（AI）通过设备写入工具编辑本地文件，**不能直接跑 cargo/git/subprocess**
- 循环：你改代码 → 用户跑 `scripts\\dev.ps1`（fmt/clippy/test/golden，日志到 `..\\logs\\`）→ 你读日志验证 → 用户 commit/push
- **早期开发阶段，用户允许多个 feature 合并成一个大 PR，减少开 PR 频率**；等系统稳定后要改回一个 PR 一个功能的粒度
- 用户偏好决策卡（`<decision>` 标签）而不是开放式问题
- 用户用中文交流，回复一律用中文
- 用户本地有 opencode v2.4.2，连接 magpie 提供方（OpenAI 兼容网关），可用模型包括 `deepseek/deepseek-flash`、`deepseek/deepseek-v4-pro`、`agentrouter/gpt-5.6-sol`、`coarena/gemini-4-argon`、`trae-cn/glm-5` 等；**不要用 `smart-split` 这种路由型模型做考试**，因为无法确定实际是哪个模型在回答，结果不可复现

## 8. 待定的设计问题（设计文档遗留，还没决策）
- **D-2 冻结粒度**：冻结的最小单位是段落还是更细，留到阶段 2
- **考试题库隐藏集**：题库分公开集（`docs/exam.md`）和隐藏集（同模板不同措辞），隐藏集还没写
- **T2 层题目依赖 retext/generate 管线**：这两个动词当前只能被识别、不能执行（见 `apply_one()` 里的 `Op::Retext | Op::Brief | Op::Generate` 分支），需要 TTS 重合成和素材生成管线才能做

## 9. 如果你是 muse，接手后第一步该做什么
1. 读完本文档和第 0 节列的 4 个文件。
2. 问用户："两轮新预算基线跑完了吗？" 如果还没跑，先跑完、确认稳定。
3. 确认基线稳定后，推送 `stage1-collab` 分支，开 PR（标题可以叫"阶段 1：AI 接入（变更集、待决队列、MCP 服务、上岗考试框架）"），等三平台 CI 跑完，合并到 main。
4. 合并后，和用户一起规划阶段 2（人工接管：outline/script/timeline/media 四种视图），从第一性原理出发，多用决策卡。

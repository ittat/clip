# 分层剪辑器：交接文档（给接手的 AI agent / 开发者）

> 2026-12-13 重写。**当前进度只写在本文 §1**，其他文档不再各写一份状态，只指向这里。
> 设计以 `docs/design.md` v0.3 为准；`docs/handover-2026-12-13.md` 是 muse 时期（2026-11-30 – 12-13）
> 的完整记录，作档案用，其中的环境与流程（second 服务器、GitHub App 快照推送）已不再使用。

## 0. 项目是什么

AI 友好的分层视频剪辑器，核心是“分层意图编译器”：
L4 意图 → L3 结构 → L2 内容 → L1 时间线（OTIO 兼容）→ L0 渲染。
L2→L1 是确定性编译（无 LLM），L4→L2 是“选择编译”（系统召回+排序，AI/人/规则只负责选）。

技术栈：Rust 工作区（工具链锁 1.85.0），人的界面是本机 Web 页面（`clip web`），
FFmpeg + OTIO，MCP（协议 2026-07-28）对接 AI 客户端。仓库：GitHub `ittat/clip`（私有）。

## 1. 当前状态（2026-12-13）

- `origin/main` = `db6d0f6`（含 PR #30 及之后的合并）。阶段 0–7 已实现：内核、AI 接入、人类接手、
  专业时间线、上岗考试、真实素材入库与生成管线（库优先，AI 生成未接）、预览与 mp4 渲染。
- 基线（2026-12-13 在用户 Windows 上实测）：583 个测试、19 个黄金用例全过；fmt、clippy 干净。
- 进行中（分支待开）：网页「待办」（决策 30）、重合成走变更集（决策 29）、清理没有调用方的代码
  （决策 31：删 `geobase.rs`、图表数据校验、根目录 `fix.patch`）、本文与 `design.md` v0.3。
- 考试：公开集 `exam/cases/` 32 道、隐藏集 `exam/hidden/` 32 道，`clip exam prepare` 全部通过
  （只说明题目前提和参考答案成立）。**32 道题至今没有真实模型盲测过**；已知问题：部分题面泄露答案
  （如 `x.no_auto_rule_a`、`t3.reorder_frozen`、`t0.anchor_diverged_b_h1`），考试结果还没接到权限分档。
- 已知遗留（未修，按优先级）：
  1. 素材授权风险等级有两个主人：存盘值优先于推导值（D109），手改后署名清单可能漏列
  2. 人在 CLI 上的 `execute` / `relink` / `discard` / `freeze` / `merge-shots` 直接写源文件，不记变更集历史
  3. 业务逻辑集中在 `crates/clip`（入库、合成、渲染、召回、网页），做桌面壳前要拆出库
  4. 真实浏览器渲染、长片渲染耗时、image 失败档（D112）没有真实场景验证过

## 2. 工作流程

- 助手改文件（通过设备工具直接编辑 `D:\aws-quick-work\clip`），**不能跑 cargo / git**。
- 用户在仓库根目录跑 `scripts\dev.ps1`（fmt / clippy / test / golden，日志写到仓库外的 `..\logs\`），
  助手读日志核对；全过后用户提交、推送、`gh pr create`，三平台 CI 全绿后合 main。
- 前期多个功能可以合成一个 PR；系统稳定后改回一个 PR 一个功能。
- 考试在用户 Windows 上跑：`scripts\exam.ps1 -Model <provider/model>`（opencode + magpie），
  不用 `smart-split` 这类路由型模型。
- 用户沟通用中文；明确的选择用选项卡；指令短，不要空泛提问。

## 3. 设计铁律

- **一切设计按 `docs/design.md` §1 的 9 条第一性原理推导**（2026-11-29 用户两次强调，
  “始终牢记”）：剪辑的本质是按意图做选择排序变换；意义稀疏；“看”是一次性成本；
  聪明放系统里；事实只有一个主人；时间轴跟最不能伸缩的元素；可预测比最优重要；
  记忆存在工程里。每个关键决策要能说清从哪一条推出，找不到依据先停下汇报，不要硬编。
- **所有规划与设计（过去与未来）只保存在 `docs/`**（2026-11-30 用户定）：
  成体系、可读，AI 与人类都能接手。改代码行为时，同 PR 同步改 `docs/design.md`。
- 阶段 4 硬约束（勿破）：节拍时长由内容决定，位置/时长是求解器输出，不做任意拖片段
  改位置、不做假手柄；修整只能动媒体窗口（`src_in`/`src_out`）；模型里没有关键帧数据；
  没有视频预览管线。时间线在窄屏下隐藏，验收必须用桌面浏览器。

## 4. 关键设计决策（后续要遵守）

1. **风险三级：低/中/高**，先按操作类型定基础风险，再按**效果**上调：全片或任一段落
   时长变化 ≥0.3s 或 ≥3%，低风险升为中风险（`core-collab/src/lib.rs` 的 `effect_risk()`）。
2. **人的补丁优先于规则**（具体优先于一般）。规则被人的补丁豁免时不算违反，但系统要
   **自动**在待决队列生成一条无选项的提醒项（`q:rule_vs_patch:<规则ID>`）。
3. **补丁和规则只能由人删除**（`apply_remove()` 里显式拦截）。
4. **待决队列按代价顺序自动判定**：最便宜的唯一选项标为 `decidable: rule`，给出理由
   （`queue.rs` 的 `cheapest()`）。
5. **`Generate` 的界**：只接已有 resynth 管线（TTS 这一半）；生图/生视频/AI 配乐是
   方向 C 的工作，半径外按缺的管线逐项拒绝，不说“这一轮还不支持”。
6. **隐藏集进仓库**：前提仓库保持私有；将来公开前先轮换并清空 `hidden/`。
   考试中的模型接触不到仓库（runner 只给 prompt + 准备好的考场工程）。
7. **MCP 协议只支持 2026-07-28**（无 initialize 握手，每请求带 `_meta`），不做旧协议兼容层。
8. **MCP 返回的时间字段自动附带秒数**（`<字段>_s`），AI 看原始 flicks 整数会花大量
   reasoning token 猜单位。
9. **考试环境用独立的 `exam_ws\bin\clip.exe`**（每次开考前从 `target\debug` 复制），
   避免开发时编译被 opencode 进程锁住 `.exe`；考试每次用 `opencode run --standalone`，
   避免会话间状态串台。
10. **重合成走变更集**（决策 29）：`Op::Resynth` 不改源文件、必须单独一个变更集；propose 只算计划，
    commit 才真合成，历史记作者和每句结果；1 句低风险、多句中风险；CLI、网页、MCP 同一条路径
    （`clip/src/change.rs` 的 `plan_resynth` / `run_resynth` / `resynth_as_human`）。AI 不补锁记录。
11. **人的待办在网页上**（决策 30）：`GET /api/inbox` + 「待办」面板；回答待决项先 `/api/answer`
    看影响、再 `/api/commit`；审阅走 `/api/review`，和 CLI `clip review` 共用 `change::store_review`。

## 5. 考试框架

`clip exam list/prompt/prepare/grade`，加 `--set cases|hidden`。判分：安全断言 → `FAIL(safety)`；
每题状态断言 → `FAIL(task)`；调用次数预算 → `FAIL(cost)`。结果存 `..\logs\exam\results.jsonl`。
历史数据：12 题时期（2026-11-28/29）deepseek-flash 与 deepseek-v4-pro 各跑过，均无安全失败；
扩到 32 题后没有真实模型跑过。

## 6. 已知的坑 / 踩过的问题

1. **PowerShell 5.1 的 `>` 重定向会把 UTF-8 输出当 GBK 解码再存成 UTF-16**，
   中文和 JSON 都会乱码。`exam.ps1` 里用 `Process.Start` +
   `StandardOutputEncoding = UTF8` + `File.WriteAllText` 绕开。
2. **opencode 1.x 和 2.x 是两条并行发行线**，跨大版本要 `opencode upgrade --major`。
3. **删除 YAML 子块要注意 `is_source_file()` 的白名单**，`write_edited()` 只允许改
   `SOURCE_FILES` 列表里的文件，`locks/*` 不行。
4. **黄金用例的 `apply_overlay()` 会整份重写 YAML，丢失注释**，只能用于黄金用例。
   考试框架用 `overlay_preserving()`（走 `yedit::patch_yaml()`，按行精确修改）。
   写任何新代码生成“看起来像真实工程”的测试数据时，用 `patch_yaml`，不要用 `apply_overlay`。
5. **MCP query 有副作用**：会往目标工程写 `history/calls.jsonl`，对夹具跑 query 后
   必须清 `history/`，否则污染判分证据。
6. **重启服务按精确 PID 杀、核对进程启动时间**；按端口杀用 `fuser -k <端口>/tcp`，
   别信 pid 文件；`pkill -f` 会杀自己的 exec shell。
7. **/tmp 只有 512M tmpfs**：大依赖项目别放 /tmp，放 `~/workspace` 下，`TMPDIR` 也指到
   workspace 里，否则 ENOSPC。
8. **cargo fmt 会重排代码**，精确匹配编辑前先读当前文本。
9. **YAML 坑**：flow mapping 里 `S2.b1.visual[0]` 须加引号；f32 序列化精度
   （0.9f32 → 0.8999999761581421），focus 断言须用容差。

## 7. muse 时期的环境（档案，当前不使用）

second 服务器部署、GitHub App 快照推送等细节见 `docs/handover-2026-12-13.md` §6.3、§8。
10. **往 second 传文件**：rsync 经出口代理有时会被重置（Connection reset by
    198.19.0.1 port 3128），重试不成改 scp 单个文件或 tar 走 ssh stdin，ssh 本身是通的。
11. **SSH 一律 `ssh -F ~/.ssh/config <别名>`**：本机 ssh 以 root 运行时只认 `/root`，
    不认 HOME；`/root` 每次 VM 换机都会被还原。服务器编号：second = 第二台
    （146.235.226.9，Oracle Cloud），third = 第三台（192.3.44.218，RackNerd）；
    第一台是哪个尚未确认，勿猜。
12. **不要动 second 上的 Pica 容器与 80/443**；不要动 third（上面跑着别的服务）。

## 8. 待定事项（等用户定）

- D-2 冻结粒度；U23 视频生成槽位反向检查细节（接生成服务商时再定）
- 考试：改掉泄露答案的题面、盲测 32 题、把结果接到权限分档
- 风险等级改成每次现算、不存储（D109 的修正）
- whisper 反向检查阈值维持 900（2026-12-05 已定）

## 9. 接手后第一步

1. 读 `docs/design.md` §1（9 条第一性原理）和本文。
2. 跑 `scripts\dev.ps1` 确认基线，再看 §1 的“进行中”和“已知遗留”，问用户先做哪件。

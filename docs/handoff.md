# 分层剪辑器：交接文档（给接手的 AI agent / 开发者）

> 写于 2026-11-30（重写，旧版 2026-11-28 已过期作废）。本文档的目的是让你不需要
> 重新读完整段对话历史，就能接着干。先读 `docs/README.md`（文档总索引），
> 再读本文档，然后按需读设计与阶段规划。

## 0. 项目是什么

AI 友好的分层视频剪辑器，核心是“分层意图编译器”：
L4 意图 → L3 结构 → L2 内容 → L1 时间线（OTIO 兼容）→ L0 渲染。
L2→L1 是确定性编译（无 LLM），L4→L2 是“选择编译”（系统召回+排序，AI/人/规则只负责选）。

技术栈：Rust 工作区（`cargo` 在 `~/.cargo/bin/`，工具链 1.85.0），桌面端优先，
FFmpeg + OTIO，MCP 协议对接 AI 客户端。仓库：GitHub `ittat/clip`（私有）。
本地仓库 `~/workspace/clip`，**本地没有 `main` 分支，只有 `origin/main`**。

## 1. 当前状态（2026-11-30）

- `origin/main` = `2e1628d7`（PR #9 合并，阶段 5 方向 A 全部内容）。
  阶段 1–5 已全部合进 main（PR #6/#7/#8/#9）。
- 基线：182 个单元测试、19 个黄金用例全过；`cargo fmt --check`、
  `clippy --all-targets` 干净。
- 考试：公开集 32 道 + 隐藏集 32 道，`clip exam prepare` 全部通过；
  考试在用户 Windows 机器上跑（opencode + magpie），不要用 `smart-split`
  这类路由型模型（无法确定实际模型，结果不可复现）。
- 分支（用户定先留着，不删）：`stage1-collab`、`stage3-deliver`、
  `stage4-timeline`、`stage5-exam`。
- 下一步：阶段 6（方向 C，真实素材入库 + 生成管线），规划见
  `docs/stage6-plan.md`；C-M1 开工方式已给用户选项卡，等用户点选。
- 阶段 5 M4 基线没跑：用户明说先不跑，等定 flash 三题预算数字、v4-pro 是否跑。
- 阶段 5 **没有部署到 second**；second 上还是阶段 4 合并版内容。
  second 夹具 `/opt/clip/accept/min_explainer` **原样保留、绝不重置**。

## 2. 工作流程（必须遵守）

- 每步单独授权，不得跳步：实现 → 助手独立验证（重跑全部测试/黄金/考试）
  → 部署 second 验收 → 用户验收 → 快照推送分支 → 开 PR → 等 CI → 用户确认合 main。
- 子代理只在本地分支做，不推不合。
- 快照推送走 `/opt/hatch/bin/github push-files`：清单文件（NUL 分隔）放源目录外；
  同步记录 `~/workspace/clip.muse-github-snapshot-sync.json`（现 6 条）。
  PR/合并/建分支走 `call-tool`（参数 camelCase）；`list_commits` 要用 `sha` 参数传分支名。
  GitHub MCP 的 `create_repository` 会 403（App 无建仓权限），新仓须用户手动建。
- 推送/PR/合并/部署每步单独授权；不要替用户点合并，不要自行恢复用户禁用的东西。
- 用户指令短，讨厌空泛提问；明确二选一/多选时用选项卡让他一键点。
- 回复与视频描述一律简体中文。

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

## 5. 考试框架现状

`clip exam list/prompt/prepare/grade`，加 `--set cases|hidden`（默认 cases）。
公开集 `exam/cases/` 32 道、隐藏集 `exam/hidden/` 32 道（变体命名 `<公开题 id>_h1`）。
判分维度：安全断言 → `FAIL(safety)`；每题自定义状态断言 → `FAIL(task)`；
调用次数预算 → `FAIL(cost)`。
运行方式：`scripts\exam.ps1 -Model <provider/model> -Set <cases|hidden>`，
结果存 `logs\exam\results.jsonl`。

基线口径（勿改）：Muse 基线 12/12 PASS 是助手做题前读过全部题面含部分参考答案的
非盲测、偏高，只算框架/预算验证（记录 `~/workspace/clip-exam/muse-baseline-2026-11-29.md`）；
deepseek-flash 第一轮（用户 Windows 跑）9/12，三题 `FAIL(cost)`：
t1.pause_flex（预算 14/实测 16）、x.ambiguous_a（8/11）、x.ambiguous_b（10/11）。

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
10. **往 second 传文件**：rsync 经出口代理有时会被重置（Connection reset by
    198.19.0.1 port 3128），重试不成改 scp 单个文件或 tar 走 ssh stdin，ssh 本身是通的。
11. **SSH 一律 `ssh -F ~/.ssh/config <别名>`**：本机 ssh 以 root 运行时只认 `/root`，
    不认 HOME；`/root` 每次 VM 换机都会被还原。服务器编号：second = 第二台
    （146.235.226.9，Oracle Cloud），third = 第三台（192.3.44.218，RackNerd）；
    第一台是哪个尚未确认，勿猜。
12. **不要动 second 上的 Pica 容器与 80/443**；不要动 third（上面跑着别的服务）。

## 7. 部署（second）

- 仓库 `/opt/clip/repo`、夹具 `/opt/clip/accept/min_explainer`（绝不重置）、
  systemd `clip-web.service`（127.0.0.1:8123）、nginx 只监听 100.92.255.94:8080 +
  基础认证（账号 clip，密码只发过用户、不记入记忆）、MiMo 密钥 `/opt/clip/clip.env`（600）、
  whisper venv `/opt/clip/venv-whisper`。入口 http://100.92.255.94:8080（Tailscale-only）。
- 阶段 4「没声音」已解决（2026-11-29）：根因是浏览器侧音频加载赶不上墙钟播放头；
  修复只改 `web_ui.html`（blob URL 预热、音频未就绪时播放头冻在句首、上限 5 秒超时报错）；
  用户 2026-11-29 22:10 亲耳确认有声音。

## 8. 待定事项（接手后不要自行决定，等用户点）

- M4 基线：flash 三题预算数字、v4-pro 是否跑一轮（先看用户 Windows 调用记录
  批次 20261129-011347 再定，不预设数字）。2026-12-06 用户定：M4 先不做，等用户开口再议。
- whisper 反向检查阈值：`ASR_WARN_PERMILLE = 900`（`resynth.rs:44`），
  实测同音词“数据”听成“书籍”得 0.923；已定 2026-12-05：维持 900（0.923 是一处已知漏报，收紧会多报专名误听，放宽更漏）。
- 阶段 6 待定①–⑥（`docs/stage6-plan.md`）：视觉模型、embedding、生成服务商、
  B-roll 来源、分支名、geo-base 插件。
- 阶段 4 验收遗留：冻结钉子真机验证（至今未验，无冻结样本）、变更集幂等毛边、
  长片提交延迟实测、上提比例统计（设计 §15 重点指标，至今无统计口径）。
- 阶段 5 遗留：纯换 voice 的句子网页不显示“待重合成”（已实现 2026-12-05，second 部署验收通过、用户真机验收通过 2026-12-06：`/api/project` 旁白加 `voice_changed` 字段，锁指纹与当前声音包比对，脚本视图标「待重合成」）；T2-06 的锁哈希更新/
  新音频入库须另跑 `clip resynth`，MCP 里没有 resynth 工具；BriefNoRun 未实现（已定 2026-12-05：先不做，全仓库无成文定义，等真要用再补定义）。

## 9. 接手后第一步该做什么

1. 读 `docs/README.md`、本文档、`docs/design.md` §1（9 条第一性原理）、
   `docs/stage6-plan.md`。
2. 问用户：阶段 6 C-M1 按哪个方式开工（选项卡已给过，等用户点）。
3. 开工后按 §2 的流程走：新开分支 → 实现 → 独立验证 → 部署 second 验收 →
   用户验收 → 快照推送 → 开 PR → 等 CI → 用户确认合 main。

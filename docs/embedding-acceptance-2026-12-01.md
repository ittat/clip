# Embedding 验收（2026-12-01）

目的：C-M2 召回用的语义向量，走 Magpie 同路（OpenRouter），选一个模型。
方法：经 Magpie 网关（`http://100.92.255.94:3425/v1/embeddings`，laptop 密钥）
调 OpenAI 兼容 embeddings 接口；6 条中文镜头描述（`{景别，主体，动作，环境}` 格式）
+ 2 条查询（“近景说话”“城市夜景空镜”），一次批量请求，看余弦相似度排序。

## 路由发现

- 模型名前不加 `openrouter/` 前缀（如 `nvidia/nemotron-3.5-embed-8b:free`）
  会被 Magpie 按 `nvidia/` 路由到 NVIDIA NIM 直连，报 404（NIM 不提供该接口）。
- 必须写成 `openrouter/nvidia/...`，才走 OpenRouter 提供商。VLM 的
  `openrouter/nvidia/nemotron-3.5-super-vl:free` 同理。

## 实测结果

| 模型 | 维度 | 价格 | “近景说话”前二 | “城市夜景空镜”第一 |
|---|---|---|---|---|
| `openrouter/nvidia/nemotron-3.5-embed-8b:free` | 4096 | $0 | #1(0.526)、#2(0.395) | #3(0.519) |
| `openrouter/nvidia/nemotron-3.5-embed-1b:free` | 2048 | $0 | #1(0.561)、#2(0.514) | #3(0.610) |
| `openrouter/qwen/qwen3-embedding-8b` | 4096 | $0.01/M tokens | #1(0.713)、#2(0.633) | #3(0.707) |

三者排序全对（说话的两个近景排前二、城市夜景排第一），余弦绝对值跨模型
不可比，看排序与间隔即可。Qwen 一次调用即通，说明 OpenRouter 账号有付费余额。

## 额度与可靠性

- 免费档（`:free`）每天 50 次请求，是全部免费模型共用的池子（含 VLM）。
  embedding 可批量（全片镜头一次请求），一部片约 1 次，不挤占 VLM 额度。
- 免费端点单提供商，可能宕机；Qwen 有 3 个提供商，近 3 天可用性 99.98%。
- Qwen 成本：约 20 个镜头 × 20 tokens ≈ 400 tokens/片 ≈ $0.000004/片，可忽略。

## 待定

用户已于 2026-12-01 点选 **Qwen3-Embedding-8B**（付费、中文最强），写入决策表第 4 行；C-M2 按此实现。

# C-M3 服务商调研（2026-12-02）

> 三路并行调研（生图 / 生视频 / AI 配乐），价格核对截至 2026-12-01/02。
> 决策状态：**2026-12-02 用户定：暂不接，留作未来拓展参考**。C-M3 改为库优先 + AI 槽位预留，见 `docs/stage6-plan.md` 决策表第 5 行。

## 首推组合

| 类别 | 首推 | 通道 | 单价 | 样片成本估算 |
|---|---|---|---|---|
| 生图 | FLUX 3 Image Klein（`black-forest-labs/flux-3-image-klein`） | OpenRouter Image API | $0.009/张（1K） | 10–20 张 ≈ $0.09–0.18 |
| 生视频 | Wan 3.0（`alibaba/wan-3.0`）720p | OpenRouter 视频 API（异步） | $0.06/秒 | 10–20 个 5 秒镜头 ≈ $3–$6，重抽一次翻倍 ≈ $6–$12 |
| AI 配乐 | Lyria 3 Pro（`google/lyria-3-pro-preview`） | OpenRouter chat completions + 音频模态 | 预览免费；正式 $0.08/首 | 一部片 1 条 BGM ≈ $0–0.08 |

视频是成本大头（约为生图+配乐的 30–60 倍），样片总成本主要看生视频重抽次数。

## 生图

- **首推 FLUX 3 Image Klein**：2026-10-15 发布，OpenRouter 唯一 provider 为 BFL 官方，中位延迟 6 秒；固定单价 768 $0.008 / 1K $0.009 / 1.5K $0.011 / 2K $0.014 / 4K $0.036；授权干净（BFL Developer Terms：产出归用户所有、可商用，须保留 C2PA 内容凭证，提示词/产出默认可被用于训练、需邮件 opt-out）；支持多比例与多参考图编辑。
- **备选 Nano Banana 2 Lite**（`google/gemini-3.1-flash-lite-image`）：走 chat completions，与已跑通的 VLM 同构，Magpie 零新增验证；约 $0.034/张（1K），只出 1K 图；授权归用户、可商用，付费档不拿用户数据训练；中文提示词与图内文字渲染较强。注意别用老款 `gemini-2.5-flash-image`（已弃用，2027-03-15 下线）。
- **Seedream 5.5 不推荐首发**：约 $0.02/张（2K），中文与图内中文渲染最强，但 Dreamina 条款“一般仅供私人、非商业使用”，且要求授予字节永久、可转授的资产使用许可，商用链不够干净。
- **免费档已死**：OpenRouter 免费清单 13 个全是文本/音频模型，无生图；最后一个免费生图（Recraft V4.1 Flash V2）已于 2026-11-28 下架；Gemini API 生图也无免费档。

## 生视频

- **首推 Wan 3.0**：2026-11-16 OpenRouter 降价 40% 后 480p $0.03/秒、720p $0.06/秒、1080p $0.12/秒（含原生音频），另加 OpenRouter 购 credit 5.5% 手续费；单镜头 2–30 秒，支持 9:16；生成约 1–2 分钟/镜头；阿里云付费 API，客户数据声明不用于训练；中文提示词友好。纠正：Wan 2.6/2.7 已于 2026-11-24 前后从 OpenRouter 下架，不能再选。
- **备选 Seedance 2.0 Mini**（字节）：720p $0.0756/秒（含音频），4–15 秒，最高 720p（无 1080p），首尾帧控制有用；商用条款原文未核实。
- **备选 Veo 3.1 Lite**（Google）：720p 有声 $0.08/秒，单镜头 4/6/8 秒档，音画质量最好；但全部输出带 SynthID 水印（与用户成片“不带 AI 标识”的口径冲突，须用户定夺），且仍是 Preview 状态、赔偿条款大概率不适用；Gemini API 的 Veo 3.1 Preview 已于 2026-10-22 关闭，OpenRouter 是实际可走的路。
- **排除**：Sora 2 API 已于 2026-09-24 关闭；Kling 3.0 比 Wan 3.0 贵约一倍；Runway Gen-4.5 无原生音频。
- **成本口径**：`Generate` 成本预估应为“单价 × 时长 × 重抽系数”，按每镜头平均重抽 1 次算总成本翻倍。

## AI 配乐

- **首推 Lyria 3 Pro**：OpenRouter 上 `google/lyria-3-pro-preview`（完整歌曲，最长约 184 秒）与 `lyria-3-clip-preview`（30 秒片段）；走 chat completions，请求体加 `"modalities": ["text", "audio"]`，必须开流式（`stream: true`）；当前预览免费，正式价 $0.08/首；纯音乐靠提示词写 instrumental / no vocals；输出 MP3 48kHz 立体声；Google 不主张生成内容所有权、商用允许、无需另购许可，每条音轨带不可闻 SynthID 水印；免费层产出不可商用，生产须走付费 credits。
- **短板**：无指定时长参数（Clip 固定 30 秒，Pro 长度由模型定）。可接受：clip 设计里音乐本就是“软”消费者，时长由编译求解决定——30 秒以下用 Clip，超 30 秒用 Pro 整首再按目标时长截断/淡出，截断点落在节拍上。
- **备选 Eleven Music v2.5**：$0.15/分钟，`music_length_ms` 指定时长最强（3 秒–5 分钟），`force_instrumental` 确定性纯音乐；但自助套餐明确排除 film、TV、radio、studio games，短视频成片是否算 film/TV 须签约前读原文确认；免费层不开 Music API、不可商用。
- **Mubert 不推荐**：无免费 API 层，Trial $49/月起（$0.49/次），月费制不适合按次成本预估；且 Mubert Inc 拥有生成曲目所有权，授权最弱。
- **Suno 不列候选**：无官方公开 API，只能走聚合器，条款与稳定性风险高。

## 动手前必须实测的三件事

1. **Magpie 是否透传新端点**：VLM 与 embedding 只验证过 `/v1/chat/completions` 与 `/v1/embeddings`。生图走 `/v1/images/generations`、生视频走异步 `/api/v1/videos`、Lyria 走 chat completions + 音频模态（SSE 流回 base64 音频），三者都须在 second 上实调。生视频大概率要直连 `openrouter.ai`（`OPENROUTER_API_KEY` 环境变量），不走 Magpie。
2. **Wan 3.0 实单核对**：跑一条 5 秒 9:16 实单，核对账单 `usage.cost`（有报告称个别模型实付价约为目录价 2.5 倍）、帧尺寸是否为原生 1080×1920、竖屏表现。
3. **Lyria 时长实测**：Pro 一次生成实际多长、结尾是否干净收尾，各跑 2–3 次看方差，再定“截断/循环”默认策略。

## 来源

- 生图：https://openrouter.ai/black-forest-labs/flux-3-image-klein 、https://openrouter.ai/google/gemini-3.1-flash-lite-image/activity 、https://freemodels.net/en/providers/openrouter/
- 生视频：https://openrouter.ai/docs/guides/overview/multimodal/video-generation 、https://www.marketerfizz.com/news/openrouter-wan-video-price-europe-routing 、https://vidfare.com/guides/veo-3-1-pricing/
- 配乐：https://openrouter.ai/collections/audio-models 、https://brainwagon.org/blog/2026-10-07-generating-pictures-music-and-video-with-openrouter 、https://www.stork.ai/blog/elevenlabs-music-2026

# C-M3 素材收集来源调研（2026-12-02）

> 两路并行调研（视频/图片、配乐），价格与条款核对截至 2026-12-01/02。
> 用户 2026-12-02 定：视频/图片主力 = 用户上传 + AI 搜索找到页面或视频后下载；免费图库只作补充。
> 决策状态：**2026-12-02 用户点选“就按首推来”：已定**——补充首推 Pixabay（一家通吃视频+图片+音乐），图片第二来源 Openverse，配乐第二来源 Incompetech，FMA 手动补充，Pexels 有 key 时再接；授权分档 clean/attribution/unknown，unknown 默认不进干净库召回。

## 首推组合

| 库 | 首推 | 第二来源 | 手动补充 |
|---|---|---|---|
| 视频/图片 | **Pixabay**（一个免费 key 同时覆盖视频+图片+音乐） | Openverse（图片，CC0 直筛，无 key） | Pexels（有 key 时竖屏首选；新 key 自 2026-09-30 起暂停发放） |
| 配乐 | **Pixabay Music**（商用、零署名，29 万+曲目） | Incompetech（全站 CC BY 4.0，须署名，2000+ 纯器乐） | FMA（逐轨 CC，只取 CC0/CC BY） |

Pixabay 一家通吃三库：同一个免费 key、同一套入库逻辑，自动化成本最低。

## 主力机制：用户上传 + AI 搜索下载

- **用户上传**：零风险最干净，`source=user_upload`，直接走现有 C-M1 ingest 链路，什么都不用改。
- **AI 搜索 → 下载**：通用搜索找视频页（`browser.search` 已在用；程序化批量可用 Brave Search API，$5/1,000 次、每月自动给 $5 额度约 1,000 次）；X 视频走已验证的 FxTwitter（`api.fxtwitter.com/<用户>/status/<ID>` 拿 mp4 直链）；通用下载器 yt-dlp 支持 1,000+ 站点。
- **授权分级（入库口径核心）**：下载前先由搜索/AI 判断授权等级——CC BY / 公共领域 / 用户自有 → 放行；未知/他人版权 → 记 `risk=unknown`。YouTube CC BY 视频约 400 万条可下可改编（须署名）；YouTube 条款禁止非官方方式下载他人视频（违规≠侵权，但再发布或商用进入版权层面）；DRM 内容不能碰。
- **硬口径**：`risk=unknown` 的素材不进“干净库”默认召回——`clip find` 默认只返回 `clean`/`attribution` 两档，unknown 须显式指定才出现（复用 C-M2 的 `authorized=false` 硬过滤思路，换一个维度）。

## 入库元数据（每条素材记 8 个字段）

`source_url`（原始页面/帖子链接）、`source_platform`（user_upload / x / youtube / pixabay / pexels / archive / wikimedia / nasa…）、`author`、`license`（枚举：cc0 / pd / cc-by / cc-by-sa / pixabay / pexels / nasa / unknown）、`license_url`、`attribution`（署名串原文，CC BY 类必填）、`risk`（clean / attribution / unknown）、`fetched_at`（抓取时间）。

## 补充来源：免费图库

- **Pixabay**：Pixabay Content License，商用+个人免费、免署名、可改；禁原样转卖、禁上架其他图库/壁纸站、禁 AI 训练；视频 24 万+ 条，4 档至 4K；免费 key 注册即发，100 次/分钟、无日/月上限，每查询最多 500 条；视频端点无 orientation 参数，竖屏靠返回宽高自行过滤（height>width）；下载直链 24 小时过期、须立即存到自己服务器；图片标准 key 最高只给 1280px（原图须申请 full API access）。
- **Pexels**：许可证干净、视频端点原生支持 orientation=portrait 筛选、至 4K，质量与竖屏支持最好；但**新 key 自 2026-09-30 起暂停发放**（截至 2026-11-02 仍未恢复），已有 key 继续可用（200 次/小时、20,000 次/月）。没有 key 就先不用，等恢复再接。
- **Openverse**（图片）：聚合 8 亿+ 图片，无 key（匿名 20 次/分钟、200 次/天），可筛 `license=cc0`，署名串现成；无视频，图片质量参差。
- **公共领域档案**：Internet Archive Prelinger（10,376 条，仅 1,876 条明确标公共领域，须逐项核对；Hugging Face 有预筛数据集约 1,900 条 PD/CC0/CC BY/CC BY-SA，约 143GB）、Wikimedia Commons（1 亿+ 文件，MediaWiki API 无 key，CC BY-SA 须同许可证分享）、NASA 影像库（14 万+，无 key，美国公共领域为主，须署名 NASA）。
- **排除**：Videvo/Mazwai 已并入 Magnific（禁 AI 用途）；Mixkit/Coverr 无 API（且禁批量下载）；Unsplash API 要求 hotlink、不许转存本地，与建本地库冲突。

## 配乐

- **Pixabay Music**：Pixabay Content License，商用、零署名、可改；29 万+曲目、13 万+音效；官方 API 只有图片和视频端点、无音频端点，程序化走**非官方 API**（第三方，`GET /v1/search` → `cdn.pixabay.com` MP3 直链，公开 key 共享 1000 次/天），有停服风险、须把官网手动下载留作退路；支持 genre/mood/length 检索与 `duration=30-120` 时长区间；注意 Content ID 风险（部分曲目已被注册，优先选无盾牌标记的曲目，入库时记是否注册）。
- **Incompetech**：全站统一 CC BY 4.0，商用允许，署名格式固定现成；2000+ 曲目，纯器乐为主；无 API，但有整库打包链接可冷启动批量拉取；署名文本写进来源元数据，成片发布时放进视频描述。
- **FMA**：逐轨 CC，只取 CC0/CC BY；NC 禁商用、ND 禁改编、BY-SA 要求同许可证分享；无 API，手动补充。
- **排除进自动收集**：Mixkit（禁脚本批量下载）、Uppbeat（免费档每月 3 次下载）、Bensound（免费许可只覆盖免费观看的在线视频）、YouTube Audio Library（只能在 YouTube Studio 手动下载，无 API）。

## 落地建议

1. 收集器分三档优先级：用户上传（clean）→ Pixabay/Openverse/档案（clean/attribution）→ X/任意页面下载（unknown，默认不进干净库召回）。
2. 先做 Pixabay 一家通跑（图片+视频+音乐同一 key、同一套解析），再接 Openverse 图片；X 下载沿用已验证的 FxTwitter 路子，默认记 `risk=unknown`。
3. 成本：图库与档案 API 全免费；唯一花钱的是 Brave Search API（月额度 $5 抵约 1,000 次），低频场景现有 `browser.search` 已能覆盖。

## 来源

- Pexels 新 key 暂停：https://help.pexels.com/hc/en-us/articles/900004904026-How-do-I-get-an-API-key
- Pixabay API 文档要点：https://react.codeguides.io/images-icons/pixabay-api/ 、https://agentgid.com/assets/pixabay/
- Openverse API：https://agentapilist.com/agent-tools/openverse-api/
- Pixabay 非官方音乐 API：https://github.com/kawsarlog/pixabay-music-api
- Incompetech CC BY 4.0 许可与署名格式：https://tryslicemedia.com/podcast-tools/incompetech
- FMA 商用许可规则：https://thewavevideomarketing.com/blog/free-music-archive-license-commercial-use-official
- Prelinger 权利逐项核对：https://www.bottlerocketcontent.com/claude-internet-archive-b-roll-music-rights/
- Brave Search API 定价：https://www.stork.ai/en/brave-search-api

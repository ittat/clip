# 阶段 7 规划：方向 B 档 B —— FFmpeg 合成预览 + 出 mp4

> 依据：设计文档 v0.2.1（`docs/design.md`）§1 第一性原理、§10 人类界面、
> §14 技术选型（预览/导出共用合成器，MVP 用 FFmpeg 滤镜图；解码/编码 FFmpeg）、
> §15.3 MVP 不做；阶段 7 档 A 规划（`docs/stage7-plan.md`）。
> 顺序已定（2026-11-29 用户点选）：A → C → B；档 A 已合 main（PR #23，619e929c）。
> 档位已定（2026-12-05 用户点选）：档 B 按推荐口径写任务书——
> 输出跟源片走 720×1280/25fps/H.264+AAC、不放大；整片一次合成，
> 预览与导出共用同一产物；手动触发，带进度与取消。

## 现状（2026-12-05 核实）

- 档 A 已落地：浏览器按时间线播原片（`GET /media/` Range 出口 + 墙钟同步 +
  `<video>` 段切换 + 静帧/黑场 + 音乐第二路），517 测试全过、黄金 19/19，
  已部署 second、用户真机验收通过，PR #23 已合 main。
- 导出只出 OTIO：CLI `clip export` 默认写 `<工程>/build/export.otio`，
  Web `GET /api/export` 同步返 OTIO 字节流；两者都在编译成功后、写盘前
  过同一个 D27 占位 gate（阻塞返 409 / 退出 1，`--exclude-unresolved` 放行），
  署名清单 D116 写 `build/attribution.txt`。clip 自己还播不了成片。
- 渲染输入已齐：编译产出 `timeline.json`，轨道 A1 旁白 / A2 音乐 / V1 视频；
  片段字段 `id` / `origin` / `rec_in` / `rec_out` / `speed_ppm` / `src` /
  `src_in` / `src_out`，时间单位是 flicks（`FLICKS_PER_SECOND = 705600000`，
  1cs = 7,056,000 flicks）；`speed_ppm` 是求解器给的变速（1,000,000 = 1.0x）；
  `src` 是工程相对路径（如 `media/m1.wav`、`gen/n_S1.1.wav`）。
- 响度口径已齐：D96 目标 `LOUDNESS_TARGET_LUFS = -16.0`、削波上限 +1.0 dBTP；
  音乐 execute 时已算 `suggested_level_db`，存在锁记录 check 里
  （`crates/core-collab/src/generate.rs`，`LockCheck`）；旁白无每段响度，
  `/api/project` 也不给（档 A 已确认，不编造）。
- ffmpeg 口径已齐：ingest 已用 `std::process::Command` 直接调 ffmpeg/ffprobe
  （`crates/clip/src/ingest/segments.rs`）；second 上 ffmpeg **6.1.1**，
  libx264、libx265、AAC、libmp3lame、libopus 编码器全有，loudnorm、atempo、
  amix、fps、scale 滤镜全有（2026-12-05 核实），4 核 / 24G，CPU 编码跑得动；
  本机与 second 均无 GPU，档 B 不碰 GPU。
- A7 样片现状：`~/workspace/clip-acceptance/a7-news/`，6 段、总长 1496cs（14.96s），
  轨道 A1/V1/V2，**无 A2 音乐轨**（档 A 已确认）；音乐混音另找有 A2 的工程验
  （沿用档 A 的做法：min_explainer 夹具拼的音乐工程）。

## 范围

做：
- **B-B1 渲染核心**：读编译出的 `timeline.json`，一次 ffmpeg 调用、
  一个 `filter_complex` 滤镜图拼整片（见下“滤镜图”一节），写
  `<工程>/build/export.mp4`。滤镜图构建是纯函数（输入 timeline JSON，
  输出滤镜图字符串 + 输入文件表），可单测。
- **B-B2 CLI**：`clip export --mp4`，在现有 export 命令上加 flag；
  先过 D27 gate（阻塞退出 1，与 OTIO 同口径；`--exclude-unresolved` 同款放行）；
  渲染进度打 stderr；Ctrl-C 取消时杀 ffmpeg、删半成品（不留半成品文件）。
- **B-B3 Web 异步渲染**：`POST /api/render`（202 + job id，异步跑）；
  `GET /api/render/<id>` 查状态（queued/running/done/failed + 进度 % + 错误信息）；
  完成时 `GET /api/render/<id>/file` 下载 `build/export.mp4`（只认这一个固定文件，
  不接受路径参数，防穿越）；同样先过 D27 gate（阻塞 409，与 `/api/export` 同口径）。
  同一工程同时只跑一个渲染，第二个请求返 409 busy。
- **B-B4 前端成片预览**：预览区加“成片”切换，播 `build/export.mp4`
  （复用档 A 的 `<video>` 直接播整片，不再按段切换）；未渲染时按钮置灰并提示
  “先点合成预览”；渲染完成后自动切到成片；进度条 + 取消按钮；
  移动端 ≤640px 同档 A 口径（预览区保留在脚本视图上方）。
- **B-B5 部署与验收**：second 现有 `clip web` 服务重启即生效，不动 Pica 容器与
  80/443，不动 third；A7 验收 + 音乐工程另验 + 用户真机看一遍成片。

不做（延后）：
- 档 C：wgpu 自研合成器、Tauri 桌面壳、16ms 拖动预演（现有机器无 GPU）。
- 调色、特效、多机位、混音台：设计 §15.3「MVP 不做」。
- 关键帧：模型里没有任何关键帧数据，需先改模型层、另起设计。
- 视频变速：求解器只变速旁白音频，视频永远按原速播。
- 原声混入：视频原声默认不混（与档 A 决策 3 一致）；原声开关留给以后。
- 流式/边合成边播：整片合成完再播，不另搭流式管线。
- 自动触发：每次改动自动后台合成不做，手动点才合成。
- 输出规格选项：固定 720×1280/25fps/H.264+AAC 一档，以后再加。

## 滤镜图（B-B1 的做法，写死在任务书里）

- 输入路径用工程绝对路径（不依赖 ffmpeg 子进程的 cwd）；`src` 是工程相对路径，
  渲染时拼成绝对路径；输出写 `<工程>/build/export.mp4`，与 `export.otio` 并列。
- 视频段：`trim(src_in..src_out)` → `fps=25` → `scale=720:1280:
  force_original_aspect_ratio=decrease` → `pad=720:1280:(ow-iw)/2:(oh-ih)/2:black`
  → `setsar=1`；段间走 concat 滤镜拼成一路。源片不是 720×1280 时等比缩放 +
  黑边补齐，不裁剪、不拉伸（裁剪会丢画面信息，拉伸会变形；黑边是最诚实的做法）。
- 图片段：单帧 `loop`，时长 = rec 长度，静音（D92 Still 语义，`src_in` 恒 0、
  `src_len=rec_len`）。
- 无画面时段：时间线里视频轨空缺处（纯旁白间隙）用 `color=black` 静帧补，
  时长 = 空缺长度。**占位槽位不进渲染**：占位不在时间线里（D27 口径），
  渲染只认编译出的 `timeline.json`。
- 旁白段：`atrim` + `atempo(speed_ppm/1_000_000)`，按 `rec_in` 对齐到时间轴；
  `speed_ppm` 换算后超出 [0.92, 1.08] 时渲染失败并报错（求解器承诺 ±8%，
  超出是错误不是近似，静默接受等于掩盖错误）。
- 音乐段：先按锁记录的 `suggested_level_db` 做 `volume`（找不到锁记录时
  增益按 0 dB + warning，不编造），再与旁白 `amix(normalize=0)`；
  不自动压限，音量归一交给最后一步。
- 终混：`loudnorm` 单遍，I=-16.0 LUFS、TP 上限 +1.0 dBTP（D96 同一把尺子，
  不另发明数值）。单遍不双遍：双遍要先量后渲、时间翻倍、中间产物多；
  可预测比最优重要。
- 编码：libx264（preset veryfast、crf 23）+ aac（128k），yuv420p，
  `+faststart`（浏览器播得动）；参数固定写死，调参另起任务。
  ffmpeg 不可用时报错退出 2（与编译失败同码：环境/输入问题），不写半成品。
- 进度：ffmpeg `-progress` 输出 `out_time_ms` / 总时长算百分比；
  CLI 打 stderr，Web 写 job 状态。取消：杀 ffmpeg 进程、删半成品输出。

## 决策表

| # | 决策 | 状态 | 说明（第一性原理出处） |
|---|---|---|---|
| 1 | 方向 B 做哪档 | ✅ 已定：档 B，FFmpeg 合成预览 + 出 mp4 | 2026-12-05 用户点选；档 C 另议 |
| 2 | 输出规格固定 720×1280/25fps/H.264+AAC | ✅ 已定：跟源片走，不放大 | 原则⑦可预测比最优重要：固定一档，不猜；原则②意义稀疏：A7 源片 720p，硬放大到 1080 不增加信息 |
| 3 | 预览与导出共用同一产物 `build/export.mp4` | ✅ 已定 | 设计 §14 原话；原则⑤每条事实只有一个主人：成片只有一个文件，不另建预览副本 |
| 4 | 整片一次合成，不流式 | ✅ 已定 | 原则⑦：一次合成、一个结果；流式要另搭管线、状态翻倍 |
| 5 | 手动触发 + 进度 + 取消 | ✅ 已定 | 原则⑧人的注意力贵：耗时活要看得见进度、随时能停；自动触发会在用户改动时反复烧 CPU |
| 6 | 旁白 atempo 按 `speed_ppm`，超 ±8% 报错 | ✅ 已定 | 原则⑦：求解器承诺 ±8%，超出是错误不是近似 |
| 7 | 音乐先按 `suggested_level_db` 再 amix，最后 loudnorm -16 | ✅ 已定 | 原则⑤：增益数以锁记录为准，不另发明；D96 同一把尺子 |
| 8 | 原声不混入 | ✅ 已定 | 沿用档 A 决策 3（原则②⑥⑧：旁白是主轴） |
| 9 | 占位不进渲染，无画面时段黑场 | ✅ 已定 | D27 口径类推：占位不在时间线里；黑场是最诚实的“无画面” |
| 10 | 失败/取消不留半成品 | ✅ 已定 | 原则⑤：半成品文件不是事实，留着只会误导 |
| 11 | 同一工程同时只跑一个渲染 | ✅ 已定 | 原则⑦：Web 层单任务队列，第二个请求 409 busy；CLI 连续调用以后一次为准 |
| 12 | 验收样片 | ✅ 已定：A7 开罗环城路大火（14.96s）+ 有 A2 的音乐工程另验 | 沿用档 A 的做法 |
| 13 | 分支名 | 建议：`stage7-render-b` | 沿用阶段 4/5/6/7 档 A 惯例；等用户点选开工时确认 |

## 里程碑

- **B-B1 渲染核心**：新模块（滤镜图构建纯函数 + ffmpeg 调用 + 进度解析），
  测试：滤镜图生成单测（A7 时间线拼 graph 断言段数/顺序/时长）、
  失败路径单测（超 ±8% 报错、缺 ffmpeg 报错、缺源文件报错）。
- **B-B2 CLI**：`clip export --mp4` + gate + 进度 + 取消。
- **B-B3 Web**：`POST /api/render` + 状态查询 + 文件下载 + 单任务队列 + gate。
- **B-B4 前端**：预览区“成片”切换 + 进度条 + 取消 + 未渲染提示。
- **B-B5 部署验收**：second 验收 + 用户真机看成片。
- 顺序：B-B1 → B-B2 → B-B3 → B-B4 → B-B5；每步本地验证 → 助手独立重验 →
  部署 second 验收 → 用户真机验收 → 推分支开 PR → CI → 用户确认合 main。
  （沿用阶段 6 既定流程；子代理只在本地分支做、不推不合。）

## 验收（阶段级）

- A7 渲染出 `build/export.mp4`：时长 14.96s（与 timeline 总长一致，误差 < 1 帧
  = 40ms），720×1280、25fps、H.264 + AAC（ffprobe 核对流信息）；
  三段实拍依次出现、旁白三句对上位置、无画面间隙黑场静默。
- 音乐工程：音乐 + 旁白都听得到，音乐不压旁白（主观听感 + 响度回测）。
- 响度回测：用 loudnorm 再量一次渲染产物，记实测值写进验收报告；
  与 -16 的偏差不预设硬线（单遍归一的回差实现时实测，验收时写明）。
- CLI：`--mp4` 出产物；gate 阻塞时退出 1、不写半成品；Ctrl-C 取消后无半成品文件。
- Web：POST 返 202 + job id；状态轮询进度单调递增；完成可下载；
  第二个并发请求返 409；gate 阻塞返 409。
- 用户真机看一遍成片（沿用 A10 钉子口径：真机看完才算验收通过）。
- 517 个单元测试 + 19 个黄金用例保持全过（新增测试计入总数）；
  `cargo fmt --check`、`clippy --all-targets` 干净。
- 部署：second 现有 `clip web` 服务重启即生效，不动 Pica 容器与 80/443，不动 third。

## 待定

- 编码参数最终值：先写 preset veryfast / crf 23，实现时实测速度与体积后可调，
  调了记进展。
- 长片渲染耗时：A7（15 秒片）先量；超过 1 分钟的片子再看要不要加分段/代理，
  不先做。
- 渲染任务队列的落盘：Web 服务重启后未完成任务丢弃并报 failed，不续跑
  （原则⑦：重启不悄悄续跑旧任务）；实现时确认。
- 档 C（wgpu 自研合成器 + Tauri）任务书：等有 GPU 机器再议。

---

## 进展（2026-12-05，B-B1–B-B5 已实现并本机实测，未推分支、未开 PR、未部署 second）

### 已定参数（实现时确认，与正文一致的落点）

- 编码参数维持 preset veryfast / crf 23：A7 成片 4,124,912 字节（14.96 秒），
  本机渲染 12.3 秒墙钟（约 0.82 倍实时）；音乐工程 10.8 秒片 3.0 秒渲完、
  313,979 字节。长片（>1 分钟）是否分段/代理仍未定，等有长片再量。
- 渲染任务队列落盘已确认：内存任务表 + `build/render-status.json` 只记最新一条；
  重启后未完成任务记 failed、错误信息"服务重启，渲染未完成"，不续跑。
  已 live 实测（渲染中 kill -9 服务再重启，GET /api/render 返 failed）。
- 取消记 failed + 错误信息"已取消"，进度字段停在最后值（状态以 status 为准）。

### 与任务书口径的出入

1. **loudnorm TP +1.0 → 0**：任务书写的 TP 上限 +1.0 是 D96 入库实测拒绝线，
   但 ffmpeg `loudnorm` 滤镜的 TP 参数只接受 [-9, 0]，传 +1.0 直接报错
   （`Value 1.000000 for parameter 'TP' out of range [-9 - 0]`）。改用 TP=0
   （滤镜上限，真峰不超过 0 dBTP，比 +1.0 更严）。常量 `RENDER_LOUDNESS_TP_DB = 0.0`，
   注释已写明原因。实测：A7 产物真峰 -1.55 dBTP，音乐工程 -12.19 dBTP，均在上限内。
2. **视频源窗口与槽位不等长时末帧冻结补齐**：任务书只写 `trim(src_in..src_out)`，
   没说源窗口比槽位短怎么办；模型里视频 clip 确实可能带 `speed_ppm ≠ 1e6`
   （min_explainer V2 段 946970，源窗口 94.74cs、槽位 100cs）。处理：视频永远原速
   （不拉伸），源窗口比槽位长则截到槽位长、比槽位短则末帧冻结
   （`tpad=stop_mode=clone`）补齐。live 已验：冻结帧与源末帧 psnr 29.95 dB。
3. **Ctrl-C 的 `.part` 口径**：工作区禁 `unsafe`（`[workspace.lints.rust] unsafe_code
   = "forbid"`），接不了信号 handler，也不为这事新加依赖；CLI 与 ffmpeg 同属前台
   进程组，终端 Ctrl-C 会同时杀掉两者，CLI 收不到信号做清理。所以产物先写
   `.part` 暂存、成功才 rename——半成品永不落到 `export.mp4` 上；下次渲染开始时
   先清旧 `.part`。live 已验：组 SIGINT 后 CLI 与 ffmpeg 同死，无 export.mp4，
   `.part` 残留 1,105,433 字节；下次默认路径渲染清掉它，只剩 export.mp4。
   另：`--out` 改路径时默认路径下的旧 `.part` 也一起清（实现时发现的漏口，
   已修 + 补测试 `export_mp4_custom_out_clears_stale_default_part`）。
4. **GET /api/render 最新任务端点**：任务书只列了 POST /api/render、GET
   /api/render/<id>、GET /api/render/<id>/file；实现时补了 GET /api/render
   （内存最新任务，否则读状态文件，否则盘上有成片时报合成 done、任务 id "disk"），
   前端刷新按钮状态用它。
5. **`--mp4` 与 OTIO 二选一，署名清单跟走**：`clip export --mp4` 与默认 OTIO
   二选一（不两个都写）；`--out` 改路径时 mp4 与 `attribution.txt` 一起跟走
   （live 已验：`--out /tmp/.../custom.mp4` 写出 custom.mp4 与同目录 attribution.txt）。
6. **输出文案秒数**：原 `duration_cs / 100` 整数除法把 14.96 秒印成"14 秒"，
   已改为 `{}.{:02}` 整数拼（工作区禁浮点运算），现印"14.96 秒"。
7. **音频采样率未强制**：loudnorm 输出 96kHz 立体声（A7 产物 ffprobe 实测），
   任务书未定采样率，暂不强制 48kHz；合法 MP4，主流播放器可播，留待以后定。
   （2026-12-06 已修：loudnorm 后接 `aresample=48000` 强制回 48kHz，
   A7 副本真渲染 ffprobe 实测 sample_rate=48000。）

### 验证数字（本机实测，2026-12-05）

- A7 工程（副本，`/tmp/stage7b-live/a7-copy`）：`clip export --mp4` 退出 0，
  12.3 秒渲完；ffprobe：时长 14.960000 秒（误差 0）、720×1280、25fps、
  H.264 + AAC、4,124,912 字节；loudnorm 再量：-15.87 LUFS（目标 -16.0，差 0.13 LU）、
  真峰 -1.55 dBTP；逐段抽帧与源帧 psnr：高机位 40.34 dB、地面 29.43 dB、
  低机位 33.94 dB（内容与顺序都对）；音频分段音量：旁白段 -19.5/-18.2 dB、
  间隙 -91.0 dB（数字静音，无串音）。
- 音乐工程（min_explainer 夹具拼，锁记录 M1 `suggested_level_db: -6`）：
  3.0 秒渲完；ffprobe：10.800000 秒、720×1280、25fps；loudnorm 再量：
  -16.05 LUFS（差 0.05 LU）、真峰 -12.19 dBTP；分段音量：纯旁白 -18.2 dB、
  纯音乐间隙 -24.9 dB、纯音乐尾 -25.1 dB；FFT（numpy）：混音窗 220Hz 音乐
  149.9 dB、880Hz 旁白 156.0 dB，音乐比旁白正好低 6.0 dB（锁记录 -6 dB 落地）；
  纯音乐间隙 220Hz 139.5 dB、880Hz 30.6 dB（旁白基本无声）。音乐听得到、不压旁白。
- CLI：gate 阻塞退出 1（无产物）；`--exclude-unresolved` 放行退出 0；
  源文件损坏退出 3（无产物、无暂存）；无 ffmpeg 退出 2；Ctrl-C 组 SIGINT 后
  无 export.mp4、`.part` 残留 1,105,433 字节（见上）。
- Web（本机 `clip web`，端口 8133/8134）：POST /api/render 返 202 + job id
  （如 r31828-1）；轮询 running（进度 100%）→ done；下载 200、video/mp4、
  4,124,912 字节、与盘上文件逐字节一致；并发第二个 POST 返 409 busy；
  取消后 failed + "已取消"、无产物无暂存；gate 阻塞返 409 export_blocked；
  重启残留记 failed（见上）；服务端页面含渲染条（renderBar/modeFilmBtn/
  renderBtn 等 19 处命中）。
- 全量：`cargo fmt --check`、`clippy --workspace --all-targets --locked -D warnings`
  干净；`cargo test --workspace --locked` 536 通过、0 失败（基线 517 + 新增 19：
  render 单测 8、web 渲染 5、CLI 渲染 6）；黄金 19/19；前端 JS 抽出后
  `node --check` 过（84,088 字节，1 个 script 块）。
- 两次渲染同一工程的 export.mp4 逐字节一致（4,124,912 字节），输出确定。

### 残留

- 前端只做了 `node --check` 与服务端 HTML 含渲染条的检查，未在真实浏览器里
  点过「合成预览」/「成片」切换；用户真机看一遍成片才算验收通过
  （沿用 A10 钉子口径）。
- 服务 kill -9 时后台 ffmpeg 成孤儿进程继续跑，写完 `.part` 才退出；
  下次渲染会清掉该 `.part`，但孤儿进程本身要人工杀（本次实测已手动杀）。
  （2026-12-06 已修：pid 文件机制——spawn 后写 `.pid`（pid + `.part`
  文件名两行），所有退出路径删 pid 文件；下次渲染开头先清理，Linux 上读
  `/proc/<pid>/cmdline` 确认含 `.part` 文件名才 kill，防 pid 复用误杀；
  非 Linux 或确认不了则放行删 pid 文件，孤儿写完 `.part` 自行退出、
  危害有界。禁 `unsafe` 用不了 prctl，故走 pid 文件。）
- 音频采样率 96kHz（见出入 7），未强制 48kHz。（2026-12-06 已修，
  loudnorm 后 `aresample=48000`，见出入 7。）
- 部署未做：second 验收由主代理另行安排；本机测试服务（8133/8134）已关。

## 进展（2026-12-05，second 部署验收通过，待用户真机验收）

- 已部署 second（`/opt/clip/repo` 替换 + `cargo build --locked` 47 秒 +
  两服务 `sudo systemctl restart`，均 active；min_explainer 夹具 md5 不变）。
- 四端点 200（8123/8124 的 `/` 与 `/api/project`）；A7 `/media/` 整包 200
  （4,263,321 字节）、Range 206、越界 416、穿越 404、缺失 404；
  页面含 previewVideo 与 renderBar；`/api/project` 轨道 A1/V1/V2、total 1496cs。
- A7 网页渲染：POST 202，约 6 秒 running → done，下载 200、4,135,525 字节、
  与盘上 `build/export.mp4` md5 一致；ffprobe 14.96 秒、720×1280、25fps、
  H.264 + AAC；loudnorm 再量 -15.88 LUFS、真峰 -1.55 dBTP。
  （字节数与本机渲染的 4,124,912 不同：两边 ffmpeg/x264 版本不同，
  时长/规格/响度一致即可，跨机器不要求逐字节一致。）
- 音乐 scratch 渲染（`/tmp/stage7-live/music-proj`，临时服务 8125，已杀）：
  POST 202、约 3 秒 done、下载 200、319,334 字节；11.07 秒——该 scratch 的
  timeline 是另一版 min_explainer（max rec_out 11.07s），时长与 timeline 一致，
  不是 bug；720×1280、25fps；loudnorm -15.93 LUFS、真峰 -2.47 dBTP；
  按该 timeline 的正确窗口量分段音量：纯旁白 -17.8 dB、混音 -18.7 dB、
  纯音乐间隙 -22.3 dB、纯音乐尾 -22.5 dB，音乐听得到、不压旁白。
  该 scratch 无 `generate.lock.json`（只有 tts.lock.json），音乐增益按任务书
  口径取 0 dB + warning，不编造；4.5 dB 的差距来自源文件自身电平。
- 验收时修了两个验收脚本自身的错（非产品问题）：`/media/` 路径须带工程相对
  全路径（`media/user_upload/...`，只写 `user_upload/...` 会 404）；
  second 的 music scratch 缺 `media/a.mp4`/`b.mp4`（tier A 只播 m1.wav，
  用不着视频文件），从本机夹具拷了两个测试视频才渲通。

## 进展（2026-12-05，用户真机验收通过）

- 用户真机看完 A7 成片，原话「测试没有问题」；档 B 阶段级验收完成，
  待推分支开 PR（分支建议名 `stage7-render-b`）。

## 进展（2026-12-05，PR #24 已合 main）

- 已推分支 `stage7-render-b`（提交 2f40f6e8，244 路径），开 PR #24；
  CI 两次 run、8 项全绿（含 Windows）；PR #24 已 squash 合 main
  （合并提交 1955a3dd，2026-12-05）。

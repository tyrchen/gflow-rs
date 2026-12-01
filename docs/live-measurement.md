# M0 实测指南

M0 的离线部分（协议编解码、提交安全分类、CDP 客户端、真实 Chrome 冒烟）已经通过测试。剩下的
退出标准只能用真实 Google 账号验证。下面每一步都标明了花费。

## 0. 安装

```bash
make install
```

如果访问 Google 需要代理，先在 `~/.config/gf/config.yaml` 写入 `proxy: http://127.0.0.1:7890`
（或临时用 `GF_CONFIG_PROXY=http://127.0.0.1:7890`）。Chrome 和 gf 的 HTTP 请求会走同一个代理；
不配置时两者都直连，Chrome 也不会使用系统代理。

## 1. 登录（不花费）

```bash
gf auth login
```

会打开一个独立的 Chrome 窗口（专用 profile，不影响日常 Chrome）。登录 Google，等 Flow 页面加载出来，
然后 **Cmd+Q 退出这个 Chrome**。gf 随后以 headless 方式重新打开，读取余额确认登录成功。

## 2. 只读命令（不花费）

```bash
gf credits
gf models
gf project list
gf credits      # 第二次应不再启动 Chrome（走 cookie 快照）
```

预期：`gf credits` 与 Flow 页面右上角的余额一致；`gf models` 列出 Omni 1.2 Flash、Veo 3.1 Lite 等，
并标出 2026-12-05 下线的模型。

## 3. headless 铸 token 通过率（只花图片日配额，5 张）

```bash
gf dev mint-probe --runs 5
```

M0 退出标准：**≥5/5 accepted**。如果出现 unusual-activity 拒绝，再跑一次带窗口的对照组：

```bash
gf dev mint-probe --runs 5 --headed
```

## 4. 原始模型目录（不花费）

```bash
gf dev catalog --out gf-catalog.json
```

用于分析 HTrJv 中按档位的费用字段，以便提交前精确估价。

## 5. 录制真实请求帧（按你在窗口里的操作花费）

```bash
gf dev capture --out gf-capture.jsonl
```

在弹出的 Chrome 里依次操作，结束后 Cmd+Q：

1. **图片，两张参考图**（只花图片配额）：上传两张图，用它们生成一张图。用来测量 `film` 关键帧需要的多参考图形态。
2. **Omni 1.2 Flash 的 i2v**（**花积分**，按 Flow 的报价约 4/6/8 积分）：选一张起始帧，分别在 720p 下生成 4s、6s、8s 各一次。用来补全 `macaron_cookie_i2v_*` 的 wire key 和时长字段。
3. 可选：一次 1080p 下载（0 积分）。

录制文件已自动脱敏（reCAPTCHA token、签名 URL 的签名、`f.sid` 都不会写入），不包含 cookie。

## 需要回传的内容

- `gf dev mint-probe` 的输出（headless，以及可能的 headed 对照组）；
- `gf-catalog.json`；
- `gf-capture.jsonl`。

拿到这些数据后，补全实测 wire key 目录，进入 M1/M2（视频生成、状态/等待/下载、1080p 放大、账本）。

## 实测结果（2026-12-01，macOS，Chrome 158，单账号）

| 项目 | 结果 |
|---|---|
| 登录、`credits`、`models`、`project list` | 通过；cookie 快照生效后 `credits` 约 0.7 s，不启动 Chrome |
| headless 铸 token（`gf dev mint-probe --runs 5`） | **5/5 accepted**，每次 16.5–18.5 s，0 次拒绝 |
| `ogiZ0b` 文生图（2 张，16:9） | 通过，1376×768，下载与保存通过 |
| `ogiZ0b` 单参考图 | 通过（参考图的显示名不被校验） |
| `ogiZ0b` 两张参考图 | Python 版推测的格式（一个 chip 段内放两个引用）被拒，gRPC 3；**改为每张参考图一个 chip 段后通过**，场景几何保持一致 |
| `maseQ` 上传（直连） | 通过，返回新 media id |
| 积分 | 前后都是 25050：图片不扣积分 |

### HTrJv 中的定价

每个 usage 条目的 slot 4 是 `[[档位, [[null, 积分]]], …]`（档位 1/2/3），slot 16 是时长。与 UI 报价一致：

| wire key | 积分 |
|---|---|
| `macaron_cookie_{t2v,i2v,r2v,extend}_{N}s`（Omni 1.2，720p） | 3 × N |
| `macaron_cookie_{…}_{N}s_360p` | 1 × N（11–15 s：12/14/16/18/20） |
| 11–15 s 的 Omni 1.2 key | 档位 1 不提供 |
| `veo_3_1_{t2v,i2v}_lite`（8 s） | 档位 1/2：10；档位 3：5 |
| `veo_3_1_upsampler_1080p` | 0 |

记录的目录在 `crates/gflow-wire/fixtures/htrjv-2026-12-01.json`。

### M1/M2 实测（2026-12-01，共花费 19 积分：25050 → 25031）

| 请求 | 结果 | 实扣 |
|---|---|---|
| Omni 1.2 i2v 360p 3 s，起始帧为项目内生成图（media id） | 通过，640×360、3.0 s、24 fps；画面忠实沿用关键帧 | 3 |
| Veo 3.1 Lite i2v 8 s，起始帧为本地 jpg（上传 + 按尺寸裁剪） | 通过 | 5（档位 3） |
| 1080p 放大（`p0UkFb`） | 通过，1920×1080 | 0 |
| Omni 1.2 t2v 360p 4 s（`--no-wait` → `video wait` → `video download`） | 通过，退出码 4 → 结算补记 | 4 |
| Omni 1.2 t2v 360p 3 s / 4 s，不带时长字段 | 通过，时长分别为 3.0 s / 4.0 s | 3 + 4 |

结论：

- **请求体不带时长字段**：时长由 wire key 决定。带时长字段时，3 s（t2v 和 i2v）都被 Flow 以 `INVALID_ARGUMENT` 拒绝；不带时，3 s 和 4 s 都按 key 的时长渲染。
- **定价档位 = `nzlxg[3]`**：本账号为 3；Veo Lite 实扣 5（档位 1/2 是 10），与目录一致。每次实扣都等于目录估价。
- **单个 `INVALID_ARGUMENT` 错误帧、且没有生成记录 = 未扣费**：三次被拒全部实测余额不变，因此归为 `Rejected`（退出码 14，`charged: no`），仍然不重发。
- 未测：Veo Lite 4/6 s（`veo_3_1_*_s_lite_{4,6}s`，只对档位 3 开放），默认按未实测拒绝发送，需要 `--allow-unmeasured`。

### M3 实测（2026-12-01，共花费 135 积分：25031 → 24896）

样片 `Night Shift`：6 个镜头、45 秒、16:9、Omni 1.2 720p，1 个人物、1 个场景（2 个机位）、1 个道具。

| 阶段 | 结果 |
|---|---|
| plate + 关键帧（11 次图片请求、17 张图） | 约 5 分钟；同一个人物、同一个餐馆、服装一致 |
| 3 张参考图的关键帧（人物 + 机位 + 道具） | 通过（s03、s05），据此把 Nano Banana 2.1 的实测参考图上限从 2 提到 3 |
| 试片 `--shots s01`（8 s） | 47 秒渲染完成，实扣 24 = 估价 |
| 其余 5 段，`--timeout 10` 故意中断 | 5 段已提交；s02 未完成，退出码 4，状态 `submitted` |
| 重跑 `--through cut` | 只等待 s02，**没有重发**（账本 5 个 pending 对 5 段）；剪辑 + QA 约 10 秒 |
| 成片 | 1280×720、24 fps、45.000 s；AAC；字幕为 `mov_text` 轨（本机 ffmpeg 无 libass） |
| 成片 QA | 6 项全部通过：avGap 0.000 s、audioStart +0 ms、−35.4 dB、motion p10 0.22、无黑边、首尾无黑帧 |
| 人工看联系表 | 无身份互换、无服装变化、无越轴、无凭空出现的物体；s04 有一帧车灯光晕（剧本里写的车灯） |

结论：

- **Flow 在接受请求时立即扣费**：连续 5 次提交前读到的余额依次正好少一个估价。原先在完成时用"提交前余额 − 完成后余额"结算，
  并发提交时会把后续提交也算进来；改为接受后立即读余额，按这个差值记实扣。
- 6 段片段提交是串行的（每段铸 token 约 15–20 秒），渲染在 Flow 端并行；6 段 720p 从第一次提交到全部完成约 2 分钟。

### M4 实测（2026-12-01）

- **照着 README 从零做一部样片**：新目录里依次 `film init` → `lint && plan` → `run` → `pick` → `--shots s01` 试片 → `--through cut`。3 个镜头、12 秒、360p，共 12 积分（24896 → 24884），等于报价；两段并发提交的片段在账本里各记 4（修复前会记成累加值）。成片 QA 6 项全过。
- **人工审片发现的问题**：s02 只有道具没有人物，但道具设定图"握在手里做比例参照"，那只手带着毛衣袖子进了画面，和人物的藏青外套矛盾。入门模板改为用台面做比例参照，并写进 `skills/gf-film`。
- **Linux**（`make test-linux`：Debian trixie、Chromium 156、ffmpeg 7.1、aarch64）：全部测试和真实 Chromium 冒烟测试通过；离线 `film cut` + `qa` 通过；用 cookie 快照直连的 `credits`、`models`、`film plan` 通过。Chromium 在 Docker 默认 seccomp 下无法建立沙箱（"No usable sandbox"），容器需 `--security-opt seccomp=unconfined`；gf 现在会把这种启动失败解释清楚。Linux 上铸 token 需要先在有图形界面的环境里 `gf auth login`，本次没有测。
- **中断**：`gf upload` 铸 token 期间按 Ctrl-C，退出码 130，headless Chrome 随之退出，无残留进程。
- **拒绝诊断**：Flow 不说明"unusual activity"拒绝的原因。gf 现在把每次带 token 的请求写进 `writes.jsonl`（结果、尝试序号、是否新开页面、页面加载和铸 token 的毫秒数、距上次铸 token 的秒数、浏览器已运行时长、headless/headed、Chrome 版本、是否走代理；不含 token、提示词和 cookie）。`gf dev writes` 汇总最近 24 小时的模式，最后一次拒绝时 gf 也会把当天的计数打到日志里。

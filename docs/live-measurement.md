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

记录的目录在 `crates/flow-wire/fixtures/htrjv-2026-12-01.json`。

### 仍未实测

- Omni 1.2 i2v 请求体里时长字段的位置。wire key 已从目录得到（`macaron_cookie_i2v_{N}s[_360p]`），但需要一次付费提交来确认请求体格式。最便宜的一次是 360p 3 s，3 积分，安排在 M2 实现 `video gen` 时做。
- 账号所在档位：价格表里档位 3 的 Veo Lite 只要 5 积分，需要确定账号属于哪个档位后才能精确估价（M2）。

# gf film

`gf film` 把一份 YAML 清单（`film.yaml`）变成一部成片：

```text
plates（图片，0 积分）→ keyframes（图片，0 积分）→ 闸门：人工挑选 → clips（i2v，计费）→ cut（ffmpeg）→ qa
```

写分镜的经验（一致性阶梯、机位、提示词禁忌、对白预算、QA 人工检查）见
[`skills/gf-film/SKILL.md`](../skills/gf-film/SKILL.md)。本文只讲工具本身。

## 命令

| 命令 | 作用 | 花费 |
|---|---|---|
| `gf film init [FILE]` | 写一份入门清单（默认 `film.yaml`） | 0 |
| `gf film lint [FILE]` | 校验清单：上限、提示词长度、风险词、对白语速、参考图数量、未实测的请求格式 | 0 |
| `gf film plan [FILE] [--prompts]` | 每个节点的状态、组装后的提示词、wire key 和精确积分（只读余额和模型目录） | 0 |
| `gf film run [FILE]` | 默认 `--through keys`：生成 plate 和关键帧候选，停在闸门，写 `review.html` | 图片配额 |
| `gf film pick SHOT N [FILE]` | 为镜头选定第 N 张候选（从 1 开始） | 0 |
| `gf film run --through clips --yes [--shots s01,s02] [--max-credits N]` | 为选定的关键帧生成片段 | **积分** |
| `gf film run --through cut --yes` | 片段 + 剪辑 + 成片 QA | **积分** |
| `gf film cut [FILE] [--force]` | 只重新剪辑（片段未变时跳过渲染） | 0 |
| `gf film status [FILE]` | 每个节点的状态 | 0 |
| `gf qa PATH` | 单个片段或成片的 QA 与 1 fps 联系表 | 0 |

`film run` 的其他参数：

| 参数 | 作用 |
|---|---|
| `--redo NODE` | 让节点重做：`cast:ID`、`set:ID`、`angle:SET/ANGLE`、`prop:ID`、`key:SHOT`、`clip:SHOT`。plate 和关键帧立即作废（免费）；`clip:` 会花钱，必须同时有 `--through clips --yes`，而且旧记录要等新的提交真正发出前才被替换 |
| `--shots s01,s02` | 只给这些镜头花钱（plate 和关键帧仍为所有镜头生成） |
| `--auto-pick` | 为没选的镜头选第 1 张候选 |
| `--max-credits N` | 本次运行的积分上限（默认配置里的 `maxCredits`） |
| `--timeout S` | 等片段渲染的秒数；超时退出码 4，重跑同一命令只会等待、不会重发 |
| `--allow-unmeasured` | 允许发送没实测过的请求格式 |
| `--headed` | 显示浏览器窗口（排查风控拒绝时用） |

## 管线

| 节点 | 怎么生成 | 参考图 |
|---|---|---|
| `cast:ID` | Nano Banana 2.1 文生图（9:16 全身像），或作者提供的 `image`（上传） | — |
| `set:ID` | 文生图（片子的画幅），或 `image` | — |
| `angle:SET/ANGLE` | 图生图，**以 set 的 anchor 为参考**（不允许各机位独立文生图） | anchor |
| `prop:ID` | 文生图（1:1），或 `image` | — |
| `key:SHOT` | 图生图，1–4 张候选 | 人物 → 场景（机位）→ 道具 |
| `clip:SHOT` | 以选定的关键帧做 i2v | 关键帧 |

所有提示词按固定顺序确定性组装：style → 场景与 geometry → 人物（wardrobe 原文）→ 道具 → action → camera →
对白 → avoid → frame lock。

## 增量与状态

产物和状态都在清单旁边的 `<清单文件名>.film/` 目录里（`film.yaml` → `film.film/`）。目录跟着清单文件走，不跟标题走，所以改标题不会丢掉状态；成片文件名取自标题（`cut/<标题>.mp4`）。

```text
film.film/
  state.json      每个节点：输入哈希 → 产物（media id、文件）
  plates/ keys/ clips/ cut/ qa/
  review.html     plate、候选（附 pick 命令）、片段、成片、QA 和联系表
```

每个节点的哈希包含组装后的提示词、模型参数、画幅，以及它所依赖节点的**产物**（media id）。所以：

- 只改一个镜头的 `action`，只重做这个镜头的关键帧和片段；
- 改了某个人物的 `sheet`，这个 plate 以及用到它的关键帧、片段都会变成 `stale`；
- 已完成且输入未变的片段**永远不会重新生成**。

`state.json` 每完成一个节点就原子写入一次（临时文件 fsync 后再 rename），中断后重跑会从断点继续。改变状态的命令（`run`、`pick`、`cut`）对工作目录加独占锁，同一部片子同时只能有一个命令在改；`status`、`plan` 只读，不受影响。

## 计费规则

- 计费阶段需要 `--yes`。先用 Flow 的模型目录按账号档位给所有待生成片段估价，总价超过 `--max-credits`（默认配置里的
  `maxCredits`）或余额就不提交。
- 每个片段**发送前**在 `state.json` 记为 `sending`，Flow 接受后立即记为 `submitted`（同时写账本）。
  - `submitted` 的片段只会被等待，永不重发；
  - `sending`（提交时进程中断）和 `indeterminate`（结果未知）的片段，下次运行会拒绝继续，提示先去 Flow 项目里核对，
    确认后用 `--redo clip:SHOT` 才会重发；
  - 明确未扣费的失败（风控拒绝、参数被拒、内容策略）会恢复原状态，可以安全重跑；
  - 有未决片段时，gf 先把已提交的片段收回来（等待、下载），再报错列出未决的镜头，不会因为一个镜头卡住其他已付费的片段；
  - 1080p 导出请求也记在状态里，中断后重跑只等待已发出的导出请求，不会重复请求。
- 运行中途出错时，`film run` 仍会报告本次已提交的片段和已扣的积分（`--json` 时在失败文档的 `report` 字段里）。
- 换了关键帧（`film pick`）而该镜头已有付费片段时，pick 会提示这个片段将在下一次花钱的运行中重做。
- 扣费记账：Flow 在**接受请求时**就扣积分，所以 gf 在接受后立刻读一次余额，用这次差值作为该片段的实扣。并发提交多个片段
  也能逐条对上。
- 片段提交之间有 0.5–1.5 秒的随机间隔；提交是串行的，渲染在 Flow 那边并行。

## 剪辑

- ffmpeg **concat 滤镜**（不用 concat demuxer），固定 `-r 24 -fps_mode cfr`，按最大片段的分辨率缩放并补边。
- 音频：片段原声（`audio.clipAudio`），可选旁白 `audio.voiceover`、配乐 `audio.music`（循环、`musicVolume`）。
  `duck: true` 时配乐以旁白为键做 `sidechaincompress`，最后 `amix` + `alimiter`。
- 配乐也可以交给 Lyria 作曲：`audio.score`（与 `audio.music` 二选一）。
  ```yaml
  output:
    hold: 2.8              # 最后一帧多停 2.8 秒，音乐继续（0–10）
  audio:
    score:
      model: lyria-3.5     # 默认值
      style: "epic guofeng orchestra: dizi, pipa, guzheng, war drums, gong"
      cues:                # 某个镜头起，音乐做什么；gf 用实测时间轴换成时间戳
        s01: "rising dizi swell over a taiko roll"
        s04: "drums stop dead, one plucked erhu note"
        s12: "huge gong hit, bright chord ringing out"
      take: 0              # 提示词不变时想换一版，就改这个数
  ```
  `gf film run --through cut --yes` 在剪辑前按 `cut/timeline.json` 写出带时间戳的提示词，调用 Lyria 3.5（Gemini API），把结果裁成成片长度（画面加停留）并淡出结尾，存为 `audio/score-<hash>.wav`；原曲 `*.lyria.mp3` 和提示词 `*.prompt.txt` 也留在旁边，方便手工再剪。内容哈希由模型、提示词和 `take` 决定：时间轴差一帧不会重新作曲，差一秒才会。
  - **计费**：Lyria 由 Gemini API key 所属的 Google Cloud 账号计费（约 0.08 美元一首，没有免费额度），不扣 Flow 积分；需要 `--yes`，账本里记一行 `lyria-3.5`（积分估价 0）。
  - **Key**：`GEMINI_API_KEY` 环境变量，否则读配置里的 `geminiApiKeyFile`，否则读 `~/.config/gemini/api-key`。文件必须是 0600，gf 不会打印、记录或写出 key。
  - Lyria 只是大致遵循时间戳；需要精确卡点时，用原曲手工剪好，改用 `audio.music`。
- 字幕：来自 `captions.file`（SRT），否则由各镜头的 `caption` 按镜头位置生成。ffmpeg 带 libass（`subtitles`
  滤镜）且 `captions.burn: true` 时烧进画面，否则作为 `mov_text` 字幕轨（并给出提示）。Homebrew 默认的 ffmpeg 不带
  libass。
- 片段和剪辑参数都没变时，`film cut` 不重新渲染，只重新做 QA。
- 每次剪辑都写出 `cut/timeline.json`：每个镜头在成片里的实测起点和时长。Flow 的 1080p 导出比原片少一帧（6 秒片段 143 帧），所以按名义时长排的旁白会每个镜头漂一帧；旁白和配乐要按这个文件对齐。
- 旁白比成片长时，`film cut` 会告警并给出被截掉的秒数（成片按画面长度结束，多出的旁白会被丢掉）。

## QA

`gf qa`（也会在 `--through cut` 后自动对成片运行）：

| 检查 | 通过条件 |
|---|---|
| `avGap` | 音视频流时长差 ≤ 0.1 s |
| `audioStart` | 音频起点相对视频在 −45 … +125 ms 之内 |
| `loudness` | 平均音量 > −40 dB（纯环境声的空镜会偏低，属于正常的 CHECK） |
| `motion` | 画面中心区域帧差的第 10 百分位 > 0.15（不是定格画面） |
| `bars` | 5 个采样帧里，上下或左右两侧没有纯黑边（`cropdetect` 曾漏掉 72 px 黑边） |
| `blackEdges` | 首尾没有黑帧 |

另外生成 1 fps 联系表（每行 6 格，第 k 格是第 k 秒；超过 2 分钟的文件均匀取 120 帧）。指标只能发现坏文件；尺度漂移、凭空出现的物体、身份互换、服装变化、
越轴只能靠人看联系表发现。

## 依赖

- Google Chrome（铸 token）。
- ffmpeg 与 ffprobe ≥ 5.0（`-fps_mode`）；不在 `PATH` 时在配置里设置 `ffmpegPath` / `ffprobePath`。

## 退出码

和其他命令一致（见 README）。film 相关的常见情况：

- 2：清单有 lint 错误、还有镜头没选关键帧、缺少 `--yes`，或者另一个命令正在处理这部片子。停在闸门（默认的 `--through keys`）是正常结束，退出码 0。
- 4：片段还在渲染，重跑同一命令即可。
- 12：超出 `--max-credits` 或余额。
- 13：某个片段的提交结果未知。先去 Flow 项目里核对，确认没生成再用 `--redo clip:SHOT --through clips --yes`。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/muser-logo-horizontal.png">
    <img alt="muser" src="assets/logo/muser-logo-horizontal-light.png" width="420">
  </picture>
</p>

# muser

[English](README.md) | 简体中文

**面向 AI 的无头（headless）编曲引擎。**

muser 用数据而不是鼠标来编曲。它不提供编辑器窗口，而是把一个确定性的音频引擎放在 **结构化工程格式 + CLI + MCP server** 后面：
AI agent 通过写、改一份工程 JSON 来表达音乐意图，引擎把它变成音频。

设计信条：**引擎负责确定性的"音频真相"，AI 负责"意图翻译"，接口层是两者的契约。**

底层音频由 [manguebyte](https://github.com/alessonqueirozdev-hub/manguebyte)（一个 Rust 音频框架）
提供，作为普通的 crates.io 依赖引入。

---

## 不会编程？直接让你的 AI agent 来用

不需要会编程。只要你用的 AI agent 能在你的电脑上执行命令（Claude Code、Codex、Cursor、Kiro、WorkBuddy……），用大白话告诉它就行。

**1. 安装**——对你的 agent 说：

> 用安装脚本帮我安装 GitHub 上的 muser（https://github.com/claw-works/muser），再读一下它的 SKILLS.md。

**2. 写音乐**——比如：

> 用 muser 帮我写一首脑洞大开的电子音乐，两分钟左右。渲染出来，打开让我听。

> 用 muser 写一首适合学习时听的轻柔 lo-fi 钢琴曲，90 BPM，鼓要轻，加一点黑胶底噪。

> 用 muser 写一段电影预告片配乐：开头是安静的弦乐，然后大鼓进来，最后一记巨响结束。

**3. 修改**——说出你听到的感受，agent 会去改工程：

> 鼓太响了，中间那段有点无聊——加一段 breakdown，结尾让主旋律再回来。

> 用 `muser view` 打开，我自己调一下各轨音量。

也可以让它现场演奏，你边听边说：

> 用 muser live 的电子模板现场演奏，自己往下发展 5 分钟，我听着随时告诉你怎么改。

**4. 带走**：

> 导出成 WAV 和 MIDI 文件。

**以后更新**：

> 把 muser 更新到最新版本。

muser 开源、完全免费。《电子羊》四部曲的每一首，都是 agent 这样用 muser 做出来的——[B 站观看](https://www.bilibili.com/video/BV1EB4w6uEFu/) · [YouTube](https://youtu.be/yqsVhDZyROQ)。

## 能做什么

- 多轨编曲：鼓组 + 合成器 + 贝斯，多 clip、多音符
- 100 多个内置音源：十来套鼓组、几十个合成器预设，以及吉他、贝斯、风琴、马林巴等打击旋律乐器、弦乐、管乐、合唱（全部由 manguebyte 实时合成，不依赖系统 MIDI 音源），每个都可用 `instrument_params` 调音色
- **音频音轨**：录音、采样、loop、音效直接放在音轨上（`"instrument": "audio"`）——WAV、AIFF、FLAC、Ogg Vorbis、Opus、MP3（macOS / Windows 上还有 AAC、ALAC），和其它音轨一样走效果器、总线、发送、侧链
- 内置 SFZ 采样器：`sfz:/path/to.sfz`（或相对 `MUSER_SFZ_PATH` 音色库目录的路径）直接加载 SFZ 音色库
- 效果器链，挂在轨级、总线或主总线：混响、延迟、压缩、三段压缩、合唱、EQ、限幅、相位、镶边、颤音、自动声像、立体声扩展、瞬态塑形、失真（带箱体模拟）、磁带饱和、降位降采样、环形调制、移频、元音滤波、颗粒延迟、声码器（由另一条轨调制）
- 混音路由：总线编组、发送到共用混响/延迟、总线套总线、压缩器侧链（底鼓压贝斯的泵感），自动延迟补偿
- 自动化：乐器参数、效果器参数、增益、声像、发送量随时间变化（时间点曲线 / LFO / 带种子的随机游走）
- 加载第三方 CLAP/VST3/LV2 插件：作为效果器(VST)或作为音源(VSTi)，扫描本机插件、按参数名 + 文字设置参数、参数自动化
- 试听：`muser audition` 按参数取值逐个渲染，报告响度、亮度、起音、余音，帮 AI 摸清陌生参数
- 混音报告：`muser mix-report` 渲染一遍整首，报告每条音轨、总线与主总线的响度（干声与推子后 LUFS、峰值、相对最响音轨的差），AI 据此平衡 `gain_db`，不用靠猜
- 插件画像：把插件使用经验（别名、预设、试听结论）存成可分享的数据文件；插件音色可存为状态文件
- 内置开源插件的画像与英文 skill：Surge XT / Surge XT Effects、Vital（波表合成器，可设波表与调制矩阵）、
  Airwindows Consolidated（约 470 个效果，按名称选择）、Plasma（失真）——装好插件即可按名称、别名、预设使用
- 流式渲染引擎：逐块走完整张路由图，离线渲染为 WAV 与边渲染边播放共用同一份代码、结果逐样本一致（各音轨乐器并行演奏）
- `muser view` 播放页：边渲染边播（开头一小段好了就能听），调音量/静音/独奏后从当前位置无缝换上新版本，可保存回工程，当前混音可下载为 WAV、MIDI 或 ABC；
  加 `--device` 直接用本机声卡出声，调音量/静音/独奏即时生效（远程经 SSH 端口转发时用默认的浏览器播放）
- `muser loop edit` 动机 / loop 编辑器：在卷帘里画动机（或对着麦克风哼一段，不用 AI 自动转成音符）、在步进网格里画鼓型，用 muser 的乐器试听，存到项目的 `loops/` 或分享到全局库——之后 agent 可以直接续写、扩写或使用这些片段（`muser loop show <名字> [--abc]`）
- `muser studio [工程]` 把给人用的几个页面合在一起：首页可以打开本地工程，顶上一排菜单在混音·录音（`muser view`）、live、歌词编辑、录字、歌手之间随时切换，切走的页面保持原样。
- `muser lyrics edit` 唱词编辑：卷帘上每个音符显示它唱的字，拖一拖就能改字怎么落在旋律上（位置、长短、音高、力度），内置歌声即点即听；`muser lyrics write` 在工程旁边留一份歌词文件。
- `muser voice record` 歌声录音：在本地网页里录自己的歌声音源，一个字一个字地唱（数拍、给参考音、每条当场检查、自动标注）；可以只录一首歌用到的字（`--for song.muser.json`），也可以录整张普通话音节表。录出来的目录用 `"instrument": "ysvocal:<目录>"` 唱。 把音源都放在一个文件夹里，设 `export MUSER_YSVOCAL_PATH=~/voices`：工程里只写名字就找得到，`"instrument": "ysvocal:me"`。
- `muser singer` 用你的声音练一个歌手：在 studio 的"歌手"页（`muser singer record`）照着歌词平着念，一拍一个字，不用会唱；每条录音当场检查、画出每个字在哪，再由 [muser-singer](https://github.com/claw-works/muser-singer) 练出一个小模型（笔记本上第一次约一小时，以后每首歌十来分钟）。工程里写 `"instrument": "yssinger:<名字>"` 就由它唱。试验性的。
- **muser 自己的波表合成器**（`yinse:synth/…`）：最多四个振荡器读波表，或者放你自己的录音（照音频放，或者拆成谐波重建成波表），齐奏、扭曲、调频 / 环形调制 / 同步，滤波器、包络、LFO、调制矩阵，最多四层、每层自己的效果器、公共效果器和发送，琶音器（也是步进音序器）——每件音色是一个小文件。六个大旋钮在每件音色上都是一个意思（`bright`、`attack`、`release`、`motion`、`width`、`space`）。AI 不用写文件就能做音色、改音色（`muser yinse new / show / set`），不用耳朵就能检查（`muser yinse check`）。
- **MUSER 乐器**（`muser yinse edit`，studio 的 Synth 页）：一个长得像乐器的页面——选任何一件音色（合成器、机架、鼓机、采样和物理建模的乐器、内置的），拧大旋钮，用电脑键盘、屏幕上的 88 个键或者 MIDI 键盘弹，带琶音器和演奏效果器；"高级"进到做音色的那一页（振荡器、滤波器、包络、LFO 在一屏里，图能拖、弹的时候跟着音动；调制、效果、琶音、层各一页；手画的波表）。
- **机架、鼓机、切片**：几台设备用线连起来当一件乐器弹，也能当效果器用（`yinse:rack/…`）；606、808、909 是合成的配方，每个鼓件有机器上的旋钮（`yinse:drum/…`）；一段录音照它的每一下切开、一个键一片（`muser yinse slice`）。**说唱**：片段的 `"rap"` 把词照节奏写出来，每个字的音高照它的声调走。
- `muser poly edit` 音色编辑器：在本地网页里设计 poly 合成器音色（振荡器、滤波器、包络、LFO、调制矩阵），改完即时试听，存进本机音色库；agent 用 `muser poly show <名字>` 把音色写进工程
- 给 agent 的简写音符：**ABC 记谱**写旋律（`"abc"`）、步进节奏（`"grid"`）、常见律动的 **loop 库**（`muser loop`）、每小节有变化会打过门的**生成式鼓手**——几行 JSON 代替一长串音符
- **人性化演奏（humanize）**：时间漂移、力度与时值变化、swing、整体提前/拖后，可写在音轨或 clip 上；种子留住喜欢的一遍，换种子再弹一遍
- **给 agent 的编曲层**：`sections` 定义段落（小节数 + 和弦进行），`form` 按名字排曲式（每一遍可移调 / 静音 / 换种子），各轨用 `parts` 写每个段落演奏什么；`chordal` 音型（`"1 . 5 . 8 . 5 3"`、`"c - - -"`）跟着和弦走、自动声部进行，`end` 换上过门，`transform` 做移调 / 逆行 / 倒影 / 伸缩 / 错位 / 每 N 遍 / 带种子的随机变奏。一首完整的歌约 40 行
- **`muser analyze`**：给听不到声音的 agent 的听感报告——按段落的密度、音区、和声节奏、重复度、避免音与小二度冲突，可选响度与明暗，加上能量曲线与"AI 味"检查（能量只升不降、编制不变、一个和弦循环、过门每 4 小节一次、全部对齐网格、副歌每遍一样），最后用一句句话给建议（"副歌没有起来""两条轨互相掩蔽"）
- **MIDI 导出**：`muser midi song.muser.json` 写出标准 MIDI 文件（每条乐器音轨一条 MIDI 轨，鼓组在通道 10），音符与 muser 演奏的完全一致——含 humanize、连奏、ABC / grid / 鼓手展开，延音踏板为 CC64——可在 DAW 或分析工具里打开
- **ABC 导出**：`muser abc song.muser.json` 把乐谱写成标准的多声部 ABC 2.1，给能读 ABC 的模型与记谱软件；`--yue2` 写成 [YuE2](https://github.com/multimodal-art-projection/YuE) 的原生谱面（Vocal / Ins 旋律加和弦记号），给它的 `full` / `melody` 模式。调号取 clip 里 ABC 写的或由音高估计，和弦记号由伴奏估计
- **听不到也能挑音色**：`muser sounds list` 列出本机所有音色（内置、`MUSER_SFZ_PATH` 里的 SFZ、乐器插件）；`muser sounds describe` 渲染探测音，写成文字卡片（亮度、起音、延音、余音、音域、力度反应、立体声宽度、音高），缓存在本机；`--keys` 给 loop 套件、鼓组做键位卡（哪些键有声、几小节一圈、多密）。SKILLS.md 教 agent 把听到的记进用户自己的 skill
- **插件音色与本机音色库**：`muser sounds presets` 列出插件自带的音色——VST3 `.vstpreset`、Surge XT 预设、Serum 2 预设和 Serum 2 FX 效果链（出厂和装好的第三方音色包都行，直接载入）、Kontakt 乐器（音色库 / 类别 / 标签）；只能在插件自己的界面里载入的，载入一次（人，或用 computer use 的 agent）存进 `~/.config/muser/sound-library`，之后按名字直接用（`sounds state` / `capture` / `save` / `identify`）
- **插件窗口（macOS、Windows）**：`muser plugin edit` 打开插件自己的界面，带声音；`muser view` 里点 🎛 打开音色抽屉——内置乐器与 SFZ（可搜索，点一下就换）、插件能直接用的音色，或在插件窗口里载入新音色，试听本轨，状态同步进工程。Kontakt 的 loop 套件跟着工程速度走，定速的 loop 任何速度都能用
- **逐音弯音**（`"bend"`：吉他推弦、滑进音、尾音下滑，各自占一个 MIDI 通道）与**效果器旁通**（`"bypass": true`，`muser view` 里点效果器切换）
- `muser play`：用声卡把工程放一遍就退出，配合"先听后写"的草稿流程
- 两种 AI 接口：**CLI**（shell 调用）和 **MCP server**（agent 直接工具调用）
- **现场演奏**（`muser live`）：agent 一段一段往后写，muser 在本机声卡上演奏、从不停下——没有新的一段时，最后一段循环。
  每一段有自己的长度和拍号，可以接进新轨、效果器和自动化，不断音（混响尾巴不断）；你在对话里指挥，页面上看正在放什么、排了什么，
  整场存成工程，能导出、接着编辑。模板在 `samples/live/`
- **自己录人声**：在 `muser view` 里跟着伴奏录一句或一段循环区间（预备拍、测延迟），每一遍都留着、随时换；剪刀剪开、拖动、方向键微调；
  工程的歌词在屏幕底部按卡拉 OK 逐字高亮。`muser takes --timing` 告诉 agent 哪一句早了、晚了
- **按歌词哼唱**：`choir.*` 的音符可以带音节（`"lyric"`，或 ABC 的 `w:` 行），人声唱音节里的元音
- **一处改调**：`"transpose": 3`（或 view 里的「变调 − / +」）整首移调，音符不改
- **段落各有拍号**（主歌 4/4、桥段 7/8……）与**跨段落不重置的循环**（`"align": "global"`，做 polymeter）
- **交给 DAW**：`muser export-daw` 一次写出 MIDI、24 位分轨、混音和导入说明（Live、Cubase、Logic、FL Studio 等）；
  只要分轨用 `render --stems`；`render -o song.mp3` 直接出 MP3；WAV 里带段落标记
- **给可视化的数据**：`muser export-data` 把音符、段落、自动化曲线、音量包络写成 JSON
- **一行安装与更新**（`scripts/install.sh`、`install.ps1`、`muser self-update`），**`muser migrate`** 把旧版本写的工程换算过来

## 快速上手

### 一行安装

macOS / Linux：

```bash
curl -fsSL https://raw.githubusercontent.com/claw-works/muser/main/scripts/install.sh | sh
```

Windows（PowerShell）：

```powershell
irm https://raw.githubusercontent.com/claw-works/muser/main/scripts/install.ps1 | iex
```

脚本下载适合这台机器的最新发行包，用 `SHA256SUMS.txt` 校验，装到 `~/.local/share/muser/<版本>`（Windows 是 `%LOCALAPPDATA%\muser\<版本>`），
并把 `muser`、`muser-mcp` 放进 `PATH`。给 agent 的文档在 `~/.local/share/muser/current/SKILLS.md`。以后用 `muser self-update` 更新
（`muser self-update --check` 只查不装）。没有 ALSA 的 Linux（服务器、Docker）自动装 headless 版。

### 下载即用（不需要装 Rust）

1. 从 [Releases](https://github.com/claw-works/muser/releases) 下载对应系统的压缩包：

   | 系统 | 文件 |
   |---|---|
   | macOS，Apple 芯片（M1–M4） | `muser-<版本>-aarch64-apple-darwin.tar.gz` |
   | macOS，Intel | `muser-<版本>-x86_64-apple-darwin.tar.gz` |
   | Windows | `muser-<版本>-x86_64-pc-windows-msvc.zip` |
   | Linux 桌面 | `muser-<版本>-x86_64-unknown-linux-gnu.tar.gz`（需要 `libasound2`，桌面系统都有） |
   | Linux 服务器 / Docker | `muser-<版本>-x86_64-unknown-linux-gnu-headless.tar.gz`（不带声卡播放） |
   | Linux arm64 桌面（如树莓派 4/5 的 64 位系统） | `muser-<版本>-aarch64-unknown-linux-gnu.tar.gz`（需要 `libasound2`） |
   | Linux arm64 服务器 / Docker（如 AWS Graviton） | `muser-<版本>-aarch64-unknown-linux-gnu-headless.tar.gz`（不带声卡播放） |

   Linux 版需要 glibc 2.28 及以上（Amazon Linux 2023、RHEL / Rocky 8+、Debian 10+、Ubuntu 18.10+）。

2. 解压，在解压出来的目录里打开终端。目录里有 `muser`（CLI）、`muser-mcp`（MCP server）、
   给 AI agent 的文档（`SKILLS.md`、`skills/`、`TOOLS.md`）和示范工程（`samples/`）。

   macOS / Linux：

   ```bash
   tar xzf muser-<版本>-aarch64-apple-darwin.tar.gz
   cd muser-<版本>-aarch64-apple-darwin
   # 仅 macOS：程序没有签名，先去掉下载隔离标记
   xattr -dr com.apple.quarantine .
   ```

   Windows（PowerShell）：

   ```powershell
   Expand-Archive muser-<版本>-x86_64-pc-windows-msvc.zip -DestinationPath .
   cd muser-<版本>-x86_64-pc-windows-msvc
   ```

   如果 Windows SmartScreen 提示"未知发布者"，点"更多信息"→"仍要运行"。

3. 试听一首示范曲。播放页会在浏览器里打开，声音从这台电脑的声卡出：

   ```bash
   ./muser view samples/songs/dnb-liquid-skyline.muser.json --open --device
   ```

   Windows 上把 `./muser` 换成 `.\muser.exe`。在终端里按 Ctrl+C 退出。
   去掉 `--device` 则在浏览器里播放（比如 muser 跑在远程机器上时）。

4. 渲染成 WAV 文件：

   ```bash
   ./muser render samples/songs/dnb-liquid-skyline.muser.json -o dnb.wav
   ```

5. 让 AI agent 来作曲：在 agent（Claude Code、Codex 等）里打开解压出来的目录，让它先读 `SKILLS.md`，
   再描述你想要的音乐。agent 会写出工程 JSON 并用 `./muser` 渲染；
   用 `./muser view <工程文件> --open --device` 试听结果。
   支持 MCP 的 agent 也可以改用 `muser-mcp`（见[下文](#以-mcp-server-运行给-agent-用)）。

想在任意目录直接运行 `muser`，把解压出来的目录加入 `PATH`。

### 从源码构建（开发者）

#### 1. 克隆

```bash
git clone https://github.com/claw-works/muser.git
cd muser
```

manguebyte 来自 crates.io，第一次构建时 Cargo 会自动下载。

#### 2. 构建

需要 Rust 1.89+（edition 2024；最新的依赖需要它）。

```bash
cargo build --release
```

Linux 上声卡播放（`muser view --device`，默认启用）需要 ALSA 开发包：`sudo apt install libasound2-dev`；
不需要时见[构建特性](#构建特性)，可以构建不带它的版本。

构建产物在 `target/release/muser`（CLI）和 `target/release/muser-mcp`（MCP server）。
下文命令里的 `muser` 即指该二进制——把 `target/release` 加入 `PATH`，或用全路径调用。

### 用 CLI 编曲

```bash
# 生成一个示例工程 JSON
muser new -o song.muser.json

# 校验
muser validate song.muser.json

# 渲染为 WAV
muser render song.muser.json -o song.wav

# 查看可用乐器与效果器（加名称看详情，加 --json 给 AI 解析）
muser instruments
muser instruments guitar.nylon
muser effects
muser effects reverb

# 查看信号流（总线、发送、侧链）
muser routing song.muser.json

# 各音轨/总线/主总线的响度，用来平衡 gain_db
muser mix-report song.muser.json

# 给人听：本地播放页（时间线、音量/静音/独奏，改动由引擎重新渲染，可保存回工程；AI 改了工程页面自动刷新）
muser view song.muser.json --open      # http://127.0.0.1:8737/
# 在本机听：声音直接从这台机器的声卡出，推子/静音/独奏即时生效，页面只做遥控
muser view song.muser.json --open --device

# 快速试听：用声卡放一遍就退出（--seed N 让 humanize / 鼓手换一遍）
muser play song.muser.json

# 听感报告：密度、音区、和弦、重复、冲突与建议（--audio 加响度与明暗）
muser analyze song.muser.json --audio

# 音频文件：格式与时长（按速度换算成拍），写音频 clip 用
muser audio vocal.wav --tempo 92

# 导出：MIDI 给 DAW，ABC 给模型与记谱软件（--yue2 是 YuE2 的谱面格式）
muser midi song.muser.json -o song.mid
muser abc song.muser.json -o song.abc
muser abc song.muser.json --yue2 --vocal lead --sections verse:8,chorus:8 -o score.abc

# 律动库：列出、试听、取出写进工程的 clip
muser loop list --style dnb
muser loop play dnb_two_step
muser loop show dnb_two_step --repeat 8

# 动机 / loop 编辑器（本地网页）：画、试听、存到项目或分享到全局
muser loop edit --project song.muser.json --open
muser loop show hook --abc
muser loop hum hum.wav --tempo 96 --name hook     # 哼唱 / 口哨录音转成旋律 loop

# 自己的歌声：照着清单录（本地网页），录出来的目录就是音源
muser voice record ~/voices/me --for song.muser.json --open    # 只录这首歌唱到的字
muser voice label ~/voices/phone-takes                         # 别处录好的 <字>.wav

# poly 合成器音色编辑器（本地网页）与本机音色库
muser poly edit --open
muser poly show my_reese          # 写进音轨的 JSON，完整音色内嵌

# 交给别的软件：给 DAW 的文件夹（MIDI、分轨、混音、IMPORT.md）、只要分轨、MP3、给可视化的数据
muser export-daw song.muser.json -o song-daw
muser render song.muser.json --stems stems/
muser render song.muser.json -o song.mp3
muser export-data song.muser.json -o song.json --fps 30

# 录好的人声：列出每一遍、对照引导旋律检查节奏、剪开 / 微调片段
muser takes song.muser.json --timing
muser clip split song.muser.json --track vocal --at 32
muser clip move song.muser.json --track vocal --clip 3 --by-ms -40

# 升级：更新 muser、换算旧工程
muser self-update
muser migrate old.muser.json --from 0.3.0 --write
```

> 开发期也可用 `cargo run -p muser-cli -- <子命令>` 免安装直接跑。

### 以 MCP server 运行（给 agent 用）

```bash
muser-mcp          # stdio MCP server（提供哪些 tools 见 tools/list）
```

在 MCP 客户端（如 Claude Desktop）中把该可执行文件注册为一个 stdio server，
agent 即可通过 `create_project / add_track / add_clip / add_notes / render` 等工具编曲。

## 外部音色与插件（可选）

内置音源不需要下载任何东西（`samples/songs/dnb-liquid-skyline` 等大部分示范只用内置音源）。
下面这些免费 / 开源的音色库和插件是可选的：`skills/` 与部分 `samples/` 用到它们，装好后按名称、别名、预设就能用。

### SFZ 采样音色库

| 音色库 | 内容 | 许可 | 下载 | 用到它的示范 |
|---|---|---|---|---|
| Salamander Grand Piano（freepats） | 三角钢琴，多力度层、琴弦共鸣 | CC-BY 3.0 | [freepats.zenvoid.org](https://freepats.zenvoid.org/Piano/acoustic-grand-piano.html)（SFZ+FLAC 版） | `songs/bach-prelude-c` |
| PianoFB（freepats） | 立式钢琴 | GPL-3.0 + 例外 | [freepats.zenvoid.org](https://freepats.zenvoid.org/Piano/acoustic-grand-piano.html) | `instruments/sfz-piano` |
| Sonatina Symphonic Orchestra 4.0 | 管弦乐：各声部的 Legato / Marcato / Sustain / Staccato / Pizzicato 等奏法 | CC Sampling Plus 1.0 | [github.com/peastman/sso](https://github.com/peastman/sso)（Releases 里的 v4.0 zip） | `songs/ode-to-joy-orchestra` |
| Black And Blue Basses（Karoryfer） | 电贝斯，多种奏法（键位切换）与控制器开关 | CC0 | [github.com/sfzinstruments/karoryfer.black-and-blue-basses](https://github.com/sfzinstruments/karoryfer.black-and-blue-basses) | `instruments/sfz-bass-black-and-blue` |
| VSCO 2 Community Edition | 管弦乐（较小，起音偏慢） | CC0 | [versilian-studios.com](https://versilian-studios.com/vsco-community/) | — |

更多免费 SFZ：[sfzinstruments.github.io](https://sfzinstruments.github.io/)。工程里写 `"instrument": "sfz:<.sfz 文件路径>"`；
示范工程用的是相对音色库的路径（如 `sfz:SalamanderGrandPiano-SFZ+FLAC-V3+20200602/...`）：
把音色库解压到同一个目录，设 `export MUSER_SFZ_PATH=~/Music/SFZ`（多个目录用 `:` 分隔，Windows 用 `;`）即可，
muser 会在这些目录及其两层以内的子目录里查找；也可以直接写绝对路径。
SFZ 的控制器与奏法用 `instrument_params` 的 `cc` / `keyswitch` 设置（见 [skills/instruments/sfz.md](skills/instruments/sfz.md)）。

### 插件

| 插件 | 类型 | 许可 | 下载 | muser 内置画像 / skill |
|---|---|---|---|---|
| Surge XT（含 Surge XT Effects） | 混合合成器 + 效果器合集 | GPL-3.0 | [surge-synthesizer.github.io](https://surge-synthesizer.github.io/) | [surge-xt](skills/plugins/surge-xt.md)、[surge-xt-effects](skills/plugins/surge-xt-effects.md) |
| Vital | 波表合成器 | 免费（源码 GPL-3.0） | [vital.audio](https://vital.audio/)（免费版需注册） | [vital](skills/plugins/vital.md) |
| Airwindows Consolidated | 约 470 个 Airwindows 效果合一（请用 CLAP 版） | MIT | [airwindows.com/consolidated](https://www.airwindows.com/consolidated/) 或 [github.com/baconpaul/airwin2rack](https://github.com/baconpaul/airwin2rack) | [airwindows-consolidated](skills/plugins/airwindows-consolidated.md) |
| Plasma（Dimethoxy） | 双级失真 | AGPL-3.0 | [github.com/Dimethoxy/Plasma](https://github.com/Dimethoxy/Plasma) | [plasma](skills/plugins/plasma.md) |

装好后运行 `muser plugin scan` 确认 muser 能找到它们（CLAP / VST3 / LV2 的系统与用户目录都会扫描），
插件示范在 `samples/plugins/`，用法见 [skills/plugins.md](skills/plugins.md)。

## 工程文件格式（给 AI 的契约）

时间单位是**拍 (beats)**：`1.0` = 四分音符，与 tempo 解耦。最小示例：

```json
{
  "tempo": 90.0,
  "tracks": [
    {
      "instrument": "drums.lofi",
      "clips": [
        { "start": 0.0, "length": 4.0, "notes": [
          { "pitch": 36, "start": 0.0, "length": 0.25 },
          { "pitch": 38, "start": 1.0, "length": 0.25 }
        ]}
      ]
    }
  ]
}
```

鼓组音高用 GM 鼓键（36=底鼓, 38=军鼓, 42=闭镲）；旋律乐器用音阶音高（60=中央C）。

不用一个个列音符：clip 可以用简写，渲染时展开；再加 `humanize` 让它像人在弹：

```json
{ "instrument": "poly.wurly", "humanize": { "timing_ms": 8, "drift": 0.6, "velocity": 0.07 },
  "clips": [{ "start": 0, "length": 8, "abc": "L:1/8\nK:Am\nA2 cB e2 dc | B4 z4 |" }] },
{ "instrument": "drums.lofi",
  "clips": [{ "start": 0, "length": 16, "drummer": { "loop": "lofi", "complexity": 0.5 } },
            { "start": 16, "length": 4, "grid": { "kick": "x.....x...x.....", "snare": "....x.......x...", "hat": "x.o.x.o.x.o.x.oo" } }] }
```

`abc` 是 ABC 记谱、`grid` 是步进节奏、`drummer` 是以 loop 为底的生成式鼓手，写法见 [skills/notation.md](skills/notation.md)、[skills/humanize.md](skills/humanize.md)。

音频文件放在 `audio` 音轨上：`file` 相对工程文件所在目录，`offset` 与淡入淡出单位是秒，按原速播放（不拉伸）。`muser audio vocal.wav --tempo 92` 给出它有多少拍：

```json
{ "name": "vocal", "instrument": "audio", "clips": [{ "start": 8, "length": 16, "audio": { "file": "vocal.wav", "offset": 1.5, "fade_out": 0.5 } }] }
```

见 [skills/audio.md](skills/audio.md)。

写整首用编曲层更省事——段落、曲式、和弦、跟着和弦走的声部：

```json
"sections": { "verse": { "bars": 8, "chords": "Am7 Fmaj7 C G" }, "chorus": { "bars": 8, "chords": "F G | Em Am" } },
"form": ["verse", "chorus", "verse", { "section": "chorus", "transpose": 2 }],
"tracks": [{ "name": "bass", "instrument": "bass.finger", "parts": {
    "verse": { "chordal": "1 . . 1 . 5 8 .", "octave": 2 }, "chorus": { "chordal": "1 1 5 5 8 8 5 5", "octave": 2 } } }]
```

见 [skills/arrange.md](skills/arrange.md) 与 [samples/arrange/night-drive](samples/arrange/night-drive.muser.json)。

## 构建特性

下面两个都默认启用，所有发行版都带：

- `host`：插件宿主（第三方 CLAP/VST3/LV2 乐器与效果器）
- `device`：声卡播放（`muser view --device`；Linux 上构建需要 `libasound2-dev`）

`cargo build --release --no-default-features --features muser-cli/host,muser-mcp/host` 构建不带声卡播放的版本，
Linux 的 `-headless` 发行版就是这样构建的。

## 项目结构

```
muser/
├─ crates/
│  ├─ muser-core/     领域模型：Project/Track/Clip/Note/Effect（全 serde）
│  ├─ muser-engine/   引擎适配：编译成 manguebyte 乐器，流式渲染（WAV / 播放页 / 本机声卡）
│  ├─ muser-cli/      CLI 可执行文件 `muser`
│  └─ muser-mcp/      MCP server（stdio）
├─ samples/           示范工程（songs/instruments/params/effects/automation/routing/plugins 分组）
├─ ARCHITECTURE.zh-CN.md 架构、分层、工程 JSON schema、路线图
├─ SKILLS.md          给 AI 的编曲操作手册（总入口）
├─ skills/            子 skill：每个乐器类别、每个效果器、自动化、路由、内置插件画像
├─ profiles/          muser 内置的插件画像（JSON）
├─ loops/             muser 内置的律动库（JSON 步进节奏型）
├─ scripts/           gen_skills.py 生成 skills/；render_samples.sh 批量渲染示范
└─ TOOLS.md           CLI + MCP 工具清单
```

## 深入阅读

- [ARCHITECTURE.zh-CN.md](ARCHITECTURE.zh-CN.md) — 三层架构、数据流、工程文件格式、manguebyte 依赖、路线图
- [SKILLS.md](SKILLS.md) — AI 如何表达音乐意图（总入口：工作流、速查、乐器与效果器索引）
- [skills/](skills/) — 每个乐器类别、每个效果器的参数、场景预设与常见错误；自动化、路由、延音踏板
- [TOOLS.md](TOOLS.md) — CLI 命令与 MCP tools 清单
- [samples/](samples/) — 分组示范工程（风格曲、音源、调音、效果器、自动化、路由、插件）

## 许可

本仓库自身代码遵循 MIT / Apache-2.0 双许可。manguebyte 同为 MIT / Apache-2.0。

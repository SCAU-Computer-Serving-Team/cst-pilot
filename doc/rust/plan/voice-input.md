# 语音输入技术方案

本方案为 CST Pilot 新增本地语音输入能力，服务计算机维护现场快速口述排障信息。语音输入以可选离线包形式托管在 CSTOA 发布通道，由 `cst-server` 托管下载、验签与进程生命周期，默认结合 `sherpa-onnx` 与 `X-ASR-zh-en` 在纯 CPU 上完成识别，联网时可选复用 CSTOA 模型整理口语与术语。

---

## 一、部署形态评估与定稿结论

结合默认联网与断网排障场景，对照现有服务器和 CSTOA 网关条件，对三条路线完成对比评估。

| 方案路线 | 核心做法 | 实测与工程依据 | 定位结论 |
| :--- | :--- | :--- | :--- |
| **本机可选离线包** | 客户端按需从 CSTOA 下载签名语音包（压缩约 140 MB，解包约 186 MB，含 `cst-stt.exe` 与 `X-ASR-zh-en`），校验通过后由 `cst-server` 拉起本地识别 | 纯 CPU 单句转写 0.17 至 0.25 秒（平均 RTF `0.0200`），零服务端算力竞争，音频不离机，断网与校园网未登录场景仍可用 | **一期主线** |
| **CSTOA 网关复用** | 一期复用现有聊天接口对转写文本去口癖与修术语。二期扩展 CSTOA 服务端开放音频转写代理接口支持免下载云端直转写 | 一期复用 `/api/agent/llm/v1/chat/completions` 与现有额度点计费，**零服务端改造**。二期需同步扩展 `cstoa-api-fastapi` 与 `pi-ai` 音频载荷（见第六节计划） | **文本整理纳入一期，云端直转写列入二期计划** |
| **云端 2c2g 节点常驻识别** | 在 2c2g 云服务器上常驻部署 `sherpa-onnx` 识别容器供客户端上传音频转写 | 该规格主机为 2 vCPU、1.7 GiB 物理内存与 40 GB 系统盘，现有后台网关与向量库已占用约 730 MiB，可用内存约 1.0 GiB。常驻 `X-ASR-zh-en` 内存峰值 482.5 MB，易挤压页缓存并触发 Swap 或 OOM | **不采用** |

关键落盘规则：**可选语音包整体落盘在持久数据区 `data/voice/`**。按 [OVERVIEW.md](../../OVERVIEW.md) 分区规则，`app/` 会在主程序原位升级时整目录替换，将语音包落盘至 `data/voice/` 可在主程序升级后完整保留语音能力，同时由 `cst-server` 在每次拉起前按内置 Ed25519 公钥核验签名清单与 `cst-stt.exe` 的 SHA-256，维持同等级安全边界。

---

## 二、整体架构与托管机制

### 2.1 运行拓扑

```mermaid
flowchart LR
    subgraph Client["前端采集与交互层"]
        Desktop["GPUI 桌面端\n右 Alt 聚焦触发 · WASAPI 16kHz 录音"]
        Web["本机 Web 端\n麦克风按钮 · Web Audio 16kHz 采集"]
    end

    subgraph Server["公用后台服务 app/cst-server.exe"]
        Route["语音路由与包管理\n清单验签 · 下载安装 · 配置存取"]
        Mgr["子进程托管器\n校验后允许拉起 · 串行排队 · 空闲回收"]
        Polish["可选联网文本整理\n复用 CSTOA 快模型（超时 2s 回退原文）"]
    end

    subgraph VoicePkg["可选离线语音包 data/voice/"]
        Bin["cst-stt.exe（静态链接 sherpa-onnx）\nSilero VAD + X-ASR-zh-en + 热词表"]
        Store[("manifest.signed.json · 模型权重 · 词表与热词")]
    end

    CSTOA["CSTOA 发布通道与模型网关\nhttps://www.cstoa.top"]

    Desktop & Web -->|"16kHz PCM / WAV 音频"| Route
    Route --> Mgr
    Mgr <-->|"本地管道 JSON + Base64 PCM"| Bin
    Bin -.->|"只读加载"| Store
    Route -.->|"按需下载与检查更新"| CSTOA
    Mgr -->|"原始转写文本"| Polish
    Polish -.->|"已开启且联网"| CSTOA
    Polish -->|"回填输入框光标处"| Desktop & Web
```

### 2.2 更新源与安装校验链路

离线语音包固定托管在 CSTOA 发布通道，复用既有原位更新安全链路（见 [manifest.rs](../../../crates/cst-updater/src/manifest.rs) 与 [release-publish](../../../.agents/skills/release-publish/SKILL.md)）：

1. **CSTOA 静态托管**：默认清单地址为 `https://www.cstoa.top/api/agent/releases/voice/latest`（可由 `CST_VOICE_MANIFEST_URL` 编译期覆写），共用内置 Ed25519 信任根公钥。签名采用独立域分隔前缀 `cst-pilot-voice-manifest-v1\n` 与 `cst-pilot-voice-sums-v1\n`，阻断与主程序清单的跨协议重放。
2. **安全下载**：客户端通过 `NativeFetcher` 下载至 `.state/voice/staging/op-<id>/voice.zip.partial`，沿用同源校验与校园网认证页拦截识别，支持实时进度推送与取消。
3. **双重验签**：先以内置 Ed25519 公钥验证签名清单与 `SHA256SUMS`，再逐项校验归档与解包后的全部可执行文件、VAD 与模型资产 SHA-256，并阻止已装高版本被旧签包降级。
4. **原子激活**：校验全部通过后获取目录写锁并原子切换至 `data/voice/current/`（异常中断后启动自动清理残留并恢复备份），通知双端切换为「已就绪」，允许 `cst-server` 以句柄固定验签方式按需拉起识别进程。

### 2.3 识别进程生命周期

```mermaid
stateDiagram-v2
    [*] --> Uninstalled: 未安装语音包（默认状态）
    Uninstalled --> Downloading: 用户在设置页点击「下载语音包」
    Downloading --> Uninstalled: 用户取消下载
    Downloading --> Error: 网络、签名或完整性校验失败
    Error --> Downloading: 用户点击「重试下载」
    Downloading --> ReadyIdle: 验签通过并原子落盘（允许拉起）
    ReadyIdle --> Starting: 持包读锁并以固定句柄核验清单与文件摘要
    Starting --> Ready: 权重与 Silero VAD 加载完成并返回 ready
    Ready --> Busy: 执行 Silero VAD + ASR + 术语规范化
    Busy --> Ready: 返回转写文本并刷新空闲计时
    Busy --> Recycling: 超时 / 取消 / 协议异常退出
    Ready --> Recycling: 空闲满 10 分钟
    Recycling --> ReadyIdle: 终止进程树并释放内存
    Ready --> Shutdown: 应用停机或主程序原位升级
    Busy --> Shutdown: 结束当前转写等待或超时终止后退出
    ReadyIdle --> Uninstalled: 用户在设置页二次确认点击「移除」
    Shutdown --> [*]
```

将识别拆为独立进程 `cst-stt.exe` 可保持主程序零体积增量（未安装语音包时不附带推理运行时），并在空闲 10 分钟后由操作系统完整回收约 480 MB 内存。

---

## 三、引擎选型与原型实测

### 3.1 模型与引擎选型

**引擎选用官方 Rust Crate `sherpa-onnx`（2.0.4，Apache-2.0，静态链接 `win-x64-static-MD-Release-no-tts-lib`，零外置 DLL 与零 GPL 依赖），模型选用 `X-ASR-zh-en`（非流式 INT8，167 MB）配 `silero_vad.onnx`（0.61 MB）。**

以下为 2026 年 12 月 19 日在本地 Windows x64 CPU 上基于 20 条电脑排障中英混说语料（总时长 `194.6 s`）完成的独立原型实测结果（**RTF** 为转写耗时除以音频时长，越低越快）：

| 模型与解码配置 | 静态二进制 | 模型体积（压缩 / 解包） | 冷加载耗时 | 内存峰值 | 20 句总转写耗时 | 平均 RTF | 术语原始命中 / 后处理后 | VAD 静音与底噪测试 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`X-ASR-zh-en` INT8（束搜索 + 热词）** | **18.78 MB** | **130.1 MB / 167.0 MB** | 4.09 s | 482.5 MB | **3.90 s**（单句 170–248 ms） | **0.0200** | **25/39 (64.1%)** | 2 秒静音与风扇底噪均为 `0` 段 |
| `X-ASR-zh-en` INT8（贪心搜索） | 18.78 MB | 130.1 MB / 167.0 MB | 3.93 s | 482.6 MB | 3.15 s（单句 144–201 ms） | 0.0162 | 22/39 (56.4%) / 25/39 | 同上 |
| `SenseVoice-Small` INT8（开 ITN） | 18.78 MB | 155.5 MB / 228.5 MB | 1.19 s | 364.9 MB | 4.62 s（单句 214–293 ms） | 0.0237 | 23/39 (59.0%) / 24/39 | 同上 |

实测验证出的 3 项关键工程规则：

1. **词表热词准入校验**：`X-ASR-zh-en` 词表不含阿拉伯数字，`sherpa-onnx` 遇到任一条编码出 `<unk>` 的热词会静默丢弃整份热词表。打包与加载阶段按 `model/bpe.vocab` 对每条热词做完整词片分词校验，确保常见维护术语（如 `BitLocker` 与 `Runbook`）稳定生效。
2. **输出规范化后处理**：模型自带中文标点但附带全角标点后空格及分立大写字母（如 `D H C P`），由 `cst-stt` 在本地执行标点去空格、缩略词拼合与常见维护术语规范化。
3. **排雷约束**：`NVIDIA Parakeet TDT 0.6B` 不支持中文，`Cohere Transcribe 2` 需单语预设，`Nemotron 3.5 ASR` 与 `Moonshine-zh` 普通话错误率高于 20%，均排除。模型归档严格校验固定 SHA-256。

### 3.2 借鉴 `anomalyco/hex` 的 5 项机制

1. **前置 Silero VAD 过滤静音**：误触按键或环境仅有风扇底噪时直接跳过 ASR，避免静音幻觉文本。
2. **纯 CPU 松手整句转写**：短句口述（5 至 20 秒）在停止录音后整段识别，0.3 秒内完整落字，避免画面频繁跳动与句尾丢词。
3. **离线热词与术语规范化**：结合 `sherpa-onnx` 束搜索热词表与本地术语替换规则，优先还原维护高频词。
4. **联网文本整理与降级链**：勾选「智能整理文本」且已登录 CSTOA 时，调用轻量快模型去除口癖、修正断句与术语。断网、未登录或超时 2 秒自动回退原始识别文本，不阻塞输入。
5. **失败保留音频重试**：转写异常时前端在内存中保留本次录音，允许用户直接重试，避免重复口述。

---

## 四、交互规范与画布设计索引

### 4.1 触发与快捷键规则

1. **输入框入口**：在输入框底栏左侧「添加附件（加号）」与「框选截图（剪刀）」右侧新增「语音输入（麦克风）」纯图标按钮，三枚图标按钮统一紧凑尺寸（`24×24 px`，间距 `2 px`）。
2. **未安装引导**：未下载离线语音包时点击麦克风按钮或按快捷键，弹出居中确认窗提示「未安装语音输入包」并保留当前草稿，主按钮「前往设置」一键跳转「设置 · 语音输入」。
3. **默认右 Alt 聚焦触发**：默认快捷键为**右 Alt**，仅在 `cst-pilot` 窗口聚焦且当前页面存在输入框时触发，不占用系统全局热键，与现有截图热键（`F1` 与双 `Ctrl`）零冲突。
4. **Windows 按键与输入法防护**：在窗口修饰键事件层识别右 Alt（`VK_RMENU`），兼顾国际键盘布局并避免触发系统菜单焦点。遵循 [DESIGN.md](../../../DESIGN.md) 规则，中文输入法组合态享有最高按键优先级，组合期间不触发录音。

### 4.2 设置页「语音输入」（面向用户）

设置页新增「语音输入」分类，仅呈现面向用户的 2 个区块与 5 项设置，屏蔽线程数、量化精度与进程参数等底层细节：

| 区块 | 配置项 | 交互与状态 |
| :--- | :--- | :--- |
| **离线语音包** | 安装状态与包管理 | 未安装显示「下载语音包」（约 140 MB）；下载失败进入错误态并提供「重试下载」。下载中沿用原位更新行样式展示进度细轨与「取消」。已就绪展示版本与空间占用，提供「检查更新」与二次确认「移除」。 |
| **使用方式** | 启用语音输入 | 开关，安装校验通过后默认开启。 |
| **使用方式** | 麦克风 | 按桌面端与 Web 端分别保存设备标识（默认跟随系统），右侧附 6 格实时收音音量条。 |
| **使用方式** | 触发快捷键 | 默认 `右 Alt`，点击可重新录键（单独修饰键松键提交，排除 AltGr）。 |
| **使用方式** | 触发方式 | 轻块分段选择「按住说话」（默认）或「点击切换」。 |
| **使用方式** | 智能整理文本 | 开关（默认关闭，需用户主动开启），联网时复用 CSTOA 模型去口癖并修正术语，强制核验自然结束与数字/报错码/路径不变量，离线或异常自动回退原文。 |

### 4.3 `.pen` 画布同步节点清单

全部界面规范已同步至 [cst-pilot-desktop.pen](../../../design/cst-pilot-desktop.pen) 与 [cst-pilot-web.pen](../../../design/cst-pilot-web.pen)，浅深双主题均绑定既有语义变量：

| 画布文件 | 所在区域 | Node ID | 节点说明 |
| :--- | :--- | :--- | :--- |
| `cst-pilot-desktop.pen` | `00A · 窗口与导航`（`FRLPg`） | `ZWAs1` -> `gL54f` -> `MX9ie`（图标 `qziHY`） | 输入框母版左侧三枚紧凑按钮（`24×24`，间距 `$space-micro`），全画布实例同步生效 |
| `cst-pilot-desktop.pen` | `00A · 窗口与导航`（`FRLPg`） | `VPWAF` -> `IzpPJ`（文字 `A6JN8O`） | 设置分类导航栏母版新增「语音输入」标签项 |
| `cst-pilot-desktop.pen` | `01 · 工作台` -> `juqeU` | `bmY2O` | 「语音输入 · 未安装语音包引导」弹窗，保留草稿并引导跳转「设置 · 语音输入」 |
| `cst-pilot-desktop.pen` | `01 · 工作台` -> `OmK5U` | `XbeQH`（输入框 `Cezsl`、状态条 `R3Zd8`）、图注 `Ux9kg` | 「输入框 · 语音录音态（右 Alt）」，展示麦克风激活态、实时声波与计时提示 |
| `cst-pilot-desktop.pen` | `03 · 设置`（`Trond`）-> `jPKWY` | `BccRG`、`kiT1A`、`SEdPu`、`f20ux` | 「设置 · 语音输入」全态：未安装、下载与校验中、已就绪（浅色）与已就绪（深色） |
| `cst-pilot-web.pen` | `00A · 窗口与导航`（`FRLPg`） | `ZWAs1` -> `eHW3X` -> `XQlni`、`VPWAF` -> `B1bL6` | Web 端输入框母版三枚紧凑按钮与设置导航栏「语音输入」同步对齐 |

---

## 五、一期实施清单

1. **目录分区与包协议**：在 `cst-os` 新增 `data/voice/` 与 `.state/voice/` 路径原语，在 `cst-updater` 新增语音包双签清单与验签模块，并在 `xtask` 新增离线语音包打包与签名子命令。
2. **独立识别进程 `cst-stt`**：新增工作区成员 `crates/cst-stt`（默认特性仅含 mock 引擎以加速常规编译，生产包须以 `--features sherpa` 并配置 `SHERPA_ONNX_LIB_DIR` 静态链接 `sherpa-onnx` 2.0.4），经限长 stdio JSON 行协议处理健康检查、音频转写与停机指令，启动时强校验 `silero_vad.onnx` 与模型权重（`--self-check` 可验证），内建词片校验热词与词边界术语规范化。打包通过 `xtask build-voice-pack` 执行（复用主发布密钥隔离与敏感内容扫描）。
3. **后台托管与路由**：在 `cst-server` 新增 `VoiceService`（负责 `data/config/voice.json` 配置持久化、CSTOA 签名包下载安装与移除、`cst-stt.exe` 验签拉起与 10 分钟空闲回收，以及复用 CSTOA `chat/completions` 的 2 秒限时文本整理），开放 `/api/settings/voice`、`/api/voice/package/*` 与 `/api/voice/transcribe` 并经全局 SSE 推送状态与下载进度。
4. **桌面端接入**：在 `cst-desktop` 新增原生 Windows WASAPI 16 kHz 录音与设备枚举模块，实现聚焦态右 Alt 快捷键监听、输入框紧凑三图标按钮与实时声波状态条、未安装引导弹窗以及「设置 · 语音输入」完整页面。
5. **Web 端与设计同步**：在 `src/web/frontend` 接入浏览器 16 kHz 录音采集与右 Alt 快捷键，同步落地输入框语音按钮与状态条、未安装引导弹窗及 `/settings/voice` 路由，并更新 [storybook.html](../../../design/storybook.html) 交互态规范。

---

## 六、二期计划：CSTOA 云端直转写

一期聚焦纯本机离线识别加可选云端文本整理，不改动 CSTOA 服务端代码。待业务需要「免下载 140 MB 离线包、开箱即用语音输入」或面对长音频与方言强口音场景时，按本节计划推进二期云端直转写。

### 6.1 目标与识别模式分层

在「设置 · 语音输入」保留面向用户的识别模式选项，默认沿用本地优先策略：

| 模式 | 行为 | 适用场景 |
| :--- | :--- | :--- |
| **本地优先（默认）** | 已安装离线包时走本机 `cst-stt.exe`；未安装且已登录 CSTOA 时提示并走云端转写 | 兼顾断网可用、低延迟与零门槛 |
| **仅本地离线** | 始终不向云端上传音频，仅使用本机离线包 | 隐私敏感与无网排障环境 |
| **云端转写** | 直接上传压缩音频至 CSTOA 转写网关，断网时若已装离线包自动回退本地 | 低配老机、重度方言或免下载环境 |

### 6.2 `cstoa-api-fastapi` 服务端改造范围

需与外部仓库 `cstoa-api-fastapi`（契约见 [auth/API.md](../../auth/API.md)）同步完成 4 项改动：

1. **放行音频转写代理路由**：在现有 `/api/agent/llm/v1/*`（OAuth Bearer）与 `/v1/audio/transcriptions`（APIKEY）白名单中放行 `POST /audio/transcriptions`（`multipart/form-data`，音频上限 15 MB / 120 秒），透传 `x-oneapi-request-id` 响应头。
2. **上游模型映射与限流**：在 OneAPI 渠道绑定语音转写模型（如 `Qwen3-ASR`、`Paraformer-v2` 或 `Whisper`），按单成员每分钟请求数与单次音频时长限流，防止大文件滥用。
3. **额度点计费对齐**：将音频转写请求纳入现有 `/api/agent/llm/billing` 额度点结算链路，按音频时长折算额度点并在「账号与额度」明细中可查。
4. **作用域复用**：沿用现有 OAuth `llm:chat` 作用域或新增 `llm:audio` 作用域并在设备码授权页明示，避免越权访问。

### 6.3 客户端与 `pi-ai` 适配范围

1. **音频轻量化压缩**：上传云端前在 `cst-server` 侧先经 Silero VAD 或轻量静音裁剪，将 16 kHz PCM 编码为低码率 WAV/FLAC/Opus（10 秒语音约 80 至 160 KB），降低弱网上传耗时。
2. **隐私边界与明示**：云端直转写触发前在设置页明确告知音频将经由 CSTOA 网关处理，不落盘留存音频，错误详情与日志严禁打印音频载荷或令牌。
3. **降级与超时**：云端转写设 8 秒硬超时，超时、断网或额度点不足时：若本地已装离线包则静默回退 `cst-stt.exe` 并提示，未装离线包则保留内存录音供重试。

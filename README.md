<p align="center"><img src="rust/assets/adou.png" width="64" alt="阿斗远程"></p>
<h1 align="center">阿斗远程 · AdouRemote</h1>
<p align="center">Windows、Android、macOS 远程协助 · 局域网直连 · 公网自部署</p>
<p align="center"><a href="https://github.com/vity-jiang/AdouRemote/releases/latest">下载 Windows x64</a> · <a href="https://github.com/vity-jiang/AdouRemote/archive/refs/heads/main.zip">下载源码</a> · <a href="SELF_HOST_AGENT.md">部署指南</a> · <a href="README.en.md">English</a></p>

## 性能亮点

| 场景 | 实测结果 | 测试条件 |
| --- | --- | --- |
| 远程操作 | **16 ms** 画面估算延迟中位数，95% 的采样不超过 **28 ms** | 一次约 50 分钟的 1080p H.264 会话，2,821 次有效采样 |
| 弱网纠错 | 完整接收帧数从 **42/360 提升到 359/360**，完整率 **99.72%** | 本机模拟 5% 丢包，30 Mbps、60 FPS。增强纠错会增加带宽开销 |
| 高帧率传输 | **120 FPS**，每帧丢失一个分片仍完整恢复 **720/720 帧** | 30 Mbps 本机回环，持续 6 秒。仅测传输，不含采集、编解码和显示 |
| Windows 资源占用 | 平均占整机 CPU **0.39%**，平均内存 **69.2 MiB** | 独立采样 60 秒，GPU 硬件编码，画面变化时接收帧率随之变化 |
| Windows 便携版 | 单个 EXE **5.03 MiB**，下载包 **2.27 MiB** | [v0.1.0 x64](https://github.com/vity-jiang/AdouRemote/releases/tag/v0.1.0)，解压即用 |

**服务器视频中转流量为 0。** 服务器负责设备匹配、在线查询和打洞。画面、音频、键鼠和文件在两端直接传输。若网络不允许直连，连接会失败。

## 如何连接

### 同一局域网 · 无需服务器

两台 Windows 电脑解压后运行 `AdouRemote.exe`。被控端开启「允许他人控制」，控制端点击「新建连接」，输入对方 **9 位设备码**，临时密码留空。首次连接由对方选择「仅查看」或「允许控制」，对方随时可以断开。

### 跨网络 · 用 AI 部署私有匹配服务

公开版不内置服务器。准备一台有公网 IPv4 的全新 **Ubuntu 24.04 x86_64** 主机，允许 **TCP 和 UDP 46371** 入站。

1. 两台 Windows 电脑启动客户端后分别点「复制完整邀请」。从 `设备码/证书指纹/地址` 中只取中间的 **64 位指纹**交给 Agent，勿发送完整邀请或临时密码。
2. [下载并解压源码](https://github.com/vity-jiang/AdouRemote/archive/refs/heads/main.zip)，让有权管理该主机的 Agent 打开源码目录，复制下面的指令。

   ```text
   请读取 SELF_HOST_AGENT.md，只在我指定的服务器上部署 DeskHub。
   将两台设备的证书指纹加入白名单，生成 relay.txt，并验证公网直连。
   缺少的信息请一次列出，未能完成的验证请明确标注。
   ```

3. 将生成的 `relay.txt` 放到两台 Windows 电脑的 `AdouRemote.exe` 旁，重启后用设备码连接。在不同网络下打开「会话详情」，确认显示 **P2P**。

[手动部署与验收](SELF_HOST_AGENT.md) · [Windows 使用与构建](docs/guide.zh-CN.md) · [Android](android/README.md) · [macOS](macos/build.sh) · [传输测试源码](rust/src/udp_bench.rs) · [GPL-3.0-only](LICENSE)

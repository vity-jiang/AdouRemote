<p align="center"><img src="rust/assets/adou.png" width="84" alt="阿斗远程"></p>
<h1 align="center">阿斗远程 · AdouRemote</h1>
<p align="center">跨平台远程协助，局域网直接连接，公网匹配服务由自己部署。</p>
<p align="center"><a href="https://github.com/vity-jiang/AdouRemote/releases/latest">下载 Windows x64</a> · <a href="SELF_HOST_AGENT.md">AI 自部署提示词</a> · <a href="docs/guide.zh-CN.md">使用与构建指南</a> · <a href="README.en.md">English</a></p>

![阿斗远程 Windows 工作台，使用模拟设备码](docs/workspace.png)

## 第一次连接

1. 在两台 Windows 电脑上解压 [Windows x64 便携包](https://github.com/vity-jiang/AdouRemote/releases/latest)，运行 `AdouRemote.exe`。使用旧设备时，先检查程序目录和 `%LOCALAPPDATA%\DeskLabCandidate` 下是否有旧的 `relay.txt`。
2. 在同一局域网内，让对方开启「允许他人控制」，告诉你 9 位设备码。点击「新建连接」，输入设备码，临时密码留空。
3. 对方核对请求后选择「仅查看」或「允许控制」。如果只是讲解操作，建议先选「仅查看」。本机可以随时断开。

**跨网络连接需要自建匹配服务。** 公开版没有内置服务器。两端无法建立直连时，连接会失败，没有服务器中转兜底。

<details>
<summary>查看 Windows 画质和网络设置</summary>

![画面与性能设置](docs/settings.png)

分辨率上限、帧率、编码和 HDR 由双方设备协商。可选档位不代表实际帧率。两张图片均由 Windows 界面测试生成。

</details>

## 用 AI 部署私有服务器

准备一台有公网 IPv4 的 Linux 服务器和两台自有设备。将源码交给能读取文件、执行命令且获准访问该服务器的 Agent，复制以下指令。

```text
请读取源码根目录的 SELF_HOST_AGENT.md，按其中的步骤帮我部署私有匹配服务器，生成客户端配置并完成验证。只使用我指定的服务器，缺少的信息请一次列出。
```

[完整提示词](SELF_HOST_AGENT.md) · [安装脚本](relay/selfhost/install.sh) · [成员校验](relay/selfhost/check.py)

| 阶段 | 数据路径 |
| --- | --- |
| 登记与匹配 | DeskHub 校验设备证书、匹配设备码、响应在线查询并协助 UDP 打洞。服务端可见证书指纹、网络地址与配对关系。 |
| 建立直连 | 双方验证身份并关闭匹配通道。公网用 QUIC，局域网可用 TLS。 |
| 远程协助 | 画面、键鼠和支持的音频、剪贴板、文件在设备间传输。已建立的直连可在匹配服务离线后继续。 |

默认安装针对全新 Ubuntu 24.04 x86_64 主机，需 TCP 和 UDP 46371。登记双方证书指纹后，仅将生成的 `relay.txt` 放在 Windows 程序旁并重启。仓库根目录的空文件供编译使用，请勿提交填入真实地址的版本。

## 权限与隐私

- 正确的一次性密码可直接授权控制，已绑定设备可按原权限重连。请勿公开密码、完整邀请、身份文件或日志原文。
- 普通断开会保留绑定。要撤销后续访问，请使用「解绑断开」或「管理绑定设备」，并按需关闭共享。
- 服务器名单管理公网匹配资格。设备上的权限管理和本机断开仍由被控端负责。

## 从源码构建

| 平台 | 入口 |
| --- | --- |
| Windows x64 | 安装 Rust MSVC、Visual Studio C++ x64 工具、CMake 和带 rc、fxc 的 Windows SDK。在 `rust` 目录执行下方命令。 |
| Android | [SDK、NDK、签名与构建说明](android/README.md) |
| macOS | [构建脚本及工具要求](macos/build.sh) |
| Linux 匹配服务 | [.NET 10 项目](relay/selfhost/DeskHub.csproj) 与 [部署步骤](SELF_HOST_AGENT.md) |

```powershell
cd rust
cargo build --release --locked
cargo test --release --locked -- --test-threads=1
```

默认产物为 `rust/target/release/DeskLab.exe`。发布包将其命名为 `AdouRemote.exe`。根目录的 `build-rust.ps1` 会尝试关闭已运行的旧客户端，进行远程协助时请勿运行。

[视频、文件传输与连接诊断](docs/guide.zh-CN.md) · [提交问题](https://github.com/vity-jiang/AdouRemote/issues)

## 许可证

项目原创部分采用 [GNU GPL 第 3 版](LICENSE)（`GPL-3.0-only`）。第三方组件保留各自许可。参见 [NV 编解码接口声明](src/ffnvcodec/NOTICE.txt) 和 Windows 发布包内的第三方声明。

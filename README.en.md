<p align="center"><img src="rust/assets/adou.png" width="84" alt="AdouRemote"></p>
<h1 align="center">AdouRemote</h1>
<p align="center">Peer-to-peer remote assistance for Windows, Android and macOS.</p>
<p align="center"><a href="https://github.com/vity-jiang/AdouRemote/releases/latest">Windows x64 download</a> · <a href="SELF_HOST_AGENT.md">Self-hosting instructions</a> · <a href="README.md">简体中文</a></p>

![Windows workspace with a simulated device ID](docs/workspace.png)

## Try a LAN connection

1. Extract the portable Windows archive on both computers and run `AdouRemote.exe`. The current UI is in Chinese. If you used an older build, check for existing `relay.txt` files beside the executable and under `%LOCALAPPDATA%\DeskLabCandidate`.
2. On the same LAN, enable sharing on the host (允许他人控制). Choose New connection (新建连接) on the other device, enter the nine-digit host ID and leave the temporary password blank.
3. The host can decline, grant view-only access (仅查看) or allow control (允许控制). Either side can disconnect.

A valid one-time password can grant control directly. Paired devices can reconnect under their saved permissions. Disconnecting retains the pairing. Use 解绑断开 to revoke it and disconnect, or manage pairings in 管理绑定设备. Never post your password, invitation or device identity files in an issue.

## Connect across networks

The public build has **no preset matching server**. DeskHub checks device certificates, handles discovery and helps peers establish a direct connection. It sees device fingerprints, pairing metadata and network addresses. After verification, the peers close the matching channel. Screens, inputs and supported transfers travel directly between devices. There is no media relay fallback.

Give a terminal-capable agent the extracted source and this request.

```text
Read SELF_HOST_AGENT.md at the repository root and follow it in English. Deploy a private DeskHub instance only on the host I authorize. Ask for missing information together. Verify the allowlist and connectivity, return the client relay.txt securely and list any untested steps. Do not request passwords, private keys or complete invitations.
```

The [installer](relay/selfhost/install.sh) targets a fresh Ubuntu 24.04 x86_64 server with a public IPv4 address and TCP/UDP port 46371. Enroll at least two device certificate fingerprints. Place the generated client configuration beside the Windows executable and restart. Keep the tracked root `relay.txt` empty. It must exist at build time.

## Build Windows x64

Install Rust MSVC, Visual Studio C++ x64 tools, CMake and the Windows SDK with rc and fxc. Run from the repository root.

```powershell
cd rust
cargo build --release --locked
cargo test --release --locked -- --test-threads=1
```

The default output is `rust/target/release/DeskLab.exe`, distributed as `AdouRemote.exe`. Avoid the root build script during live sessions because it attempts to terminate existing clients.

[Windows settings](docs/settings.png) · [Android guide](android/README.md) · [macOS build script](macos/build.sh) · [Linux server](relay/selfhost/DeskHub.csproj)

## License

The project's original code is licensed under [GNU GPL version 3 only](LICENSE) (`GPL-3.0-only`). Third-party components retain their own licenses. See the [codec header notices](src/ffnvcodec/NOTICE.txt) and the third-party notices in the Windows archive.

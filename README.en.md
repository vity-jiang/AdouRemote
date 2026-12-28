<p align="center"><img src="rust/assets/adou.png" width="64" alt="AdouRemote"></p>
<h1 align="center">AdouRemote</h1>
<p align="center">Remote assistance for Windows, Android and macOS · Direct LAN connections · Self-hosted matching</p>
<p align="center"><a href="https://github.com/vity-jiang/AdouRemote/releases/latest">Windows x64</a> · <a href="https://github.com/vity-jiang/AdouRemote/archive/refs/heads/main.zip">Download source</a> · <a href="SELF_HOST_AGENT.md">Deployment guide</a> · <a href="README.md">简体中文</a></p>

## Performance

| Scenario | Result | Test conditions |
| --- | --- | --- |
| Remote session | Estimated video latency was **16 ms** at the median and **28 ms** at the 95th percentile | 2,821 valid samples from one 1080p H.264 session lasting about 50 minutes |
| Packet loss | Enhanced error correction increased complete frames from **42/360 to 359/360** (**99.72%**) | Local loopback with 5% simulated loss at 30 Mbps and 60 FPS. Repair packets use additional bandwidth |
| High frame rate | **120 FPS** with **720/720 frames** recovered despite one missing fragment per frame | Six seconds at 30 Mbps on loopback. Transport only, excluding capture, codecs and display |
| Windows resource use | Average **0.39%** of total CPU capacity and **69.2 MiB** working set | Separate 60-second sample with GPU encoding and a variable receive frame rate |
| Portable Windows app | **5.03 MiB** executable in a **2.27 MiB** ZIP | [v0.1.0 x64](https://github.com/vity-jiang/AdouRemote/releases/tag/v0.1.0), no installer |

**Zero video relay traffic.** The server matches devices, reports availability and assists with UDP hole punching. Media, input and files travel directly between peers. If the network blocks direct connections, the session cannot start.

## Connect two devices

### Same LAN · No server required

Extract the Windows ZIP and run `AdouRemote.exe` on both computers. Enable sharing (允许他人控制) on the host. On the other computer, choose New connection (新建连接), enter the **nine-digit device ID** and leave the password blank. On first connection, the host can grant view-only access (仅查看) or control (允许控制) and can disconnect at any time.

### Different networks · Deploy your own matching server

The public build has no preset server. Prepare a fresh **Ubuntu 24.04 x86_64** host with a public IPv4 address and allow inbound **TCP and UDP on port 46371**.

1. On each Windows client, select Copy full invitation (复制完整邀请). From `ID/fingerprint/addresses`, share only the **64-character fingerprint** with your agent. Keep the invitation and temporary password private.
2. [Download and extract the source](https://github.com/vity-jiang/AdouRemote/archive/refs/heads/main.zip). Open the folder in an agent authorized to manage your server and paste this request.

   ```text
   Read SELF_HOST_AGENT.md and follow it in English. Deploy DeskHub only on my designated server.
   Allowlist both device certificate fingerprints, generate relay.txt and verify a direct connection
   across networks. Ask for missing details together and report any unverified steps.
   ```

3. Place the generated `relay.txt` beside `AdouRemote.exe` on both computers. Restart both clients, connect by device ID from different networks and check for **P2P** in session details (会话详情).

[Manual setup](SELF_HOST_AGENT.md) · [Windows guide](docs/guide.zh-CN.md) · [Android](android/README.md) · [macOS](macos/build.sh) · [Transport tests](rust/src/udp_bench.rs) · [GPL-3.0-only](LICENSE)

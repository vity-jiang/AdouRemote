//! Direct session transport. The rendezvous channel is never given to the
//! worker. Its authenticated peer certificate and per-attempt challenges bind
//! both ends of the new connection to the match.
use super::*;
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{Connection, Endpoint, RecvStream, SendStream, TransportConfig};
use std::net::UdpSocket;
use tokio::sync::mpsc as queue;

const LIMIT: usize = 16 * 1024 * 1024 + 8;
const CONNECT: Duration = Duration::from_secs(8);
const DATAGRAM_CAP: usize = 2 * 1024 * 1024;
type Lane = (SendStream, RecvStream);

pub(crate) struct Datagrams {
    conn: Connection,
    incoming: Mutex<Receiver<bytes::Bytes>>,
}
impl Datagrams {
    pub(crate) fn backlog(&self) -> usize {
        DATAGRAM_CAP.saturating_sub(self.conn.datagram_send_buffer_space())
    }
    pub(crate) fn stats(&self) -> quinn::ConnectionStats {
        self.conn.stats()
    }
    pub(crate) fn peer(&self) -> SocketAddr {
        self.conn.remote_address()
    }
    pub(crate) fn send(&self, bytes: Vec<u8>, dest: SocketAddr) -> io::Result<()> {
        if dest != self.peer() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.conn
            .send_datagram(bytes.into())
            .map_err(io::Error::other)
    }
    pub(crate) fn read(
        &self,
        into: &mut [u8],
        timeout: Duration,
    ) -> io::Result<(usize, SocketAddr)> {
        let packet = self
            .incoming
            .lock()
            .unwrap()
            .recv_timeout(timeout)
            .map_err(|err| match err {
                mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut,
                mpsc::RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe,
            })?;
        if packet.len() > into.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        into[..packet.len()].copy_from_slice(&packet);
        Ok((packet.len(), self.peer()))
    }
}

impl ShutdownHandle for Datagrams {
    fn shutdown(&self) {
        self.conn.close(0u32.into(), b"closed");
    }
}

pub(super) struct Streams {
    host: bool,
    control: queue::Sender<Vec<u8>>,
    video: Option<queue::Sender<Vec<u8>>>,
    file_out: queue::Sender<Vec<u8>>,
    pub(super) packets: Arc<Datagrams>,
}
impl Streams {
    pub(super) fn send_message(&self, kind: u32, packet: Vec<u8>) {
        if self.host && kind == crate::proto::H_VIDEO_STREAM {
            if let Some(video) = &self.video {
                if video.try_send(packet).is_err() {
                    self.packets.shutdown();
                }
                return;
            }
        }
        self.send_control(packet);
    }
    pub(super) fn send_control(&self, packet: Vec<u8>) {
        if self.control.try_send(packet).is_err() {
            // Never silently drop a key-up, reset or handshake record.
            self.packets.shutdown();
        }
    }
    pub(super) fn send_file(&self, packet: Vec<u8>) -> io::Result<()> {
        self.file_out.try_send(packet).map_err(|err| match err {
            queue::error::TrySendError::Full(_) => {
                io::Error::new(io::ErrorKind::WouldBlock, "文件流发送队列已满")
            }
            queue::error::TrySendError::Closed(_) => {
                io::Error::new(io::ErrorKind::BrokenPipe, "连接已关闭")
            }
        })
    }
}

impl Channel {
    pub(crate) fn direct(
        &self,
        socket: Arc<UdpSocket>,
        peer: SocketAddr,
        host: bool,
        identity: &TlsIdentity,
        mine: [u8; 32],
        theirs: [u8; 32],
        cancel: &AtomicBool,
    ) -> Result<Channel, String> {
        let pin = self.peer_digest.clone();
        let tls = identity.clone();
        let (result, ready) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("p2p-quic".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(async {
                    let open = establish(&socket, peer, host, &tls, &pin, mine, theirs);
                    let (ep, conn, lanes) = match tokio::time::timeout(CONNECT, open).await
                    {
                        Ok(Ok(connected)) => connected,
                        Ok(Err(e)) => {
                            let _ = result.send(Err(e));
                            return;
                        }
                        Err(_) => {
                            let _ = result.send(Err("P2P 直连握手超时".into()));
                            return;
                        }
                    };
                    let (tx, rx) = queue::channel(256);
                    let (video_tx, video_rx) = queue::channel(32);
                    let (up_tx, up_rx) = queue::channel(128);
                    let (down_tx, down_rx) = queue::channel(128);
                    let (packets_tx, packets_rx) = mpsc::sync_channel(4096);
                    let packets = Arc::new(Datagrams {
                        conn: conn.clone(),
                        incoming: Mutex::new(packets_rx),
                    });
                    let end = ChannelEnd {
                        incoming: new_shared_in(),
                        file_in: new_shared_in(),
                        closed: Arc::new(AtomicBool::new(false)),
                        reason: Arc::new(OnceLock::new()),
                    };
                    let channel = Channel {
                        out: Outbound::Direct(Streams {
                            host,
                            control: tx,
                            video: if host { Some(video_tx) } else { None },
                            file_out: if host { down_tx } else { up_tx },
                            packets: packets.clone(),
                        }),
                        peer_digest: pin,
                        incoming: end.incoming.clone(),
                        file_in: end.file_in.clone(),
                        closed: end.closed.clone(),
                        shut: packets,
                        reason: end.reason.clone(),
                    };
                    if result.send(Ok(channel)).is_err() {
                        return;
                    }
                    // Each bulk direction owns one lane: viewer -> host uses lane 2
                    // (`up`), host -> viewer uses lane 3 (`down`). Unused writer
                    // halves stay pending (never FIN while the session is alive),
                    // so a lane's reader never outlives its sibling by accident.
                    let up_writer = if host { None } else { Some(up_rx) };
                    let down_writer = if host { Some(down_rx) } else { None };
                    let video_writer = if host { Some(video_rx) } else { None };
                    let reason = tokio::select! {
                        _ = pump(lanes.control, Some(rx), end.incoming.clone()) => "direct-control-end",
                        _ = pump(lanes.video, video_writer, end.incoming.clone()) => "direct-video-end",
                        _ = pump(lanes.up, up_writer, end.file_in.clone()) => "direct-up-end",
                        _ = pump(lanes.down, down_writer, end.file_in.clone()) => "direct-down-end",
                        _ = receive_packets(&conn, packets_tx) => "direct-disconnected",
                    };
                    let _ = end.reason.set(reason.into());
                    drop(end);
                    ep.close(0u32.into(), b"closed");
                    let _ = tokio::time::timeout(Duration::from_millis(300), ep.wait_idle()).await;
                });
                // Keep the original mapped socket leased for the entire runtime.
                drop(rt);
                drop(socket);
            })
            .map_err(|_| "无法启动直连通道".to_string())?;
        while !cancel.load(Ordering::Acquire) {
            match ready.recv_timeout(Duration::from_millis(100)) {
                Ok(res) => return res,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err("P2P 直连启动失败".into()),
            }
        }
        Err("连接已取消".into())
    }
}

struct Lanes {
    control: Lane,
    video: Lane,
    up: Lane,
    down: Lane,
}

async fn establish(
    socket: &UdpSocket,
    peer: SocketAddr,
    host: bool,
    identity: &TlsIdentity,
    pin: &str,
    mine: [u8; 32],
    theirs: [u8; 32],
) -> Result<(Endpoint, Connection, Lanes), String> {
    let failed = |_| "P2P 直连握手失败".to_string();
    let bbr = std::env::var_os("DESKLAB_QUIC_CC").is_some_and(|v| v == "bbr");
    let mut transport = TransportConfig::default();
    if bbr {
        transport.congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()));
    }
    crate::identity::log_event("p2p.cc", if bbr { "bbr" } else { "cubic" });
    transport
        .keep_alive_interval(Some(Duration::from_secs(1)))
        .max_idle_timeout(Some(Duration::from_secs(10).try_into().unwrap()))
        .max_concurrent_uni_streams(0u32.into())
        .max_concurrent_bidi_streams(4u32.into())
        .datagram_receive_buffer_size(Some(4 * 1024 * 1024))
        .datagram_send_buffer_size(DATAGRAM_CAP);
    let transport = Arc::new(transport);
    let server = if host {
        let crypto =
            QuicServerConfig::try_from(server_config(identity)?).map_err(|e| e.to_string())?;
        let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
        config.transport_config(transport.clone()).migration(false);
        Some(config)
    } else {
        None
    };
    let udp = socket.try_clone().map_err(|e| e.to_string())?;
    udp.set_nonblocking(true).map_err(|e| e.to_string())?;
    let ep = Endpoint::new(
        Default::default(),
        server,
        udp,
        Arc::new(quinn::TokioRuntime),
    )
    .map_err(|e| e.to_string())?;
    let conn = if host {
        loop {
            let incoming = ep.accept().await.ok_or("P2P 监听已结束")?;
            if incoming.remote_address() != peer {
                incoming.ignore();
                continue;
            }
            break incoming.await.map_err(failed)?;
        }
    } else {
        let crypto =
            QuicClientConfig::try_from(client_config(identity, PinMode::Exact(pin.into()))?)
                .map_err(|e| e.to_string())?;
        let mut config = quinn::ClientConfig::new(Arc::new(crypto));
        config.transport_config(transport);
        ep.connect_with(config, peer, "DeskLab")
            .map_err(|e| e.to_string())?
            .await
            .map_err(failed)?
    };
    let certs = conn
        .peer_identity()
        .and_then(|c| c.downcast::<Vec<CertificateDer<'static>>>().ok())
        .ok_or("直连缺少对端证书")?;
    if !certs.first().is_some_and(|c| sha256_hex(c.as_ref()) == pin)
        || conn.remote_address() != peer
    {
        ep.close(1u32.into(), b"identity mismatch");
        let _ = tokio::time::timeout(Duration::from_millis(300), ep.wait_idle()).await;
        return Err("直连设备身份不匹配".into());
    }
    // Both ends open/accept lanes in this exact order.
    let control = open_lane(&conn, host, mine, theirs, 1).await?;
    let video = open_lane(&conn, host, mine, theirs, 0).await?;
    let up = open_lane(&conn, host, mine, theirs, -10).await?;
    let down = open_lane(&conn, host, mine, theirs, -10).await?;
    Ok((
        ep,
        conn,
        Lanes {
            control,
            video,
            up,
            down,
        },
    ))
}

async fn open_lane(
    conn: &Connection,
    host: bool,
    mine: [u8; 32],
    theirs: [u8; 32],
    priority: i32,
) -> Result<Lane, String> {
    let (mut send, mut recv) = if host {
        conn.accept_bi().await
    } else {
        conn.open_bi().await
    }
    .map_err(|_| "直连数据流建立失败")?;
    send.set_priority(priority)
        .map_err(|_| "直连数据流已关闭")?;
    send.write_all(&theirs)
        .await
        .map_err(|_| "直连校验发送失败")?;
    let mut echo = [0; 32];
    recv.read_exact(&mut echo)
        .await
        .map_err(|_| "直连校验接收失败")?;
    if echo != mine {
        return Err("直连匹配校验失败".into());
    }
    Ok((send, recv))
}

async fn receive_packets(conn: &Connection, tx: mpsc::SyncSender<bytes::Bytes>) {
    while let Ok(data) = conn.read_datagram().await {
        // Bounded, lossy queue. Never hold up reliable traffic for video.
        if data.len() <= 1200 {
            let _ = tx.try_send(data);
        }
    }
}

async fn pump(
    (mut tx, mut rx): Lane,
    outgoing: Option<queue::Receiver<Vec<u8>>>,
    sink: Arc<(Mutex<SharedIn>, Condvar)>,
) {
    let writer = async {
        let Some(mut outgoing) = outgoing else {
            std::future::pending::<()>().await;
            return;
        };
        while let Some(bytes) = outgoing.recv().await {
            if bytes.len() > LIMIT
                || tx
                    .write_all(&(bytes.len() as u32).to_le_bytes())
                    .await
                    .is_err()
                || tx.write_all(&bytes).await.is_err()
            {
                break;
            }
        }
    };
    let reader = async {
        let mut header = [0; 4];
        while rx.read_exact(&mut header).await.is_ok() {
            let len = u32::from_le_bytes(header) as usize;
            if len == 0 || len > LIMIT {
                break;
            }
            let mut data = vec![0; len];
            if rx.read_exact(&mut data).await.is_err() {
                break;
            }
            // Append complete records atomically to this lane group's buffer.
            // File records never mix with control/video records.
            let (lock, cv) = &*sink;
            loop {
                {
                    let mut g = lock.lock().unwrap();
                    if g.closed {
                        return;
                    }
                    if g.total < LIMIT {
                        g.total += len;
                        g.chunks.push_back(data);
                        cv.notify_all();
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
    };
    tokio::select! { _ = writer => (), _ = reader => () }
}

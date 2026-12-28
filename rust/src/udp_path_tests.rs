use super::*;
pub(in crate::session) fn signaling_pair() -> (Channel, Channel, TlsIdentity, TlsIdentity) {
    let a = Identity::ephemeral().unwrap();
    let b = Identity::ephemeral().unwrap();
    let host_id = TlsIdentity {
        cert: a.cert_der,
        key: a.key_der,
    };
    let viewer_id = TlsIdentity {
        cert: b.cert_der,
        key: b.key_der,
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    let server_id = host_id.clone();
    let worker = thread::spawn(move || Channel::accept(server, &server_id).unwrap());
    let channel = Channel::connect(client, &viewer_id, PinMode::Exact(a.digest)).unwrap();
    (worker.join().unwrap(), channel, host_id, viewer_id)
}
fn channel_pair() -> (Arc<Channel>, ViewerCtx) {
    let (host, viewer, _, _) = signaling_pair();
    (Arc::new(host), viewer_context(viewer))
}
fn viewer_context(channel: Channel) -> ViewerCtx {
    let channel = Arc::new(channel);
    ViewerCtx {
        #[cfg(windows)] video_mode:0,
            views: Default::default(),
        input: Arc::new(udp_input::InputTx::new(channel.clone())),
        pointer: AtomicU64::new(0),
        channel,
        control: false,
        closed: AtomicBool::new(false),
        last_clip: AtomicU64::new(0),
        audio: Mutex::default(),
        files: Mutex::new(None),
    }
}
pub(in crate::session) fn quic_pair() -> (Arc<Channel>, ViewerCtx, SocketAddr) {
    quic_pair_on(local(), local())
}
fn quic_pair_on(
    host_socket: Arc<UdpSocket>,
    viewer_socket: Arc<UdpSocket>,
) -> (Arc<Channel>, ViewerCtx, SocketAddr) {
    let (host, viewer, host_id, viewer_id) = signaling_pair();
    let (hub, a, b, server) = p2p_tests::mock_meeting();
    let accept = thread::spawn(move || {
        direct::negotiate(
            host,
            Ticket::new(&a).unwrap(),
            hub,
            &host_id,
            true,
            &AtomicBool::new(false),
            Some(host_socket),
            None,
        )
    });
    let client = direct::negotiate(
        viewer,
        Ticket::new(&b).unwrap(),
        hub,
        &viewer_id,
        false,
        &AtomicBool::new(false),
        Some(viewer_socket),
        None,
    );
    let server_channel = accept.join().unwrap();
    // The mock rendezvous UDP socket is gone, and negotiate consumed
    // and closed both TLS signaling channels before returning.
    server.join().unwrap();
    let host = server_channel.unwrap();
    let viewer = client.unwrap();
    assert_ne!(host.datagrams().unwrap().peer(), hub);
    assert_ne!(viewer.datagrams().unwrap().peer(), hub);
    (Arc::new(host), viewer_context(viewer), hub)
}

#[test]
#[ignore = "requires IPv6 UDP traffic to ::1; run separately on IPv6-capable hosts"]
fn native_ipv6_works_when_the_ipv4_mapping_service_is_silent() {
    let (host, viewer, host_id, viewer_id) = signaling_pair();
    let blackhole = local();
    let hub = blackhole.local_addr().unwrap();
    let sockets = || direct::Sockets {
        primary: local(),
        mapped: None,
        v6: Some(Arc::new(UdpSocket::bind("[::1]:0").unwrap())),
    };
    let a = sockets();
    let b = sockets();
    let accept = thread::spawn(move || {
        direct::establish(
            host,
            Ticket::new(&[1; 48]).unwrap(),
            hub,
            &host_id,
            true,
            &AtomicBool::new(false),
            a,
            0,
        )
    });
    let client = direct::establish(
        viewer,
        Ticket::new(&[2; 48]).unwrap(),
        hub,
        &viewer_id,
        false,
        &AtomicBool::new(false),
        b,
        0,
    )
    .unwrap();
    let server = accept.join().unwrap().unwrap();
    let packets = server.datagrams().unwrap();
    let peer = packets.peer();
    assert!(peer.is_ipv6() && endpoint_allowed(peer, hub));
    packets.send(vec![0x42; 1120], peer).unwrap();
    let mut received = [0; 1120];
    assert_eq!(
        client
            .datagrams()
            .unwrap()
            .read(&mut received, Duration::from_secs(2))
            .unwrap()
            .0,
        1120
    );
    assert_eq!(received, [0x42; 1120]);
    send_msg(&client, C_PING, b"v6");
    assert_eq!(message(&server, C_PING), b"v6");
}

#[test]
fn unreachable_ipv6_cannot_hold_up_the_verified_ipv4_path() {
    let (host, viewer, host_id, viewer_id) = signaling_pair();
    let (hub, a, b, server) = p2p_tests::mock_meeting();
    // Both peers advertise a black hole as their alternate. The real
    // v4 lookup must run at the same time, not after a v6 timeout.
    let silent = UdpSocket::bind("[::1]:0").unwrap();
    let sockets = || direct::Sockets {
        primary: local(),
        mapped: Some(silent.local_addr().unwrap()),
        v6: Some(Arc::new(UdpSocket::bind("[::1]:0").unwrap())),
    };
    let left = sockets();
    let right = sockets();
    let started = Instant::now();
    let accept = thread::spawn(move || {
        direct::establish(
            host,
            Ticket::new(&a).unwrap(),
            hub,
            &host_id,
            true,
            &AtomicBool::new(false),
            left,
            0,
        )
    });
    let client = direct::establish(
        viewer,
        Ticket::new(&b).unwrap(),
        hub,
        &viewer_id,
        false,
        &AtomicBool::new(false),
        right,
        0,
    )
    .unwrap();
    let host = accept.join().unwrap().unwrap();
    server.join().unwrap();
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(host.datagrams().unwrap().peer().is_ipv4());
    send_msg(&client, C_PING, b"v4");
    assert_eq!(message(&host, C_PING), b"v4");
}

#[test]
fn hole_punch_uses_a_live_alternate_when_the_main_mapping_never_arrives() {
    let (host, viewer, host_id, viewer_id) = signaling_pair();
    let blackhole = local();
    let hub = blackhole.local_addr().unwrap();
    let s = local();
    let addr = s.local_addr().unwrap();
    let accept = thread::spawn(move || {
        direct::negotiate(
            host,
            Ticket::new(&[1; 48]).unwrap(),
            hub,
            &host_id,
            true,
            &AtomicBool::new(false),
            Some(s),
            Some(addr),
        )
    });
    let client = direct::negotiate(
        viewer,
        Ticket::new(&[2; 48]).unwrap(),
        hub,
        &viewer_id,
        false,
        &AtomicBool::new(false),
        Some(local()),
        None,
    )
    .unwrap();
    let server = accept.join().unwrap().unwrap();
    assert_eq!(client.datagrams().unwrap().peer(), addr);
    send_msg(&server, H_AUDIO, &[1; 512]);
    assert_eq!(message(&client, H_AUDIO), vec![1; 512]);
}

#[test]
fn cancelled_match_does_not_wait_for_an_offer_or_send_credentials() {
    let (host, viewer, host_id, _) = signaling_pair();
    let closed = AtomicBool::new(true);
    let res = direct::negotiate(
        host,
        Ticket::new(&[1; 48]).unwrap(),
        local().local_addr().unwrap(),
        &host_id,
        true,
        &closed,
        Some(local()),
        None,
    );
    assert_eq!(res.err().as_deref(), Some("连接已取消"));
    assert!(viewer
        .read_exact_timeout(1, Some(Duration::from_secs(1)))
        .is_err());
}

#[test]
fn mapped_ports_work_for_a_second_direct_session() {
    let a = local();
    let b = local();
    for _ in 0..2 {
        let (host, viewer, _) = quic_pair_on(a.clone(), b.clone());
        assert_eq!(host.datagrams().unwrap().peer(), b.local_addr().unwrap());
        assert_eq!(
            viewer.channel.datagrams().unwrap().peer(),
            a.local_addr().unwrap()
        );
        host.send(b"check");
        assert_eq!(
            viewer
                .channel
                .read_exact_timeout(5, Some(Duration::from_secs(2)))
                .unwrap(),
            b"check"
        );
        viewer.close();
        drop(viewer);
        drop(host);
        wait_for(|| Arc::strong_count(&a) == 1 && Arc::strong_count(&b) == 1);
    }
}

#[test]
fn direct_streams_survive_match_shutdown_and_preserve_file_order() {
    let (host, viewer, _) = quic_pair();
    let client = &viewer.channel;
    client.write_u32(VERSION);
    assert_eq!(host.read_u32().unwrap(), VERSION);
    host.write_u8(GRANT_CONTROL);
    assert_eq!(client.read_u8().unwrap(), GRANT_CONTROL);
    for (kind, body) in [
        (H_INFO, vec![0; 16]),
        (H_AUDIO, vec![8; 512]),
        (H_CLIP, vec![4; 160_000]),
        (H_VIDEO, vec![2; 512_000]),
        (H_PING, vec![3; 8]),
    ] {
        send_msg(&host, kind, &body);
        assert_eq!(message(client, kind), body);
    }
    // File control signals share the control stream; bulk FILE_CHUNK / FILE_DONE
    // records travel on their own directional low-priority file streams and
    // never appear in the control/video `recv_msg` queue.
    send_msg(client, FILE_OFFER, b"offer-up");
    assert_eq!(message(&host, FILE_OFFER), b"offer-up");
    send_msg(&host, FILE_DECISION, b"decision-down");
    assert_eq!(message(client, FILE_DECISION), b"decision-down");
    for i in 0..24u8 {
        assert!(client.send_file_msg(FILE_CHUNK, &vec![i; 65540]).is_ok());
        send_msg(client, C_PING, &[i]);
    }
    assert!(client.send_file_msg(FILE_DONE, b"done-up").is_ok());
    send_msg(client, C_CLIP, b"direct");
    let mut ping = 0u8;
    for _ in 0..25 {
        let (kind, data) = read_message(&host);
        match kind {
            C_PING => {
                assert_eq!(data, [ping]);
                ping += 1;
            }
            C_CLIP => assert_eq!(data, b"direct"),
            other => panic!("unexpected control record type {}", other),
        }
    }
    assert_eq!(ping, 24);
    for i in 0..24u8 {
        let (kind, data) = tls::recv_file_msg(&host, Some(Duration::from_secs(3))).unwrap();
        assert_eq!(kind, FILE_CHUNK);
        assert_eq!(data, vec![i; 65540]);
    }
    assert_eq!(
        tls::recv_file_msg(&host, Some(Duration::from_secs(3))).unwrap(),
        (FILE_DONE, b"done-up".to_vec())
    );
    // Reverse bulk direction uses the separate down lane.
    assert!(host.send_file_msg(FILE_CHUNK, b"host-to-viewer").is_ok());
    assert_eq!(
        tls::recv_file_msg(client, Some(Duration::from_secs(3))).unwrap(),
        (FILE_CHUNK, b"host-to-viewer".to_vec())
    );
    // Reliable video stream still flows on its own lane without file bytes.
    send_msg(&host, H_VIDEO_STREAM, b"video-frame");
    assert_eq!(message(client, H_VIDEO_STREAM), b"video-frame");
    viewer.close();
    wait_for(|| host.is_closed());
}

#[test]
fn missing_ticket_and_old_client_cannot_start_relay_session() {
    let (host, viewer, host_id, _) = signaling_pair();
    let hub = local().local_addr().unwrap();
    assert!(direct::connect(host, None, hub, &host_id, true, &AtomicBool::new(false)).is_err());
    wait_for(|| viewer.is_closed());
    let (host, viewer, host_id, _) = signaling_pair();
    viewer.send(&[0; 100]);
    let setup = direct::negotiate(
        host,
        Ticket::new(&[1; 48]).unwrap(),
        hub,
        &host_id,
        true,
        &AtomicBool::new(false),
        Some(local()),
        None,
    );
    assert!(setup.is_err());
    wait_for(|| viewer.is_closed());
}

#[test]
fn direct_connection_rejects_a_different_viewer_certificate() {
    let (host, viewer, host_id, _) = signaling_pair();
    let other = Identity::ephemeral().unwrap();
    let wrong_id = TlsIdentity {
        cert: other.cert_der,
        key: other.key_der,
    };
    let a = local();
    let b = local();
    let addr = a.local_addr().unwrap();
    let peer = b.local_addr().unwrap();
    let accept = thread::spawn(move || {
        host.direct(
            a,
            peer,
            true,
            &host_id,
            [1; 32],
            [2; 32],
            &AtomicBool::new(false),
        )
    });
    let client = viewer.direct(
        b,
        addr,
        false,
        &wrong_id,
        [2; 32],
        [1; 32],
        &AtomicBool::new(false),
    );
    assert_eq!(
        accept.join().unwrap().err().as_deref(),
        Some("直连设备身份不匹配")
    );
    assert!(client.is_err());
}

#[test]
fn competing_connection_cannot_tear_down_the_active_host() {
    let (live, client) = channel_pair();
    let (incoming, contender) = channel_pair();
    let owner = Arc::new(HostHandle::test_only());
    *owner.channel.lock().unwrap() = Some(live.clone());
    let _occupied = HOST_SLOT.lock().unwrap();
    let mut request = VERSION.to_le_bytes().to_vec();
    request.extend_from_slice(owner.gate.state().0.as_bytes());
    contender.channel.send(&request);
    run_host_session(
        Arc::try_unwrap(incoming).ok().unwrap(),
        "loopback".into(),
        owner.gate.clone(),
        Arc::new(Identity::ephemeral().unwrap()),
        owner.stop.clone(),
        owner.clone(),
        None,
    );
    assert!(owner
        .channel
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|ch| Arc::ptr_eq(ch, &live)));
    live.send(b"ok");
    assert_eq!(
        client
            .channel
            .read_exact_timeout(2, Some(Duration::from_secs(2)))
            .unwrap(),
        b"ok"
    );
    owner.stop();
    assert!(live.is_closed());
}
fn local() -> Arc<UdpSocket> {
    Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap())
}
fn message(ch: &Channel, want: u32) -> Vec<u8> {
    let (kind, payload) = read_message(ch);
    assert_eq!(kind, want);
    payload
}
fn read_message(ch: &Channel) -> (u32, Vec<u8>) {
    let read = |n| {
        ch.read_exact_timeout(n, Some(Duration::from_secs(3)))
            .unwrap()
    };
    let header = read(8);
    let kind = u32::from_le_bytes(header[..4].try_into().unwrap());
    let len = u32::from_le_bytes(header[4..].try_into().unwrap());
    (kind, if len == 0 { vec![] } else { read(len as usize) })
}

fn wait_for(check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !check() {
        assert!(Instant::now() < deadline, "condition not met within timeout");
        thread::sleep(Duration::from_millis(5));
    }
}

fn recorded(input: &udp_input::HostInput) -> Vec<InputEvent> {
    input.recorded.lock().unwrap().clone().unwrap_or_default()
}

#[test]
fn moves_are_latest_wins_and_drop_stale_or_out_of_order_packets() {
    let input = udp_input::HostInput::new_recorder(true);
    assert!(input.apply_datagram(&udp_input::encode_move_plain(5, 100, 200)));
    assert!(!input.apply_datagram(&udp_input::encode_move_plain(3, 10, 20)));
    assert!(!input.apply_datagram(&udp_input::encode_move_plain(4, 30, 40)));
    // Newer move arrives via reliable fallback stream: still monotonic by seq.
    let mut wire6 = Vec::new();
    wire6.extend_from_slice(&6u32.to_le_bytes());
    wire6.extend_from_slice(&300i32.to_le_bytes());
    wire6.extend_from_slice(&400i32.to_le_bytes());
    input.apply_move_message(&wire6);
    input.apply_move_message(&wire6); // duplicate
    assert!(!input.apply_datagram(b"garbage-packet-not-a-move-!!"));
    input.set_enabled(false);
    input.apply_datagram(&udp_input::encode_move_plain(99, 500, 600));

    let got = recorded(&input);
    assert_eq!(
        got,
        vec![
            InputEvent::new(EventKind::Move, 0, 100, 200),
            InputEvent::new(EventKind::Move, 0, 300, 400),
        ]
    );
    assert_eq!(input.recorded.lock().unwrap().as_ref().map(|v| v.len()), Some(2));
}

#[test]
fn discrete_batches_carry_click_position_and_keep_reliable_order() {
    let (ch, mut ctx) = channel_pair();
    ctx.control = true;
    let host_input = udp_input::HostInput::new_recorder(true);
    // Move without direct UDP path falls back to reliable C_MOVE (sent on 4ms tick).
    ctx.send_cmd(EventKind::Move, 12_345, 23_456);
    let (mk, mp) = read_message(&ch);
    assert_eq!(mk, C_MOVE);
    host_input.apply_move_message(&mp);

    ctx.send_cmd(EventKind::Press, 0, 0);
    ctx.send_cmd(EventKind::Release, 0, 0);
    ctx.send_cmd(EventKind::KeyDown, 65, 0);
    ctx.send_cmd(EventKind::KeyUp, 65, 0);
    ctx.send_cmd(EventKind::Text, '中' as i32, 0);

    let deadline = Instant::now() + Duration::from_secs(3);
    while recorded(&host_input).len() < 6 && Instant::now() < deadline {
        let (kind, payload) = read_message(&ch);
        if kind == C_CMD {
            host_input.apply_batch(&payload);
        } else if kind == C_MOVE {
            host_input.apply_move_message(&payload);
        }
    }
    let got = recorded(&host_input);
    assert_eq!(got.len(), 6, "unexpected events: {got:?}");
    assert_eq!(got[0].kind, EventKind::Move);
    assert_eq!(got[1], InputEvent::new(EventKind::Press, 0, got[0].x, got[0].y));
    assert_eq!(got[2], InputEvent::new(EventKind::Release, 0, got[0].x, got[0].y));
    assert_ne!(got[1].x, 0);
    assert_eq!(got[3], InputEvent::new(EventKind::KeyDown, 65, 0, 0));
    assert_eq!(got[4], InputEvent::new(EventKind::KeyUp, 65, 0, 0));
    assert_eq!(got[5], InputEvent::new(EventKind::Text, '中' as i32, 0, 0));
    ctx.close();
    ch.close();
}

#[test]
fn latest_wins_moves_flow_over_quic_datagrams_without_ack_traffic() {
    let (ch, ctx, _relay) = quic_pair();
    let host_dg = ch.datagrams().unwrap();
    let viewer_dg = ctx.channel.datagrams().unwrap();
    let host_addr = viewer_dg.peer();
    let key: [u8; 32] = rand::random();
    let sender = Arc::new(P2pSender::new(viewer_dg, host_addr, key));
    ctx.input.set_direct(Some(sender));

    let mut ctx_mut = ctx;
    ctx_mut.control = true;
    let ctx = Arc::new(ctx_mut);
    let host_input = Arc::new(udp_input::HostInput::new_recorder(true));
    let hi = host_input.clone();
    let key_read = key;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_r = stop.clone();
    let (done_tx, done_rx) = mpsc::channel::<Vec<u8>>();
    let reader = thread::spawn(move || {
        let boxed = PacketBox::new(key_read);
        let mut buf = [0u8; UDP_PACKET_MAX];
        while !stop_r.load(Ordering::Relaxed) {
            if let Ok((n, _)) = host_dg.read(&mut buf, Duration::from_millis(50)) {
                if let Some((_serial, plain)) = boxed.open(&buf[..n]) {
                    if hi.apply_datagram(&plain) {
                        let _ = done_tx.send(plain);
                    }
                }
            }
        }
    });

    for i in 1..=40i32 {
        ctx.send_cmd(EventKind::Move, i * 1000, i * 1000);
    }
    // Last position must arrive promptly without needing any further events.
    let mut got_last = None;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Ok(_plain) = done_rx.recv_timeout(Duration::from_millis(50)) {
            if let Some(ev) = recorded(&host_input).last().copied() {
                if ev.x == ctx.views.wire(40 * 1000, 40 * 1000).0 {
                    got_last = Some(ev);
                    break;
                }
            }
        }
    }
    got_last.expect("latest position arrived over quic datagrams");
    let list = recorded(&host_input);
    for pair in list.windows(2) {
        // Wire coordinates for monotonic input sequence never decrease.
        assert!(pair[0].x <= pair[1].x, "out-of-order move applied: {pair:?}");
    }
    stop.store(true, Ordering::Relaxed);
    reader.join().unwrap();
    ctx.input.set_direct(None);
    ctx.close();
    ch.close();
}

#[test]
fn adaptive_video_fallback_keeps_the_input_sender_alive() {
    let (ch, _ctx) = channel_pair();
    let relay = local();
    let host = local();
    let sender = Arc::new(P2pSender::new(
        host.clone(),
        relay.local_addr().unwrap(),
        rand::random(),
    ));
    let path = Arc::new(P2pShared::new(
        rand::random(),
        relay.local_addr().unwrap(),
        ch.clone(),
        Arc::new(AtomicBool::new(false)),
        None,
    ));
    path.adaptive.store(true, Ordering::Release);
    path.route.lock().unwrap().sender = Some(sender);
    path.fallback("reorder grace");
    let route = path.route.lock().unwrap();
    assert!(route.sender.is_some());
    assert!(route.video_paused);
    assert!(route.retry.is_some());
    assert!(!route.stopped);
    ch.close();
}
#[test]
fn delayed_viewer_learns_source_then_confirms_full_size_probe() {
    let (ch, ctx) = channel_pair();
    let relay = local();
    let hub = relay.local_addr().unwrap();
    let host = local();
    let viewer = local();
    let stale = local();
    let learned = viewer.local_addr().unwrap();
    let invalid = stale.local_addr().unwrap();
    let host_addr = host.local_addr().unwrap();
    let key = rand::random();
    let stop = Arc::new(AtomicBool::new(false));
    let path = Arc::new(P2pShared::new(key, hub, ch.clone(), stop.clone(), None));
    let reader = path.clone();
    let worker =
        thread::spawn(move || reader.probe_loop(host, invalid, true, Duration::from_secs(3)));
    // Intentionally lose the initial burst. No switch on TCP readiness alone.
    path.receive(C_UDP_READY, &[]);
    path.receive(C_UDP_READY, &[0; TOKEN]);
    thread::sleep(Duration::from_millis(360));
    assert!(path.sender().is_none());
    let tx = RenderQueue::new(ctx.channel.clone());
    let rx = tx.clone();
    let status = Arc::new(ViewerPath::default());
    let state = status.clone();
    let thread =
        thread::spawn(move || receive_video(viewer, host_addr, hub, key, &ctx, &tx, &state, true));
    let answer = message(&ch, C_UDP_READY);
    assert_eq!(answer.len(), TOKEN);
    assert!(path.sender().is_none());
    path.receive(C_UDP_READY, &answer);
    let deadline = Instant::now() + Duration::from_secs(2);
    let sender = loop {
        if let Some(s) = path.sender() {
            break s;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(*sender.peer.lock().unwrap(), learned);
    assert!(!status.received.load(Ordering::Acquire));
    let data = vec![42; 12_000];
    sender.send_frame(60, 100, &data, 30_000_000).unwrap();
    let frame = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(frame.p2p && frame.data == data && frame.stamp == 100);
    // Frame arriving before the TLS switch event is still a valid first frame.
    status.switched.store(true, Ordering::Release);
    assert!(status.received.load(Ordering::Acquire));
    status.stopped.store(true, Ordering::Release);
    stop.store(true, Ordering::Release);
    ch.close();
    worker.join().unwrap();
    thread.join().unwrap();
}
#[test]
fn udp_blocked_keeps_relay_and_late_ack_cannot_enable_sender() {
    let (ch, ctx) = channel_pair();
    let relay = local();
    let dead = local();
    let host = local();
    let path = Arc::new(P2pShared::new(
        rand::random(),
        relay.local_addr().unwrap(),
        ch.clone(),
        Arc::new(AtomicBool::new(false)),
        None,
    ));
    let addr = dead.local_addr().unwrap();
    let p = path.clone();
    let t = thread::spawn(move || p.probe_loop(host, addr, true, Duration::from_millis(330)));
    send_msg(&ch, H_VIDEO, b"tcp-in-flight");
    assert_eq!(message(&ctx.channel, H_VIDEO), b"tcp-in-flight");
    t.join().unwrap();
    assert_eq!(message(&ctx.channel, H_UDP_STOP), b"");
    assert!(path.sender().is_none());
    let token = path.route.lock().unwrap().probes[0].1;
    path.receive(C_UDP_READY, &token);
    assert!(path.route.lock().unwrap().verified.is_none());
    send_msg(&ch, H_VIDEO, b"tcp-continues");
    assert_eq!(message(&ctx.channel, H_VIDEO), b"tcp-continues");
    ctx.close();
    ch.close();
}
#[test]
fn watchdog_distinguishes_idle_desktop_from_missing_video() {
    let now = Instant::now();
    let at = |s| now + Duration::from_secs(s);
    let mut p = Progress::new(now);
    p.announced(now, 1);
    p.last_packet = at(4);
    assert!(!p.stalled(at(4)));
    assert!(p.stalled(at(5)));
    p.complete(at(5), 1);
    p.announced(at(18), 1);
    p.last_packet = at(18);
    assert!(!p.stalled(at(18)));
    p.announced(at(19), 2);
    p.last_packet = at(21);
    assert!(p.stalled(at(21)));
    p.complete(at(22), 2);
    assert!(p.stalled(at(25)));
}
#[test]
fn discard_unusable_mapped_endpoint() {
    let relay = "203.0.113.51:46371".parse().unwrap();
    for a in [
        "127.0.0.1:2000",
        "0.0.0.0:2020",
        "224.0.1.1:2323",
        "192.168.1.1:46372",
        "203.0.113.51:46371",
        "[::1]:1234",
    ] {
        assert!(parse_endpoint(a.as_bytes(), relay).is_none());
    }
    assert!(parse_endpoint(b"203.0.113.52:46372", relay).is_some());
    assert!(parse_endpoint(b"[2606:4700::1]:46372", relay).is_some());
    for bad in [
        "[::ffff:127.0.0.1]:2000",
        "[fc00::1]:2000",
        "[fe80::1]:2000",
        "[2001:db8::1]:2000",
        "[ff02::1]:2000",
        "[2606:4700::1]:22",
        "[2606:4700::1%1]:2000",
    ] {
        assert!(parse_endpoint(bad.as_bytes(), relay).is_none());
    }
}

// ---------------- Real-transport bidirectional file transfer ----------------
// These exercise `file_transfer::start` and its real worker threads over real
// QUIC (4 lanes) and LAN TLS channels, with session-equivalent control pumps.

use crate::file_transfer::{self, BridgeConfig, FileEvent, IncomingOffer};

struct LiveFilePeer {
    channel: Arc<Channel>,
    handle: file_transfer::FileHandle,
    offers: Arc<Mutex<Vec<IncomingOffer>>>,
    accepted: Arc<Mutex<Vec<u64>>>,
    events: Arc<Mutex<Vec<FileEvent>>>,
    other: Arc<Mutex<Vec<(u32, Vec<u8>)>>>,
    stop: Arc<AtomicBool>,
    pump: Option<thread::JoinHandle<()>>,
}

impl LiveFilePeer {
    fn start(
        channel: Arc<Channel>,
        is_host: bool,
        save_root: std::path::PathBuf,
    ) -> Self {
        fs::create_dir_all(&save_root).unwrap();
        let offers = Arc::new(Mutex::new(Vec::new()));
        let accepted = Arc::new(Mutex::new(Vec::new()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let other = Arc::new(Mutex::new(Vec::new()));
        let of2 = offers.clone();
        let ev2 = events.clone();
        let handle = file_transfer::start(
            channel.clone(),
            is_host,
            BridgeConfig {
                save_root,
                offer_timeout: Duration::from_secs(25),
                stall_timeout: Duration::from_secs(20),
            },
            Arc::new(move |offer, _h| {
                // Non-blocking UI callback equivalent: queue for the "human".
                of2.lock().unwrap().push(offer);
            }),
            Arc::new(move |ev| ev2.lock().unwrap().push(ev)),
        );
        let ch_c = channel.clone();
        let fh = handle.clone();
        let other_c = other.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = stop.clone();
        let pump = thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match tls::recv_msg(&ch_c) {
                    Ok((kind, data)) => {
                        if is_file_msg(kind) {
                            fh.forward_net(kind, data);
                        } else {
                            other_c.lock().unwrap().push((kind, data));
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            channel,
            handle,
            offers,
            accepted,
            events,
            other,
            stop,
            pump: Some(pump),
        }
    }

    fn accept_first(&self) -> u64 {
        let mut found = None;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            {
                let offers = self.offers.lock().unwrap();
                let acc = self.accepted.lock().unwrap();
                if let Some(o) = offers.iter().find(|o| !acc.contains(&o.transfer_id)) {
                    found = Some(o.transfer_id);
                }
            }
            if found.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let id = found.expect("timed out waiting for incoming file offer");
        self.accepted.lock().unwrap().push(id);
        self.handle.respond(id, true);
        id
    }

    fn finish_dir(&self, dir: file_transfer::Direction, ok: bool) -> usize {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| matches!(e, FileEvent::Finished { direction, ok: v, .. } if *v == ok && *direction == dir))
            .count()
    }

    fn last_saved_dir(&self) -> Option<std::path::PathBuf> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|e| match e {
                FileEvent::Finished { ok: true, saved_dir, .. } => saved_dir.clone(),
                _ => None,
            })
    }

    fn close(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.channel.close();
        self.handle.shutdown();
        if let Some(t) = self.pump.take() {
            let _ = t.join();
        }
    }
}

impl Drop for LiveFilePeer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.channel.close();
        self.handle.shutdown();
        if let Some(t) = self.pump.take() {
            let _ = t.join();
        }
    }
}

fn patterned(len: usize, seed: u8) -> Vec<u8> {
    let mut v = Vec::with_capacity(len);
    let mut s = seed as u32 + 7;
    for _ in 0..len {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        v.push((s >> 24) as u8);
    }
    v
}

#[test]
fn quic_live_file_transfer_both_ways_request_pull_and_video_isolation() {
    let tmp = std::env::temp_dir().join(format!("adou-live-quic-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let (host_ch, viewer_ctx, _) = quic_pair();
    assert!(host_ch.datagrams().is_some() && viewer_ctx.channel.datagrams().is_some());
    let viewer_ch = viewer_ctx.channel.clone();

    let host_peer = LiveFilePeer::start(host_ch.clone(), true, tmp.join("host_save"));
    let viewer_peer = LiveFilePeer::start(viewer_ch.clone(), false, tmp.join("viewer_save"));

    // Folder tree + extra multi-megabyte file to send viewer -> host.
    let folder = tmp.join("项目资料");
    fs::create_dir_all(folder.join("sub")).unwrap();
    let big_a = patterned(5 * 1024 * 1024 + 77, 1);
    let big_b = patterned(3 * 1024 * 1024 + 913, 2);
    fs::write(folder.join("sub/data.bin"), &big_a).unwrap();
    fs::write(folder.join("sub/empty.txt"), b"").unwrap();
    fs::write(folder.join("说明.txt"), "双向传输测试内容".as_bytes()).unwrap();
    let single = tmp.join("single.dat");
    fs::write(&single, &big_b).unwrap();

    viewer_peer
        .handle
        .send_paths(vec![folder.clone(), single.clone()]);

    // Concurrent video + ping traffic on non-file lanes while files transfer.
    let host_v = host_ch.clone();
    let video_tx = thread::spawn(move || {
        for seq in 0..240u32 {
            let mut frame = Vec::with_capacity(1012);
            frame.extend_from_slice(&seq.to_le_bytes());
            frame.extend_from_slice(&vec![(seq % 251) as u8; 1008]);
            send_msg(&host_v, H_VIDEO_STREAM, &frame);
            send_msg(&host_v, C_PING, &seq.to_le_bytes());
            thread::sleep(Duration::from_millis(3));
        }
    });

    let offer_id = host_peer.accept_first();
    {
        let offers = host_peer.offers.lock().unwrap();
        assert_eq!(offers[0].transfer_id, offer_id);
        assert_eq!(offers[0].files.len(), 4, "3 nested files + 1 standalone file");
        assert!(offers[0].files.iter().any(|(r, s)| r.ends_with("项目资料/sub/empty.txt") && *s == 0));
    }

    let deadline = Instant::now() + Duration::from_secs(45);
    while (host_peer.finish_dir(file_transfer::Direction::Receive, true) == 0
        || viewer_peer.finish_dir(file_transfer::Direction::Send, true) == 0)
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(host_peer.finish_dir(file_transfer::Direction::Receive, true), 1, "host receive finished ok: {:?}", host_peer.events.lock().unwrap());
    assert_eq!(viewer_peer.finish_dir(file_transfer::Direction::Send, true), 1, "viewer send finished ok: {:?}", viewer_peer.events.lock().unwrap());

    let recv_dir = host_peer.last_saved_dir().unwrap();
    assert_eq!(fs::read(folder.join("sub/data.bin")).unwrap(), big_a);
    assert_eq!(fs::read(recv_dir.join("项目资料/sub/data.bin")).unwrap(), big_a);
    assert_eq!(fs::read(recv_dir.join("项目资料/sub/empty.txt")).unwrap(), b"");
    assert_eq!(
        fs::read_to_string(recv_dir.join("项目资料/说明.txt")).unwrap(),
        "双向传输测试内容"
    );
    assert_eq!(fs::read(recv_dir.join("single.dat")).unwrap(), big_b);
    let dirs: Vec<_> = fs::read_dir(&tmp.join("host_save")).unwrap().collect();
    assert_eq!(dirs.len(), 1, "exactly one dedicated receive folder created");

    // Pull flow: host asks viewer for files; viewer responds by sending a file.
    let reply_file = tmp.join("回传给请求方.bin");
    let reply_bytes = patterned(2 * 1024 * 1024 + 3, 9);
    fs::write(&reply_file, &reply_bytes).unwrap();
    host_peer.handle.request_files();
    let req_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let got = viewer_peer
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, FileEvent::PeerRequestedFiles));
        if got {
            break;
        }
        assert!(Instant::now() < req_deadline, "viewer never received PeerRequestedFiles");
        thread::sleep(Duration::from_millis(10));
    }
    viewer_peer.handle.send_paths(vec![reply_file]);
    host_peer.accept_first();
    let deadline = Instant::now() + Duration::from_secs(30);
    while (host_peer.finish_dir(file_transfer::Direction::Receive, true) < 2
        || viewer_peer.finish_dir(file_transfer::Direction::Send, true) < 2)
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(host_peer.finish_dir(file_transfer::Direction::Receive, true), 2);
    assert_eq!(viewer_peer.finish_dir(file_transfer::Direction::Send, true), 2);
    let pull_dir = host_peer.last_saved_dir().unwrap();
    assert_ne!(pull_dir, recv_dir);
    assert_eq!(fs::read(pull_dir.join("回传给请求方.bin")).unwrap(), reply_bytes);

    // Direct reverse push: host -> viewer (host's `down` lane 3).
    let down_file = tmp.join("host_down.dat");
    let down_bytes = patterned(1536 * 1024 + 11, 4);
    fs::write(&down_file, &down_bytes).unwrap();
    host_peer.handle.send_paths(vec![down_file]);
    viewer_peer.accept_first();
    let deadline = Instant::now() + Duration::from_secs(30);
    while (host_peer.finish_dir(file_transfer::Direction::Send, true) < 1
        || viewer_peer.finish_dir(file_transfer::Direction::Receive, true) < 1)
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(host_peer.finish_dir(file_transfer::Direction::Send, true), 1);
    assert_eq!(viewer_peer.finish_dir(file_transfer::Direction::Receive, true), 1);
    assert_eq!(fs::read(viewer_peer.last_saved_dir().unwrap().join("host_down.dat")).unwrap(), down_bytes);

    video_tx.join().unwrap();
    // Every video frame and ping sent on other lanes arrived intact and in order.
    {
        let other = viewer_peer.other.lock().unwrap();
        let vids: Vec<&Vec<u8>> = other.iter().filter(|(k, _)| *k == H_VIDEO_STREAM).map(|(_, b)| b).collect();
        let pings: Vec<&Vec<u8>> = other.iter().filter(|(k, _)| *k == C_PING).map(|(_, b)| b).collect();
        assert_eq!(vids.len(), 240, "all video frames received, none dropped or mixed with files");
        assert_eq!(pings.len(), 240);
        for (i, (v, p)) in vids.iter().zip(&pings).enumerate() {
            assert_eq!(u32::from_le_bytes(v[..4].try_into().unwrap()), i as u32);
            assert_eq!(u32::from_le_bytes(p[..4].try_into().unwrap()), i as u32);
        }
    }

    host_peer.close();
    viewer_peer.close();
    viewer_ctx.close();
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn tls_live_file_transfer_both_ways_and_cancel_cleanup_reuse() {
    let tmp = std::env::temp_dir().join(format!("adou-live-tls-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let (host_ch, viewer_ch, _, _) = signaling_pair();
    let host_ch = Arc::new(host_ch);
    let viewer_ch = Arc::new(viewer_ch);
    assert!(host_ch.datagrams().is_none(), "LAN signaling pair uses TLS stream");

    let host_peer = LiveFilePeer::start(host_ch.clone(), true, tmp.join("host_save"));
    let viewer_peer = LiveFilePeer::start(viewer_ch.clone(), false, tmp.join("viewer_save"));

    let f1 = tmp.join("tls_a.bin");
    let b1 = patterned(4 * 1024 * 1024 + 19, 11);
    fs::write(&f1, &b1).unwrap();
    viewer_peer.handle.send_paths(vec![f1]);
    host_peer.accept_first();
    let deadline = Instant::now() + Duration::from_secs(30);
    while (host_peer.finish_dir(file_transfer::Direction::Receive, true) < 1
        || viewer_peer.finish_dir(file_transfer::Direction::Send, true) < 1)
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fs::read(host_peer.last_saved_dir().unwrap().join("tls_a.bin")).unwrap(), b1);

    let f2 = tmp.join("tls_reverse.bin");
    let b2 = patterned(2 * 1024 * 1024 + 5, 12);
    fs::write(&f2, &b2).unwrap();
    host_peer.handle.send_paths(vec![f2]);
    viewer_peer.accept_first();
    let deadline = Instant::now() + Duration::from_secs(30);
    while (host_peer.finish_dir(file_transfer::Direction::Send, true) < 1
        || viewer_peer.finish_dir(file_transfer::Direction::Receive, true) < 1)
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fs::read(viewer_peer.last_saved_dir().unwrap().join("tls_reverse.bin")).unwrap(), b2);

    // Cancel mid-transfer: partial receive directory must be deleted on receiver.
    let big = tmp.join("tls_cancel_big.bin");
    fs::write(&big, patterned(48 * 1024 * 1024, 21)).unwrap();
    viewer_peer.handle.send_paths(vec![big.clone()]);
    host_peer.accept_first();
    // Wait until receiver has written at least some bytes, then cancel.
    let cancel_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let started_receiving = host_peer
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, FileEvent::Progress { done_bytes, .. } if *done_bytes > 0));
        if started_receiving {
            break;
        }
        if Instant::now() >= cancel_deadline {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    host_peer.handle.cancel();
    let deadline = Instant::now() + Duration::from_secs(15);
    while (host_peer.finish_dir(file_transfer::Direction::Receive, false) < 1
        || viewer_peer.finish_dir(file_transfer::Direction::Send, false) < 1)
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(host_peer.finish_dir(file_transfer::Direction::Receive, true), 1, "cancelled transfer must never report ok=true on receiver");
    assert_eq!(viewer_peer.finish_dir(file_transfer::Direction::Send, true), 1, "cancelled transfer must never report ok=true on sender");
    assert_eq!(
        fs::read_dir(tmp.join("host_save")).unwrap().count(),
        1,
        "cancelled partial task directory removed; only the 1 earlier completed dir remains"
    );

    // Immediately reuse the same TLS channel for a fresh transfer: no stream desync.
    let small = tmp.join("after_cancel.txt");
    fs::write(&small, b"after cancel works".as_slice()).unwrap();
    viewer_peer.handle.send_paths(vec![small]);
    host_peer.accept_first();
    let deadline = Instant::now() + Duration::from_secs(20);
    while (host_peer.finish_dir(file_transfer::Direction::Receive, true) < 2
        || viewer_peer.finish_dir(file_transfer::Direction::Send, true) < 2)
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(host_peer.finish_dir(file_transfer::Direction::Receive, true), 2, "fresh transfer after cancel succeeds on TLS stream");
    assert_eq!(viewer_peer.finish_dir(file_transfer::Direction::Send, true), 2);
    let after_dir = host_peer.last_saved_dir().unwrap();
    assert_eq!(fs::read(after_dir.join("after_cancel.txt")).unwrap(), b"after cancel works");

    host_peer.close();
    viewer_peer.close();
    host_ch.close();
    viewer_ch.close();
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn fec_feedback_is_optional_and_bounded() {
    let (ch,_) = channel_pair();
    let path=Arc::new(P2pShared::new([0;32],local().local_addr().unwrap(),ch,Arc::new(AtomicBool::new(false)),None));
    path.receive(C_ADAPTIVE,b"FEC1\x03");
    assert_eq!(path.protection.load(Ordering::Relaxed),0);
    path.adaptive.store(true,Ordering::Release);
    for bad in [b"FEC1".as_slice(),b"FEC2\x02",b"FEC1\xff"]{
        path.receive(C_ADAPTIVE,bad);
        assert_eq!(path.protection.load(Ordering::Relaxed),0);
    }
    path.receive(C_ADAPTIVE,b"FEC1\x03");
    assert_eq!(path.protection.load(Ordering::Relaxed),3);
    path.receive(C_ADAPTIVE,b"FEC1\x00");
    assert_eq!(path.protection.load(Ordering::Relaxed),0);
}

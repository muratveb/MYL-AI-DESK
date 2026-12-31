use desk_core::{AuthPayload, ControlMessage, PROTOCOL_VERSION, SessionPermissions};
use desk_net::{DeskEndpoint, read_control_message, read_frame, write_control_message, write_frame};

#[tokio::test]
async fn quic_loopback_handshake_and_frame() {
    let host_ep = DeskEndpoint::bind([11u8; 32]).await.expect("host bind");
    let client_ep = DeskEndpoint::bind([22u8; 32]).await.expect("client bind");
    let host_hex = host_ep.endpoint_id_hex.clone();

    // Give endpoints a brief moment to discover local address
    let host_addr = host_ep.endpoint.addr();
    let host_task = tokio::spawn(async move {
        let conn = host_ep.accept().await.expect("accept conn");
        let (mut send, mut recv) = conn.accept_bi().await.expect("accept bi");
        let msg = read_control_message(&mut recv).await.expect("read hello");
        assert!(matches!(msg, ControlMessage::Hello { .. }));
        write_control_message(
            &mut send,
            &ControlMessage::HelloResponse {
                accepted: true,
                reason: None,
                host_id: "1234567890123456".into(),
                host_alias: Some("host@myldesk".into()),
                host_hostname: "HOST-PC".into(),
                monitors: vec![],
                permissions: SessionPermissions::default(),
            },
        )
        .await
        .expect("write response");

        let mut vid = conn.open_uni().await.expect("open uni");
        write_frame(&mut vid, 320, 180, 1000, &[0xFF, 0xD8, 0xAA, 0xBB, 0xFF, 0xD9])
            .await
            .expect("write frame");
        vid.finish().expect("finish uni");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    });

    // Connect using direct EndpointAddr (offline loopback, zero internet needed!)
    let conn = client_ep
        .endpoint
        .connect(host_addr, desk_core::ALPN)
        .await
        .expect("client connect");
    assert!(!host_hex.is_empty());

    let (mut send, mut recv) = conn.open_bi().await.expect("open bi");
    write_control_message(
        &mut send,
        &ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            caller_id: "9876543210987654".into(),
            caller_alias: Some("caller@myldesk".into()),
            caller_hostname: "CLIENT-PC".into(),
            auth: AuthPayload::Interactive,
            supports_cursor: true,
        },
    )
    .await
    .expect("write hello");

    let resp = read_control_message(&mut recv).await.expect("read resp");
    assert!(matches!(resp, ControlMessage::HelloResponse { accepted: true, .. }));

    let mut vid_recv = conn.accept_uni().await.expect("accept uni");
    let (hdr, bytes) = read_frame(&mut vid_recv).await.expect("read frame");
    assert_eq!(hdr.width, 320);
    assert_eq!(hdr.height, 180);
    assert_eq!(bytes, vec![0xFF, 0xD8, 0xAA, 0xBB, 0xFF, 0xD9]);

    host_task.await.expect("host task join");
}

#[tokio::test]
#[ignore]
async fn relay_pipelined_throughput_probe() {
    use std::time::{Duration, Instant};

    let mk = |seed: u8| async move {
        iroh::Endpoint::builder(iroh::endpoint::presets::N0)
            .secret_key(iroh::SecretKey::from_bytes(&[seed; 32]))
            .alpns(vec![desk_core::ALPN.to_vec()])
            .clear_ip_transports()
            .bind()
            .await
            .expect("bind")
    };
    let host_ep = mk(55).await;
    let client_ep = mk(66).await;
    let _ = tokio::time::timeout(Duration::from_secs(10), host_ep.online()).await;
    let _ = tokio::time::timeout(Duration::from_secs(10), client_ep.online()).await;
    let h_relay = host_ep.addr().relay_urls().next().expect("relay").clone();
    println!("RELAY={h_relay}");
    let host_id = host_ep.id();

    let host_task = tokio::spawn(async move {
        let conn = host_ep.accept().await.expect("accept").await.expect("conn");
        let mut vid = conn.open_uni().await.expect("uni");
        let chunk = vec![0xCDu8; 65_000];
        // Pipelined: 40 frames back-to-back (2.6 MB) to measure true relay ceiling
        for seq in 1u64..=40 {
            write_frame(&mut vid, 1920, 1080, seq, &chunk).await.expect("write");
        }
        let _ = vid.finish();
        tokio::time::sleep(Duration::from_secs(30)).await;
    });

    let addr = iroh::EndpointAddr::new(host_id).with_relay_url(h_relay);
    let conn = client_ep.connect(addr, desk_core::ALPN).await.expect("connect");
    let mut vid = conn.accept_uni().await.expect("accept uni");
    let t0 = Instant::now();
    let mut total = 0usize;
    for i in 1..=40 {
        let (_h, d) = read_frame(&mut vid).await.expect("read");
        total += d.len();
        if i % 10 == 0 {
            let s = t0.elapsed().as_secs_f64();
            println!(
                "PIPELINED frames={i} bytes={total} secs={s:.2} KBps={:.0}",
                total as f64 / 1024.0 / s
            );
        }
    }
    host_task.abort();
}

#[tokio::test]
#[ignore]
async fn relay_latency_probe() {
    use std::time::{Duration, Instant};

    // Force 100% relay-only (clear_ip_transports) to simulate Hospital FortiGate blocking UDP!
    let host_ep = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .secret_key(iroh::SecretKey::from_bytes(&[33u8; 32]))
        .alpns(vec![desk_core::ALPN.to_vec()])
        .clear_ip_transports()
        .bind()
        .await
        .expect("host bind");
    let client_ep = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .secret_key(iroh::SecretKey::from_bytes(&[44u8; 32]))
        .alpns(vec![desk_core::ALPN.to_vec()])
        .clear_ip_transports()
        .bind()
        .await
        .expect("client bind");

    let _ = tokio::time::timeout(Duration::from_secs(10), host_ep.online()).await;
    let _ = tokio::time::timeout(Duration::from_secs(10), client_ep.online()).await;
    let h_relay = host_ep.addr().relay_urls().next().expect("host relay").clone();
    let c_relay = client_ep.addr().relay_urls().next().expect("client relay").clone();
    println!("RELAY_ONLY HOST_RELAY={h_relay} CLIENT_RELAY={c_relay}");

    let host_id = host_ep.id();
    let host_task = tokio::spawn(async move {
        let conn = host_ep.accept().await.expect("accept").await.expect("conn");
        let (mut ctrl_send, mut ctrl_recv) = conn.accept_bi().await.expect("accept bi");
        let _ = ctrl_send.set_priority(10);
        let mut vid_send = conn.open_uni().await.expect("open uni");
        let _ = vid_send.set_priority(-10);

        let ack_notify = std::sync::Arc::new(tokio::sync::Notify::new());
        let ack_rx = std::sync::Arc::clone(&ack_notify);
        let vid_task = tokio::spawn(async move {
            let fake_jpeg = vec![0xABu8; 65_000];
            for seq in 1u64..=12 {
                let t0 = Instant::now();
                write_frame(&mut vid_send, 1920, 1080, seq, &fake_jpeg)
                    .await
                    .expect("write frame");
                let w_ms = t0.elapsed().as_millis();
                ack_rx.notified().await;
                let tot_ms = t0.elapsed().as_millis();
                println!("RELAY_FRAME seq={seq} write_ms={w_ms} ack_rtt_ms={tot_ms}");
            }
        });

        loop {
            match read_control_message(&mut ctrl_recv).await {
                Ok(ControlMessage::Ping { ts_ms }) => {
                    let _ = write_control_message(&mut ctrl_send, &ControlMessage::Pong { ts_ms }).await;
                }
                Ok(ControlMessage::FrameAck { .. }) => {
                    ack_notify.notify_one();
                }
                _ => break,
            }
        }
        vid_task.abort();
    });

    let addr = iroh::EndpointAddr::new(host_id).with_relay_url(h_relay);
    let conn = client_ep
        .connect(addr, desk_core::ALPN)
        .await
        .expect("connect via relay");
    let (mut ctrl_send, mut ctrl_recv) = conn.open_bi().await.expect("open bi");
    let _ = ctrl_send.set_priority(10);

    for i in 1..=3 {
        let t0 = Instant::now();
        write_control_message(&mut ctrl_send, &ControlMessage::Ping { ts_ms: i })
            .await
            .unwrap();
        let _ = read_control_message(&mut ctrl_recv).await.unwrap();
        println!("RELAY_IDLE_PING #{i} rtt_ms={}", t0.elapsed().as_millis());
    }

    let (tx, mut rx) = tokio::sync::mpsc::channel::<ControlMessage>(64);
    let tx_ack = tx.clone();
    let send_t = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if write_control_message(&mut ctrl_send, &m).await.is_err() {
                break;
            }
        }
    });
    let recv_t = tokio::spawn(async move {
        let t_base = Instant::now();
        while let Ok(ControlMessage::Pong { ts_ms }) = read_control_message(&mut ctrl_recv).await {
            let now_rel = t_base.elapsed().as_millis() as u64;
            println!("RELAY_LOADED_PONG rtt_ms={}", now_rel.saturating_sub(ts_ms));
        }
    });

    let mut vid_recv = conn.accept_uni().await.expect("accept uni");
    let t_base = Instant::now();
    let ping_t = tokio::spawn(async move {
        for _ in 0..8 {
            tokio::time::sleep(Duration::from_millis(350)).await;
            let now_rel = t_base.elapsed().as_millis() as u64;
            let _ = tx.send(ControlMessage::Ping { ts_ms: now_rel }).await;
        }
    });

    for _ in 0..12 {
        let (hdr, _data) = read_frame(&mut vid_recv).await.expect("read frame");
        let _ = tx_ack
            .send(ControlMessage::FrameAck { seq: hdr.ts_ms })
            .await;
    }

    let _ = ping_t.await;
    send_t.abort();
    recv_t.abort();
    host_task.abort();
}

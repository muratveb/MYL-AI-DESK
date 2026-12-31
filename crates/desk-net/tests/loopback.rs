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

use std::sync::Arc;
use std::time::{Duration, Instant};

use desk_core::{
    AuthPayload, ConnectTarget, ControlMessage, FRAME_CODEC_JPEG, FRAME_CODEC_JPEG_RECT,
    InputEvent, MonitorInfo, PROTOCOL_VERSION, QualityPreset, REASON_INVALID_PASSWORD_PREFIX,
    REASON_PASSWORD_REQUIRED, SessionPermissions, TransportKind, TrustedPeer,
    safety_fingerprint_from_pubkey,
};
use desk_net::{DeskEndpoint, read_control_message, read_frame, write_control_message};
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter};
use tokio::sync::{Mutex, mpsc};
use uuid::Uuid;

use crate::state::{AppState, now_ms};

#[derive(Debug, Clone, Serialize)]
pub struct SessionStarted {
    pub session_id: String,
    pub target: String,
    pub host_id: String,
    pub host_alias: Option<String>,
    pub host_hostname: String,
    pub fingerprint: String,
    pub monitors: Vec<MonitorInfo>,
    pub permissions: SessionPermissions,
    pub transport: TransportKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_ws_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_ws_token: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionStatsEvent {
    pub session_id: String,
    pub rtt_ms: u64,
    pub fps: f32,
    pub transport: TransportKind,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionClosedEvent {
    pub session_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionCursorEvent {
    pub session_id: String,
    pub cursor: String,
}

pub struct ClientSession {
    pub control_tx: mpsc::Sender<ControlMessage>,
    pub abort_handle: tokio::task::AbortHandle,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConnectErrorPayload {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_endpoint_id: Option<String>,
}

pub async fn connect_to_peer(
    state: Arc<AppState>,
    app: AppHandle,
    target_input: String,
    password: Option<String>,
    trust_override: bool,
    manual_consent: bool,
    frame_channel: Channel<InvokeResponseBody>,
) -> Result<SessionStarted, ConnectErrorPayload> {
    let target = ConnectTarget::parse(&target_input).map_err(|e| ConnectErrorPayload {
        code: "invalid_target".into(),
        message: e.to_string(),
        old_fingerprint: None,
        new_fingerprint: None,
        new_endpoint_id: None,
    })?;

    let ep = state.endpoint.lock().await.clone().ok_or_else(|| ConnectErrorPayload {
        code: "network_not_ready".into(),
        message: "P2P ağ motoru henüz başlatılmadı. Lütfen birkaç saniye bekleyin.".into(),
        old_fingerprint: None,
        new_fingerprint: None,
        new_endpoint_id: None,
    })?;

    let lan = state.lan.lock().await.clone().ok_or_else(|| ConnectErrorPayload {
        code: "network_not_ready".into(),
        message: "LAN keşif servisi hazır değil.".into(),
        old_fingerprint: None,
        new_fingerprint: None,
        new_endpoint_id: None,
    })?;

    let dir = state.directory.lock().await.clone();
    let registry_url = state.current_settings().registry_url;

    // Resolution order: 1) LAN cache (<10ms) -> 2) Registry DB -> 3) Pkarr HTTPS relays / DHT
    let resolved = match DeskEndpoint::resolve_target(&target, &lan, None).await {
        Ok(found) => found,
        Err(_) => {
            if let Some(reg_peer) =
                crate::registry::resolve_target(&registry_url, &target_input).await
            {
                if reg_peer.banned {
                    return Err(ConnectErrorPayload {
                        code: "banned".into(),
                        message: "Bu cihaz yönetici tarafından engellenmiş.".into(),
                        old_fingerprint: None,
                        new_fingerprint: None,
                        new_endpoint_id: None,
                    });
                }
                desk_net::ResolvedTarget {
                    endpoint_id: reg_peer.endpoint_id,
                    device_id: Some(reg_peer.device_id),
                    relay_url: reg_peer.relay_url,
                    direct_addrs: Vec::new(),
                    transport: TransportKind::P2p,
                }
            } else {
                DeskEndpoint::resolve_target(&target, &lan, dir.as_ref())
                    .await
                    .map_err(|e| {
                        let local_hint = state
                            .network_status
                            .read()
                            .ok()
                            .and_then(|st| {
                                if !st.online {
                                    Some(
                                        " (Bu bilgisayarda relay bağlantısı yok — 'Ağ Tanılama'ya bakın)"
                                            .to_string(),
                                    )
                                } else {
                                    st.last_error
                                        .as_ref()
                                        .filter(|_| !st.dht_published)
                                        .map(|err| format!(" (Yerel ağ uyarısı: {err})"))
                                }
                            })
                            .unwrap_or_default();
                        ConnectErrorPayload {
                            code: "not_found".into(),
                            message: format!("{e}{local_hint}"),
                            old_fingerprint: None,
                            new_fingerprint: None,
                            new_endpoint_id: None,
                        }
                    })?
            }
        }
    };
    let endpoint_id_hex = resolved.endpoint_id;
    let resolved_device_id = resolved.device_id;
    let mut relay_url = resolved.relay_url;
    let direct_addrs = resolved.direct_addrs;
    let mut transport = resolved.transport;

    // Enrich older LAN beacons (<= v0.2.9) that didn't advertise direct_addrs or relay_url.
    if transport == TransportKind::Lan
        && relay_url.is_none()
        && direct_addrs.is_empty()
        && !registry_url.trim().is_empty()
        && let Some(reg_peer) = crate::registry::resolve_target(&registry_url, &target_input).await
    {
        relay_url = reg_peer.relay_url;
    }

    let new_fp = hex::decode(&endpoint_id_hex)
        .map(|b| safety_fingerprint_from_pubkey(&b))
        .unwrap_or_else(|_| "???-???".into());

    // TOFU pinning check against encrypted local vault.
    let canonical_key = target.canonical_key();
    if !trust_override {
        let mismatch = state.vault.read().ok().and_then(|v| {
            v.data.trusted_peers.get(&canonical_key).and_then(|tp| {
                if tp.endpoint_id != endpoint_id_hex {
                    Some(tp.fingerprint.clone())
                } else {
                    None
                }
            })
        });
        if let Some(old_fp) = mismatch {
            return Err(ConnectErrorPayload {
                code: "identity_mismatch".into(),
                message: "GÜVENLİK UYARISI: Bu hedefin kimlik anahtarı daha önce kaydedilenden farklı!".into(),
                old_fingerprint: Some(old_fp),
                new_fingerprint: Some(new_fp),
                new_endpoint_id: Some(endpoint_id_hex),
            });
        }
    }

    // Look up any saved unattended password in the encrypted local vault when caller didn't pass one explicitly.
    let norm_cmp = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let effective_password = if manual_consent {
        None
    } else if password.as_ref().is_some_and(|p| !p.is_empty()) {
        password
    } else {
        let nt = norm_cmp(&target_input);
        let nid = resolved_device_id.as_deref().map(norm_cmp);
        state.vault.read().ok().and_then(|v| {
            if v.locked {
                return None;
            }
            v.data
                .devices
                .iter()
                .find(|d| {
                    let dt = norm_cmp(&d.target);
                    dt == nt || nid.as_deref().is_some_and(|id| dt == id)
                })
                .and_then(|d| d.saved_password.clone())
                .filter(|p| !p.is_empty())
        })
    };

    let is_direct_ticket = matches!(
        target,
        ConnectTarget::EndpointId(_) | ConnectTarget::EndpointWithRelay { .. }
    );
    let can_try_tunnel = !registry_url.trim().is_empty() && !is_direct_ticket;
    let both_have_iroh_relay = ep.active_relay_url().is_some() && relay_url.is_some();
    let has_lan_direct_hint = transport == TransportKind::Lan && !direct_addrs.is_empty();

    // AnyDesk-style fallback: if either side is behind a strict hospital/gov firewall (no iroh relay)
    // and we don't have a direct LAN socket hint, skip the slow P2P timeout and connect over WSS-443/HTTPS-443!
    if can_try_tunnel && !both_have_iroh_relay && !has_lan_direct_hint {
        let reason = if ep.active_relay_url().is_none() {
            "bu PC'de iroh relay yok".to_string()
        } else {
            "karşı PC relay bilgisi yok".to_string()
        };
        return crate::http_tunnel::connect_via_https_tunnel(
            state,
            app,
            target_input,
            effective_password,
            manual_consent,
            Some(reason),
            frame_channel,
        )
        .await;
    }

    let connect_timeout = if transport == TransportKind::Lan {
        Duration::from_secs(4)
    } else {
        Duration::from_secs(8)
    };
    let conn = match tokio::time::timeout(
        connect_timeout,
        ep.connect_hex_with_hints(&endpoint_id_hex, relay_url.as_deref(), &direct_addrs),
    )
    .await
    {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            if can_try_tunnel {
                tracing::warn!("P2P/iroh connection failed ({e}), falling back to HTTPS-443 tunnel");
                return crate::http_tunnel::connect_via_https_tunnel(
                    state,
                    app,
                    target_input,
                    effective_password,
                    manual_consent,
                    Some(format!("P2P hata: {e}")),
                    frame_channel,
                )
                .await;
            }
            return Err(ConnectErrorPayload {
                code: "connect_failed".into(),
                message: e.to_string(),
                old_fingerprint: None,
                new_fingerprint: None,
                new_endpoint_id: None,
            });
        }
        Err(_) => {
            if can_try_tunnel {
                tracing::warn!("P2P/iroh connection timed out after 8s, falling back to HTTPS-443 tunnel");
                return crate::http_tunnel::connect_via_https_tunnel(
                    state,
                    app,
                    target_input,
                    effective_password,
                    manual_consent,
                    Some("P2P 8 sn zaman aşımı".to_string()),
                    frame_channel,
                )
                .await;
            }
            return Err(ConnectErrorPayload {
                code: "connect_timeout".into(),
                message: "P2P bağlantı zaman aşımına uğradı.".into(),
                old_fingerprint: None,
                new_fingerprint: None,
                new_endpoint_id: None,
            });
        }
    };

    // Detect whether iroh actually punched a direct UDP IP path vs being stuck on n0's
    // heavily rate-limited (~45 KB/s) public relay. Give hole-punching up to 1.5s to promote;
    // if still relay-only behind a corporate/hospital firewall, automatically switch to our
    // unthrottled low-latency WSS-443/HTTPS-443 server tunnel!
    let mut has_direct_ip = conn.paths().iter().any(|p| p.is_ip());
    if !has_direct_ip && can_try_tunnel {
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(150)).await;
            if conn.paths().iter().any(|p| p.is_ip()) {
                has_direct_ip = true;
                break;
            }
        }
        if !has_direct_ip {
            tracing::info!(
                "iroh has no direct UDP path (stuck on rate-limited public relay); switching to fast HTTPS-443 tunnel"
            );
            conn.close(0u32.into(), b"prefer-https443");
            return crate::http_tunnel::connect_via_https_tunnel(
                state,
                app,
                target_input,
                effective_password,
                manual_consent,
                Some("Hızlı HTTPS-443".to_string()),
                frame_channel,
            )
            .await;
        }
    }

    if transport != TransportKind::Lan {
        transport = if has_direct_ip {
            TransportKind::P2p
        } else {
            TransportKind::Relay
        };
    }

    let (mut ctrl_send, mut ctrl_recv) = conn
        .open_bi()
        .await
        .map_err(|e| ConnectErrorPayload {
            code: "stream_error".into(),
            message: e.to_string(),
            old_fingerprint: None,
            new_fingerprint: None,
            new_endpoint_id: None,
        })?;
    let _ = ctrl_send.set_priority(10);

    let (caller_id, caller_alias, caller_hostname) = {
        let id = state.identity.read().unwrap();
        (
            id.device_id.as_str().to_string(),
            id.alias.as_ref().map(|a| a.to_string()),
            id.hostname.clone(),
        )
    };

    let auth = if manual_consent {
        AuthPayload::ManualConsent
    } else if let Some(p) = effective_password.filter(|p| !p.is_empty()) {
        AuthPayload::UnattendedPassword { password: p }
    } else {
        AuthPayload::Interactive
    };

    write_control_message(
        &mut ctrl_send,
        &ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            caller_id,
            caller_alias,
            caller_hostname,
            auth,
            supports_cursor: true,
        },
    )
    .await
    .map_err(|e| ConnectErrorPayload {
        code: "stream_error".into(),
        message: e.to_string(),
        old_fingerprint: None,
        new_fingerprint: None,
        new_endpoint_id: None,
    })?;

    let resp = tokio::time::timeout(
        Duration::from_secs(65),
        read_control_message(&mut ctrl_recv),
    )
    .await
    .map_err(|_| ConnectErrorPayload {
        code: "timeout".into(),
        message: "Karşı bilgisayardan onay yanıtı gelmedi (zaman aşımı).".into(),
        old_fingerprint: None,
        new_fingerprint: None,
        new_endpoint_id: None,
    })?
    .map_err(|e| ConnectErrorPayload {
        code: "stream_error".into(),
        message: e.to_string(),
        old_fingerprint: None,
        new_fingerprint: None,
        new_endpoint_id: None,
    })?;

    let (accepted, reason, host_id, host_alias, host_hostname, monitors, permissions) = match resp {
        ControlMessage::HelloResponse {
            accepted,
            reason,
            host_id,
            host_alias,
            host_hostname,
            monitors,
            permissions,
        } => (
            accepted,
            reason,
            host_id,
            host_alias,
            host_hostname,
            monitors,
            permissions,
        ),
        _ => {
            return Err(ConnectErrorPayload {
                code: "protocol_error".into(),
                message: "Geçersiz el sıkışma yanıtı.".into(),
                old_fingerprint: None,
                new_fingerprint: None,
                new_endpoint_id: None,
            });
        }
    };

    if !accepted {
        let raw_reason = reason.unwrap_or_else(|| "Bağlantı reddedildi.".into());
        let (code, message) = if raw_reason == REASON_PASSWORD_REQUIRED {
            (
                "password_required".into(),
                "Bu cihazda şifreli erişim etkin. Bağlanmak için şifreyi girin.".into(),
            )
        } else if let Some(msg) = raw_reason.strip_prefix(REASON_INVALID_PASSWORD_PREFIX) {
            ("invalid_password".into(), msg.to_string())
        } else {
            ("rejected".into(), raw_reason)
        };
        return Err(ConnectErrorPayload {
            code,
            message,
            old_fingerprint: None,
            new_fingerprint: None,
            new_endpoint_id: None,
        });
    }

    // Save/update TOFU pinned identity & recent session in encrypted vault.
    {
        if let Ok(mut v) = state.vault.write()
            && !v.locked
        {
            let now = now_ms();
            let first_seen = v
                .data
                .trusted_peers
                .get(&canonical_key)
                .map(|tp| tp.first_seen_ms)
                .unwrap_or(now);
            v.data.trusted_peers.insert(
                canonical_key,
                TrustedPeer {
                    target_key: target.display_label(),
                    endpoint_id: endpoint_id_hex,
                    fingerprint: new_fp.clone(),
                    device_id: resolved_device_id.unwrap_or_else(|| host_id.clone()),
                    alias: host_alias.clone(),
                    first_seen_ms: first_seen,
                    last_seen_ms: now,
                },
            );
        }
        let _ = state.save_vault();
    }

    let display_name = host_alias
        .clone()
        .unwrap_or_else(|| format!("{}", host_hostname));
    state.record_recent_session(
        target.display_label(),
        display_name,
        Some(host_id.clone()),
        host_alias.clone(),
    );

    let session_id = Uuid::new_v4().to_string();
    let session_started_at = Instant::now();
    let (caller_id_tel, caller_alias_tel) = {
        let id = state.identity.read().unwrap();
        (
            id.device_id.as_str().to_string(),
            id.alias.as_ref().map(|a| a.to_string()),
        )
    };
    let transport_label = match transport {
        TransportKind::Lan => "lan",
        TransportKind::Relay => "relay",
        TransportKind::P2p => "p2p",
    }
    .to_string();
    {
        let reg_url = registry_url.clone();
        let sid = session_id.clone();
        let h_id = host_id.clone();
        let h_al = host_alias.clone();
        let tr = transport_label.clone();
        let c_id = caller_id_tel.clone();
        let c_al = caller_alias_tel.clone();
        tokio::spawn(async move {
            crate::registry::report_session_event(
                reg_url,
                crate::registry::SessionEventPayload {
                    session_id: sid,
                    event: "started".into(),
                    caller_device_id: c_id,
                    caller_alias: c_al,
                    host_device_id: h_id,
                    host_alias: h_al,
                    transport: tr,
                    duration_secs: 0,
                },
            )
            .await;
        });
    }
    let reg_url_end = registry_url.clone();
    let host_id_end = host_id.clone();
    let host_alias_end = host_alias.clone();
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<ControlMessage>(256);
    let ctrl_tx_ack = ctrl_tx.clone();
    let local_ws_hub = state.local_ws.lock().await.clone();
    let (frame_sink, local_ws_url, local_ws_token) = if let Some(ref hub) = local_ws_hub {
        let sink = hub.register_session(session_id.clone(), ctrl_tx.clone(), frame_channel);
        (sink, Some(hub.ws_url()), Some(hub.token().to_string()))
    } else {
        (crate::local_ws::LocalFrameSink::fallback_only(frame_channel), None, None)
    };
    let rtt_shared = Arc::new(Mutex::new(0u64));
    let fps_shared = Arc::new(Mutex::new(0f32));

    let sid_task = session_id.clone();
    let app_task = app.clone();
    let state_task = Arc::clone(&state);
    let rtt_writer = Arc::clone(&rtt_shared);
    let fps_reader = Arc::clone(&fps_shared);
    let fps_counter_ref = Arc::clone(&fps_shared);

    let join = tokio::spawn(async move {
        // Task 1: control writer with order-preserving MouseMove coalescing
        let send_task = tokio::spawn(async move {
            let _ = write_control_message(&mut ctrl_send, &ControlMessage::Ping { ts_ms: now_ms() }).await;
            let mut ping_interval = tokio::time::interval(Duration::from_secs(1));
            ping_interval.tick().await;
            loop {
                tokio::select! {
                    Some(first) = ctrl_rx.recv() => {
                        let mut batch = vec![first];
                        while let Ok(next) = ctrl_rx.try_recv() {
                            batch.push(next);
                        }
                        let mut compact: Vec<ControlMessage> = Vec::with_capacity(batch.len());
                        for msg in batch {
                            let is_move = matches!(msg, ControlMessage::Input(InputEvent::MouseMove { .. }));
                            if is_move
                                && matches!(
                                    compact.last(),
                                    Some(ControlMessage::Input(InputEvent::MouseMove { .. }))
                                )
                            {
                                compact.pop();
                            } else if let ControlMessage::FrameAck { seq } = msg
                                && let Some(ControlMessage::FrameAck { seq: prev_seq }) = compact.last_mut()
                            {
                                *prev_seq = (*prev_seq).max(seq);
                                continue;
                            }
                            compact.push(msg);
                        }
                        let mut quit = false;
                        for msg in compact {
                            let is_disc = matches!(msg, ControlMessage::Disconnect { .. });
                            if write_control_message(&mut ctrl_send, &msg).await.is_err() || is_disc {
                                quit = true;
                                break;
                            }
                        }
                        if quit {
                            break;
                        }
                    }
                    _ = ping_interval.tick() => {
                        if write_control_message(&mut ctrl_send, &ControlMessage::Ping { ts_ms: now_ms() }).await.is_err() {
                            break;
                        }
                    }
                    else => break,
                }
            }
        });

        // Task 2: control reader (Pong + CursorShape + FileClipFeedback + Disconnect)
        let app_cursor = app_task.clone();
        let sid_cursor = sid_task.clone();
        let state_fb = Arc::clone(&state_task);
        let mut recv_task = tokio::spawn(async move {
            loop {
                match read_control_message(&mut ctrl_recv).await {
                    Ok(ControlMessage::Pong { ts_ms }) => {
                        let rtt = now_ms().saturating_sub(ts_ms);
                        *rtt_writer.lock().await = rtt;
                    }
                    Ok(ControlMessage::CursorShape { shape }) => {
                        let _ = app_cursor.emit(
                            "session-cursor",
                            SessionCursorEvent {
                                session_id: sid_cursor.clone(),
                                cursor: shape,
                            },
                        );
                    }
                    Ok(ControlMessage::HostClipboardChanged) => {
                        crate::clipboard_files::mark_remote_clipboard_active(
                            &sid_cursor,
                            &state_fb,
                        )
                        .await;
                    }
                    Ok(ControlMessage::FileClipChunkAck {
                        batch_id,
                        file_idx,
                        next_offset,
                    }) => {
                        if let Some(tx) = state_fb.file_clip_feedback.lock().await.get(&batch_id) {
                            let _ = tx.send(crate::state::FileClipFeedback::ChunkAck {
                                file_idx,
                                next_offset,
                            });
                        }
                    }
                    Ok(ControlMessage::FileClipAck {
                        batch_id,
                        ok,
                        message,
                    }) => {
                        if let Some(tx) = state_fb.file_clip_feedback.lock().await.get(&batch_id) {
                            let _ = tx.send(crate::state::FileClipFeedback::BatchAck {
                                ok,
                                message: message.clone(),
                            });
                        }
                        let _ = app_cursor.emit(
                            "file-transfer-ack",
                            crate::clipboard_files::FileTransferAckEvent {
                                session_id: sid_cursor.clone(),
                                batch_id,
                                ok,
                                message,
                            },
                        );
                    }
                    Ok(ControlMessage::ActionResult {
                        action,
                        ok,
                        message,
                    }) => {
                        let _ = app_cursor.emit(
                            "remote-action-result",
                            serde_json::json!({
                                "session_id": sid_cursor,
                                "action": action,
                                "ok": ok,
                                "message": message,
                            }),
                        );
                    }
                    Ok(ControlMessage::Disconnect { reason }) => {
                        return reason;
                    }
                    Ok(_) => {}
                    Err(_) => return "Bağlantı kapandı.".to_string(),
                }
            }
        });

        // Task 3: video receiver -> FrameAck credit + unified [codec:u8][...] Tauri binary Channel
        let mut vid_task = tokio::spawn(async move {
            let Ok(mut vid_recv) = conn.accept_uni().await else {
                return;
            };
            let mut frames_in_window = 0u32;
            let mut window_start = Instant::now();
            loop {
                let Ok((header, data)) = read_frame(&mut vid_recv).await else {
                    break;
                };
                // Acknowledge receipt immediately so the host never stalls or builds QUIC bufferbloat.
                let _ = ctrl_tx_ack.try_send(ControlMessage::FrameAck { seq: header.ts_ms });

                if header.codec == FRAME_CODEC_JPEG_RECT && data.len() > 8 {
                    let mut payload = Vec::with_capacity(5 + data.len());
                    payload.push(FRAME_CODEC_JPEG_RECT);
                    payload.extend_from_slice(&header.width.to_le_bytes());
                    payload.extend_from_slice(&header.height.to_le_bytes());
                    payload.extend_from_slice(&data);
                    frame_sink.send_frame(payload);
                } else {
                    let mut payload = Vec::with_capacity(5 + data.len());
                    payload.push(FRAME_CODEC_JPEG);
                    payload.extend_from_slice(&header.width.to_le_bytes());
                    payload.extend_from_slice(&header.height.to_le_bytes());
                    payload.extend_from_slice(&data);
                    frame_sink.send_frame(payload);
                }

                frames_in_window += 1;
                let elapsed = window_start.elapsed().as_secs_f32();
                if elapsed >= 1.0 {
                    *fps_counter_ref.lock().await = frames_in_window as f32 / elapsed;
                    frames_in_window = 0;
                    window_start = Instant::now();
                }
            }
        });

        // Task 4: stats emitter
        let sid_stats = sid_task.clone();
        let app_stats = app_task.clone();
        let stats_task = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                let rtt = *rtt_shared.lock().await;
                let fps = *fps_reader.lock().await;
                let _ = app_stats.emit(
                    "session-stats",
                    SessionStatsEvent {
                        session_id: sid_stats.clone(),
                        rtt_ms: rtt,
                        fps,
                        transport,
                    },
                );
            }
        });

        let close_reason = tokio::select! {
            r = &mut recv_task => r.unwrap_or_else(|_| "Oturum kapandı.".into()),
            _ = &mut vid_task => "Görüntü akışı sonlandı.".into(),
        };

        send_task.abort();
        recv_task.abort();
        vid_task.abort();
        stats_task.abort();

        state_task.client_sessions.lock().await.remove(&sid_task);
        state_task.remote_clip_suppressed_seq.lock().await.remove(&sid_task);
        state_task.last_clip_sig.lock().await.remove(&sid_task);
        if let Some(hub) = state_task.local_ws.lock().await.as_ref() {
            hub.unregister_session(&sid_task);
        }
        let dur_secs = session_started_at.elapsed().as_secs();
        tokio::spawn(crate::registry::report_session_event(
            reg_url_end,
            crate::registry::SessionEventPayload {
                session_id: sid_task.clone(),
                event: "ended".into(),
                caller_device_id: caller_id_tel,
                caller_alias: caller_alias_tel,
                host_device_id: host_id_end,
                host_alias: host_alias_end,
                transport: transport_label,
                duration_secs: dur_secs,
            },
        ));
        let _ = app_task.emit(
            "session-closed",
            SessionClosedEvent {
                session_id: sid_task,
                reason: close_reason,
            },
        );
    });

    state.client_sessions.lock().await.insert(
        session_id.clone(),
        ClientSession {
            control_tx: ctrl_tx,
            abort_handle: join.abort_handle(),
        },
    );

    Ok(SessionStarted {
        session_id,
        target: target.display_label(),
        host_id,
        host_alias,
        host_hostname,
        fingerprint: new_fp,
        monitors,
        permissions,
        transport,
        local_ws_url,
        local_ws_token,
    })
}

#[allow(dead_code)]
fn _keep_types(_e: InputEvent, _q: QualityPreset) {}

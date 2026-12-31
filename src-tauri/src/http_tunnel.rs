use std::sync::Arc;
use std::time::{Duration, Instant};

use desk_capture::create_capturer;
use desk_core::{
    AuthPayload, ControlMessage, InputEvent, MonitorInfo, MonitorRect, QualityPreset,
    SessionPermissions, TransportKind,
};
use desk_crypto::verify_unattended_password;
use desk_input::create_injector;
use serde::Deserialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter};
use tokio::sync::{Mutex, RwLock, mpsc, oneshot, watch};
use tracing::{info, warn};
use uuid::Uuid;

use crate::client::{ClientSession, ConnectErrorPayload, SessionClosedEvent, SessionStarted, SessionStatsEvent};
use crate::host::{HostSessionEvent, IncomingRequestPayload};
use crate::registry::http_client;
use crate::state::{AppState, IncomingDecision, now_ms};

fn base_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

#[derive(Debug, Deserialize)]
struct PollResponse {
    pending: Option<PendingTunnel>,
}

#[derive(Debug, Deserialize)]
struct PendingTunnel {
    tunnel_id: String,
    caller_id: String,
    caller_alias: Option<String>,
    caller_hostname: String,
    auth: AuthPayload,
}

#[derive(Debug, Deserialize)]
struct OpenTunnelResponse {
    tunnel_id: String,
    #[allow(dead_code)]
    host_device_id: String,
}

#[derive(Debug, Deserialize)]
struct TunnelStatusResponse {
    status: String,
    reason: Option<String>,
    #[serde(default)]
    host_id: String,
    host_alias: Option<String>,
    #[serde(default)]
    host_hostname: String,
    #[serde(default)]
    monitors: Vec<MonitorInfo>,
    #[serde(default)]
    permissions: SessionPermissions,
}

#[derive(Debug, Deserialize)]
struct TunnelEventsResponse {
    seq: u64,
    #[serde(default)]
    events: Vec<ControlMessage>,
}

/// Polls `https://muratyalcin.com.tr/mylaidesk/api/v1/tunnel/poll` for incoming HTTPS-443 sessions.
/// Allows hospital/corporate PCs behind strict firewalls to accept remote connections with zero UDP!
pub async fn run_tunnel_host_loop(state: Arc<AppState>, app: AppHandle) {
    info!("HTTPS-443 tunnel host listener started");
    loop {
        let reg_url = base_url(&state.current_settings().registry_url);
        if reg_url.is_empty() {
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }
        let device_id = state.identity.read().unwrap().device_id.as_str().to_string();
        let url = format!("{reg_url}/api/v1/tunnel/poll?device_id={device_id}");

        let ok_resp = http_client()
            .get(&url)
            .timeout(Duration::from_secs(6))
            .send()
            .await;

        match ok_resp {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(parsed) = resp.json::<PollResponse>().await
                    && let Some(pending) = parsed.pending
                {
                    let st_c = Arc::clone(&state);
                    let app_c = app.clone();
                    let reg_c = reg_url.clone();
                    tokio::spawn(async move {
                        if let Err(e) = handle_tunnel_session(reg_c, pending, st_c, app_c).await {
                            warn!("HTTPS tunnel host session ended: {e}");
                        }
                    });
                }
                tokio::time::sleep(Duration::from_millis(1400)).await;
            }
            _ => {
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
        }
    }
}

async fn post_tunnel_close(reg_url: &str, tid: &str, reason: &str) {
    let _ = http_client()
        .post(format!("{reg_url}/api/v1/tunnel/close?id={tid}"))
        .json(&serde_json::json!({ "reason": reason }))
        .send()
        .await;
}

async fn handle_tunnel_session(
    reg_url: String,
    req: PendingTunnel,
    state: Arc<AppState>,
    app: AppHandle,
) -> Result<(), String> {
    let settings = state.current_settings();
    let mut permissions = SessionPermissions {
        allow_input: true,
        allow_clipboard: true,
    };
    let mut accepted = false;
    let mut reject_reason: Option<String> = None;

    if let AuthPayload::UnattendedPassword { password } = &req.auth {
        let mut limiter = state.auth_limiter.lock().await;
        if limiter.is_locked() {
            reject_reason = Some("Çok fazla hatalı deneme. 30 sn bekleyin.".into());
        } else if settings.allow_unattended {
            if let Some(hash) = &settings.unattended_password_hash
                && verify_unattended_password(password, hash)
            {
                limiter.record_success();
                accepted = true;
            } else {
                limiter.record_failure();
                reject_reason = Some("Gözetimsiz erişim şifresi hatalı.".into());
            }
        } else {
            reject_reason = Some("Bu cihazda gözetimsiz erişim kapalı.".into());
        }
    }

    if !accepted && reject_reason.is_none() {
        if !settings.require_consent {
            accepted = true;
        } else {
            let request_id = Uuid::new_v4().to_string();
            let (tx, rx) = oneshot::channel::<IncomingDecision>();
            state
                .pending_incoming
                .lock()
                .await
                .insert(request_id.clone(), tx);

            let _ = app.emit(
                "incoming-request",
                IncomingRequestPayload {
                    request_id: request_id.clone(),
                    caller_id: req.caller_id.clone(),
                    caller_alias: req.caller_alias.clone(),
                    caller_hostname: req.caller_hostname.clone(),
                    fingerprint: "HTTPS-443".to_string(),
                },
            );

            let decision = tokio::time::timeout(Duration::from_secs(60), rx).await;
            state.pending_incoming.lock().await.remove(&request_id);
            match decision {
                Ok(Ok(dec)) if dec.accepted => {
                    accepted = true;
                    permissions.allow_input = dec.allow_input;
                    permissions.allow_clipboard = dec.allow_clipboard;
                }
                Ok(Ok(_)) => reject_reason = Some("Kullanıcı bağlantı isteğini reddetti.".into()),
                _ => reject_reason = Some("Bağlantı onayı zaman aşımına uğradı.".into()),
            }
        }
    }

    let (host_id, host_alias, host_hostname) = {
        let id = state.identity.read().unwrap();
        (
            id.device_id.as_str().to_string(),
            id.alias.as_ref().map(|a| a.to_string()),
            id.hostname.clone(),
        )
    };

    if !accepted {
        let _ = http_client()
            .post(format!("{reg_url}/api/v1/tunnel/respond"))
            .json(&serde_json::json!({
                "tunnel_id": req.tunnel_id,
                "accepted": false,
                "reason": reject_reason,
                "host_id": host_id,
                "host_alias": host_alias,
                "host_hostname": host_hostname,
                "monitors": [],
                "permissions": permissions,
            }))
            .send()
            .await;
        return Ok(());
    }

    let capturer = create_capturer();
    let monitor_descs = capturer.monitors().unwrap_or_default();
    let monitor_infos: Vec<MonitorInfo> = monitor_descs.iter().map(|m| m.info.clone()).collect();
    let initial_bounds = monitor_descs.first().map(|m| m.rect).unwrap_or(MonitorRect {
        left: 0,
        top: 0,
        width: 1920,
        height: 1080,
    });

    let resp = http_client()
        .post(format!("{reg_url}/api/v1/tunnel/respond"))
        .json(&serde_json::json!({
            "tunnel_id": req.tunnel_id,
            "accepted": true,
            "reason": null,
            "host_id": host_id,
            "host_alias": host_alias,
            "host_hostname": host_hostname,
            "monitors": monitor_infos,
            "permissions": permissions,
        }))
        .send()
        .await
        .map_err(|e| format!("Tünel yanıtı gönderilemedi: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Tünel yanıt HTTP {}", resp.status()));
    }

    let session_id = format!("tun-{}", req.tunnel_id);
    let (stop_tx, stop_rx) = watch::channel(false);
    state
        .host_sessions
        .lock()
        .await
        .insert(session_id.clone(), stop_tx.clone());

    let caller_label = req
        .caller_alias
        .clone()
        .unwrap_or_else(|| format!("{} ({})", req.caller_hostname, req.caller_id));

    let _ = app.emit(
        "host-session-status",
        HostSessionEvent {
            session_id: session_id.clone(),
            active: true,
            caller_label: caller_label.clone(),
            caller_id: req.caller_id.clone(),
            allow_input: permissions.allow_input,
            allow_clipboard: permissions.allow_clipboard,
        },
    );

    let active_monitor = Arc::new(RwLock::new(0usize));
    let active_quality = Arc::new(RwLock::new(QualityPreset::Balanced));
    let active_bounds = Arc::new(RwLock::new(initial_bounds));

    // Frame upload task (~8-10 FPS over HTTPS 443, very smooth and low CPU/bandwidth)
    let f_reg = reg_url.clone();
    let f_tid = req.tunnel_id.clone();
    let mut f_stop = stop_rx.clone();
    let f_mon = Arc::clone(&active_monitor);
    let f_qual = Arc::clone(&active_quality);
    let f_bounds = Arc::clone(&active_bounds);
    let frame_task = tokio::spawn(async move {
        let mut cap = capturer;
        let mut last_hash: Option<[u8; 32]> = None;
        let mut last_sent = Instant::now() - Duration::from_secs(10);
        let mut seq = 0u64;

        loop {
            if *f_stop.borrow() {
                break;
            }
            let mon_idx = *f_mon.read().await;
            let qual = *f_qual.read().await;
            let min_interval = match qual {
                QualityPreset::High => Duration::from_millis(120),
                QualityPreset::LowBandwidth => Duration::from_millis(250),
                _ => Duration::from_millis(150),
            };
            let started = Instant::now();
            let res_pair = tokio::task::spawn_blocking(move || {
                let mons = cap.monitors().ok();
                let res = cap.capture_frame(mon_idx, qual);
                (cap, mons, res)
            })
            .await;
            let Ok((returned_cap, mons_opt, res)) = res_pair else {
                break;
            };
            cap = returned_cap;

            if let Some(mons) = mons_opt
                && let Some(m) = mons.get(mon_idx).or_else(|| mons.first())
            {
                *f_bounds.write().await = m.rect;
            }

            if let Ok(frame) = res {
                let changed = last_hash.map(|h| h != frame.hash).unwrap_or(true);
                let heartbeat = last_sent.elapsed() > Duration::from_millis(1500);
                if changed || heartbeat {
                    last_hash = Some(frame.hash);
                    last_sent = Instant::now();
                    seq += 1;
                    let put_url = format!(
                        "{f_reg}/api/v1/tunnel/frame?id={f_tid}&w={}&h={}&seq={seq}",
                        frame.width, frame.height
                    );
                    match http_client()
                        .post(&put_url)
                        .header("Content-Type", "application/octet-stream")
                        .body(frame.jpeg_bytes)
                        .send()
                        .await
                    {
                        Ok(r) if r.status().as_u16() == 410 || r.status().as_u16() == 404 => {
                            let _ = stop_tx.send(true);
                            break;
                        }
                        Ok(_) => {}
                        Err(_) => {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        }
                    }
                }
            }

            let elapsed = started.elapsed();
            if elapsed < min_interval {
                tokio::select! {
                    _ = tokio::time::sleep(min_interval - elapsed) => {}
                    _ = f_stop.changed() => { break; }
                }
            }
        }
    });

    // Control event polling task
    let mut injector = create_injector();
    let mut after_seq = 0u64;
    let mut c_stop = stop_rx.clone();
    loop {
        if *c_stop.borrow() {
            break;
        }
        let poll_url = format!(
            "{reg_url}/api/v1/tunnel/events?id={}&after={after_seq}",
            req.tunnel_id
        );
        match http_client().get(&poll_url).send().await {
            Ok(resp) if resp.status().as_u16() == 410 || resp.status().as_u16() == 404 => break,
            Ok(resp) if resp.status().is_success() => {
                if let Ok(parsed) = resp.json::<TunnelEventsResponse>().await {
                    after_seq = parsed.seq;
                    for msg in parsed.events {
                        match msg {
                            ControlMessage::Input(ev) => {
                                if permissions.allow_input {
                                    let bounds = *active_bounds.read().await;
                                    let _ = injector.inject(&ev, bounds);
                                }
                            }
                            ControlMessage::ClipboardSync { text } => {
                                if permissions.allow_clipboard
                                    && let Ok(mut cb) = arboard::Clipboard::new()
                                {
                                    let _ = cb.set_text(text);
                                }
                            }
                            ControlMessage::SelectMonitor { index } => {
                                *active_monitor.write().await = index;
                            }
                            ControlMessage::SetQuality { preset } => {
                                *active_quality.write().await = preset;
                            }
                            ControlMessage::Disconnect { .. } => {
                                let _ = injector.release_all();
                                frame_task.abort();
                                state.host_sessions.lock().await.remove(&session_id);
                                let _ = app.emit(
                                    "host-session-status",
                                    HostSessionEvent {
                                        session_id,
                                        active: false,
                                        caller_label,
                                        caller_id: req.caller_id,
                                        allow_input: false,
                                        allow_clipboard: false,
                                    },
                                );
                                return Ok(());
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(65)) => {}
            _ = c_stop.changed() => { break; }
        }
    }

    let _ = injector.release_all();
    frame_task.abort();
    post_tunnel_close(&reg_url, &req.tunnel_id, "Ana bilgisayar bağlantıyı kapattı.").await;
    state.host_sessions.lock().await.remove(&session_id);
    let _ = app.emit(
        "host-session-status",
        HostSessionEvent {
            session_id,
            active: false,
            caller_label,
            caller_id: req.caller_id,
            allow_input: false,
            allow_clipboard: false,
        },
    );
    Ok(())
}

/// Connects to a remote PC purely over standard TCP 443 HTTPS via the MYL AI DESK server.
pub async fn connect_via_https_tunnel(
    state: Arc<AppState>,
    app: AppHandle,
    target_input: String,
    password: Option<String>,
    frame_channel: Channel<InvokeResponseBody>,
) -> Result<SessionStarted, ConnectErrorPayload> {
    let reg_url = base_url(&state.current_settings().registry_url);
    if reg_url.is_empty() {
        return Err(ConnectErrorPayload {
            code: "no_server".into(),
            message: "HTTPS tünel sunucusu (registry_url) ayarlı değil.".into(),
            old_fingerprint: None,
            new_fingerprint: None,
            new_endpoint_id: None,
        });
    }

    let (caller_id, caller_alias, caller_hostname) = {
        let id = state.identity.read().unwrap();
        (
            id.device_id.as_str().to_string(),
            id.alias.as_ref().map(|a| a.to_string()),
            id.hostname.clone(),
        )
    };
    let auth = match password.filter(|p| !p.is_empty()) {
        Some(p) => AuthPayload::UnattendedPassword { password: p },
        None => AuthPayload::Interactive,
    };

    let open_resp = http_client()
        .post(format!("{reg_url}/api/v1/tunnel/open"))
        .json(&serde_json::json!({
            "target": target_input.trim(),
            "caller_id": caller_id,
            "caller_alias": caller_alias,
            "caller_hostname": caller_hostname,
            "auth": auth,
        }))
        .send()
        .await
        .map_err(|e| ConnectErrorPayload {
            code: "tunnel_error".into(),
            message: format!("HTTPS tünele bağlanılamadı: {e}"),
            old_fingerprint: None,
            new_fingerprint: None,
            new_endpoint_id: None,
        })?;

    if !open_resp.status().is_success() {
        let val: serde_json::Value = open_resp.json().await.unwrap_or_default();
        return Err(ConnectErrorPayload {
            code: "not_found".into(),
            message: val["error"]
                .as_str()
                .unwrap_or("Hedef cihaz sunucuda bulunamadı veya çevrimdışı.")
                .to_string(),
            old_fingerprint: None,
            new_fingerprint: None,
            new_endpoint_id: None,
        });
    }

    let opened: OpenTunnelResponse = open_resp.json().await.map_err(|e| ConnectErrorPayload {
        code: "tunnel_error".into(),
        message: format!("Tünel yanıtı okunamadı: {e}"),
        old_fingerprint: None,
        new_fingerprint: None,
        new_endpoint_id: None,
    })?;

    // Wait up to 65s for host consent or unattended auth response.
    let deadline = Instant::now() + Duration::from_secs(65);
    let status = loop {
        if Instant::now() > deadline {
            post_tunnel_close(&reg_url, &opened.tunnel_id, "Zaman aşımı").await;
            return Err(ConnectErrorPayload {
                code: "timeout".into(),
                message: "Karşı bilgisayardan onay yanıtı gelmedi (zaman aşımı).".into(),
                old_fingerprint: None,
                new_fingerprint: None,
                new_endpoint_id: None,
            });
        }
        if let Ok(r) = http_client()
            .get(format!("{reg_url}/api/v1/tunnel/status?id={}", opened.tunnel_id))
            .send()
            .await
            && r.status().is_success()
            && let Ok(st) = r.json::<TunnelStatusResponse>().await
        {
            match st.status.as_str() {
                "active" => break st,
                "rejected" | "closed" => {
                    return Err(ConnectErrorPayload {
                        code: "rejected".into(),
                        message: st
                            .reason
                            .unwrap_or_else(|| "Bağlantı reddedildi.".to_string()),
                        old_fingerprint: None,
                        new_fingerprint: None,
                        new_endpoint_id: None,
                    });
                }
                _ => {}
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    };

    let display_name = status
        .host_alias
        .clone()
        .unwrap_or_else(|| status.host_hostname.clone());
    state.record_recent_session(
        target_input.clone(),
        display_name,
        Some(status.host_id.clone()),
        status.host_alias.clone(),
    );

    let session_id = format!("tun-{}", opened.tunnel_id);
    let started_at = Instant::now();
    {
        let reg_ev = reg_url.clone();
        let sid_ev = session_id.clone();
        let h_id = status.host_id.clone();
        let h_al = status.host_alias.clone();
        let c_id = caller_id.clone();
        let c_al = caller_alias.clone();
        tokio::spawn(async move {
            crate::registry::report_session_event(
                reg_ev,
                crate::registry::SessionEventPayload {
                    session_id: sid_ev,
                    event: "started".into(),
                    caller_device_id: c_id,
                    caller_alias: c_al,
                    host_device_id: h_id,
                    host_alias: h_al,
                    transport: "relay".into(),
                    duration_secs: 0,
                },
            )
            .await;
        });
    }

    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<ControlMessage>(128);
    let rtt_shared = Arc::new(Mutex::new(0u64));
    let fps_shared = Arc::new(Mutex::new(0f32));

    let tid_send = opened.tunnel_id.clone();
    let reg_send = reg_url.clone();
    let tid_vid = opened.tunnel_id.clone();
    let reg_vid = reg_url.clone();
    let tid_close = opened.tunnel_id.clone();
    let reg_close = reg_url.clone();
    let sid_task = session_id.clone();
    let app_task = app.clone();
    let state_task = Arc::clone(&state);
    let rtt_vid = Arc::clone(&rtt_shared);
    let fps_vid = Arc::clone(&fps_shared);
    let rtt_stats = Arc::clone(&rtt_shared);
    let fps_stats = Arc::clone(&fps_shared);
    let host_id_end = status.host_id.clone();
    let host_alias_end = status.host_alias.clone();

    let join = tokio::spawn(async move {
        // Control sender with MouseMove coalescing for low HTTPS overhead.
        let send_task = tokio::spawn(async move {
            let mut batch: Vec<ControlMessage> = Vec::with_capacity(16);
            let mut flush_tick = tokio::time::interval(Duration::from_millis(45));
            loop {
                tokio::select! {
                    Some(msg) = ctrl_rx.recv() => {
                        let is_disc = matches!(msg, ControlMessage::Disconnect { .. });
                        if let ControlMessage::Input(InputEvent::MouseMove { .. }) = &msg {
                            // Keep only the latest mouse move in the batch.
                            batch.retain(|m| !matches!(m, ControlMessage::Input(InputEvent::MouseMove { .. })));
                            batch.push(msg);
                        } else {
                            batch.push(msg);
                            let to_send = std::mem::take(&mut batch);
                            let _ = http_client()
                                .post(format!("{reg_send}/api/v1/tunnel/events?id={tid_send}"))
                                .json(&serde_json::json!({ "events": to_send }))
                                .send()
                                .await;
                            if is_disc {
                                break;
                            }
                        }
                    }
                    _ = flush_tick.tick() => {
                        if !batch.is_empty() {
                            let to_send = std::mem::take(&mut batch);
                            let _ = http_client()
                                .post(format!("{reg_send}/api/v1/tunnel/events?id={tid_send}"))
                                .json(&serde_json::json!({ "events": to_send }))
                                .send()
                                .await;
                        }
                    }
                    else => break,
                }
            }
        });

        // Video frame receiver over HTTPS GET
        let mut vid_task = tokio::spawn(async move {
            let mut after = 0u64;
            let mut frames = 0u32;
            let mut window = Instant::now();
            loop {
                let t0 = Instant::now();
                let url = format!("{reg_vid}/api/v1/tunnel/frame?id={tid_vid}&after={after}");
                match http_client().get(&url).send().await {
                    Ok(resp) if resp.status().as_u16() == 410 || resp.status().as_u16() == 404 => {
                        return "Oturum kapandı.".to_string();
                    }
                    Ok(resp) if resp.status().as_u16() == 204 => {
                        tokio::time::sleep(Duration::from_millis(45)).await;
                    }
                    Ok(resp) if resp.status().is_success() => {
                        let rtt = t0.elapsed().as_millis() as u64;
                        *rtt_vid.lock().await = rtt;
                        let seq = resp
                            .headers()
                            .get("x-frame-seq")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.parse::<u64>().ok())
                            .unwrap_or(after + 1);
                        let w = resp
                            .headers()
                            .get("x-frame-w")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.parse::<u16>().ok())
                            .unwrap_or(1280);
                        let h = resp
                            .headers()
                            .get("x-frame-h")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.parse::<u16>().ok())
                            .unwrap_or(720);
                        after = seq;
                        if let Ok(bytes) = resp.bytes().await
                            && !bytes.is_empty()
                        {
                            let mut payload = Vec::with_capacity(4 + bytes.len());
                            payload.extend_from_slice(&w.to_le_bytes());
                            payload.extend_from_slice(&h.to_le_bytes());
                            payload.extend_from_slice(&bytes);
                            let _ = frame_channel.send(InvokeResponseBody::Raw(payload));
                            frames += 1;
                            let elapsed = window.elapsed().as_secs_f32();
                            if elapsed >= 1.0 {
                                *fps_vid.lock().await = frames as f32 / elapsed;
                                frames = 0;
                                window = Instant::now();
                            }
                        }
                    }
                    _ => {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            }
        });

        let sid_stats = sid_task.clone();
        let app_stats = app_task.clone();
        let stats_task = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                let rtt = *rtt_stats.lock().await;
                let fps = *fps_stats.lock().await;
                let _ = app_stats.emit(
                    "session-stats",
                    SessionStatsEvent {
                        session_id: sid_stats.clone(),
                        rtt_ms: rtt,
                        fps,
                        transport: TransportKind::Relay,
                    },
                );
            }
        });

        let close_reason = (&mut vid_task)
            .await
            .unwrap_or_else(|_| "HTTPS tünel bağlantısı kesildi.".into());
        send_task.abort();
        stats_task.abort();
        post_tunnel_close(&reg_close, &tid_close, &close_reason).await;

        state_task.client_sessions.lock().await.remove(&sid_task);
        let dur_secs = started_at.elapsed().as_secs();
        tokio::spawn(crate::registry::report_session_event(
            reg_close,
            crate::registry::SessionEventPayload {
                session_id: sid_task.clone(),
                event: "ended".into(),
                caller_device_id: caller_id,
                caller_alias: caller_alias,
                host_device_id: host_id_end,
                host_alias: host_alias_end,
                transport: "relay".into(),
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
        target: target_input,
        host_id: status.host_id,
        host_alias: status.host_alias,
        host_hostname: status.host_hostname,
        fingerprint: "HTTPS-443".to_string(),
        monitors: status.monitors,
        permissions: status.permissions,
        transport: TransportKind::Relay,
    })
}

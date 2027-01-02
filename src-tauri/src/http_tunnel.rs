use std::sync::Arc;
use std::time::{Duration, Instant};

use desk_capture::create_capturer;
use desk_core::{
    AuthPayload, ControlMessage, InputEvent, MonitorInfo, MonitorRect, QualityPreset,
    REASON_INVALID_PASSWORD_PREFIX, REASON_PASSWORD_REQUIRED, SessionPermissions, TransportKind,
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
use crate::state::{AppState, IncomingDecision};

fn base_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

#[derive(Debug, Deserialize)]
struct PollResponse {
    pending: Option<PendingTunnel>,
    #[serde(default)]
    unread_messages: Vec<crate::registry::AdminMessage>,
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

/// Polls `https://muratyalcin.com.tr/mylaidesk/api/v1/tunnel/poll` for incoming HTTPS-443 sessions
/// and unread Admin -> User messages.
pub async fn run_tunnel_host_loop(state: Arc<AppState>, app: AppHandle) {
    info!("HTTPS-443 tunnel host listener started");
    let poll_client = desk_net::build_http_client(Duration::from_secs(7))
        .unwrap_or_else(|_| http_client());
    let mut last_seen_msg_id: i64 = 0;

    loop {
        let reg_url = base_url(&state.current_settings().registry_url);
        if reg_url.is_empty() {
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }
        let device_id = state.identity.read().unwrap().device_id.as_str().to_string();
        let url = format!("{reg_url}/api/v1/tunnel/poll?device_id={device_id}");

        let ok_resp = poll_client.get(&url).send().await;

        match ok_resp {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(parsed) = resp.json::<PollResponse>().await {
                    if let Some(pending) = parsed.pending {
                        let st_c = Arc::clone(&state);
                        let app_c = app.clone();
                        let reg_c = reg_url.clone();
                        tokio::spawn(async move {
                            if let Err(e) = handle_tunnel_session(reg_c, pending, st_c, app_c).await {
                                warn!("HTTPS tunnel host session ended: {e}");
                            }
                        });
                    }
                    if !parsed.unread_messages.is_empty() {
                        let new_msgs: Vec<crate::registry::AdminMessage> = parsed
                            .unread_messages
                            .into_iter()
                            .filter(|m| m.id > last_seen_msg_id)
                            .collect();
                        if let Some(max_id) = new_msgs.iter().map(|m| m.id).max() {
                            last_seen_msg_id = max_id;
                            {
                                use tauri::Manager;
                                if let Some(w) = app.get_webview_window("main") {
                                    let _ = w.unminimize();
                                    let _ = w.show();
                                    let _ = w.set_focus();
                                }
                            }
                            let _ = app.emit("admin-message", &new_msgs);
                            let reg_ack = reg_url.clone();
                            let dev_ack = device_id.clone();
                            tokio::spawn(async move {
                                crate::registry::ack_admin_messages(&reg_ack, &dev_ack, max_id).await;
                            });
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(1200)).await;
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
    let has_unattended = settings.allow_unattended && settings.unattended_password_hash.is_some();
    let mut permissions = SessionPermissions {
        allow_input: true,
        allow_clipboard: true,
    };
    let mut accepted = false;
    let mut reject_reason: Option<String> = None;

    match &req.auth {
        _ if state.take_switch_accept(&req.caller_id, req.caller_alias.as_deref()).await => {
            accepted = true;
        }
        AuthPayload::UnattendedPassword { password } => {
            let mut limiter = state.auth_limiter.lock().await;
            if limiter.is_locked() {
                reject_reason = Some(format!(
                    "{REASON_INVALID_PASSWORD_PREFIX}Çok fazla hatalı deneme. 30 sn bekleyin."
                ));
            } else if has_unattended {
                if let Some(hash) = &settings.unattended_password_hash
                    && verify_unattended_password(password, hash)
                {
                    limiter.record_success();
                    accepted = true;
                } else {
                    limiter.record_failure();
                    reject_reason = Some(format!(
                        "{REASON_INVALID_PASSWORD_PREFIX}Gözetimsiz erişim şifresi hatalı."
                    ));
                }
            } else {
                reject_reason = Some("Bu cihazda gözetimsiz erişim kapalı.".into());
            }
        }
        AuthPayload::Interactive if has_unattended => {
            reject_reason = Some(REASON_PASSWORD_REQUIRED.to_string());
        }
        AuthPayload::Interactive | AuthPayload::ManualConsent => {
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

                {
                    use tauri::Manager;
                    if let Some(w) = app.get_webview_window("main") {
                        let _ = w.unminimize();
                        let _ = w.show();
                        let _ = w.set_focus();
                    }
                }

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
        .map_err(|e| format!("Tünel yanıtı gönderilemedi: {}", desk_net::format_error_chain(&e)))?;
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

    // Primary fast relay: persistent dual Cloudflare Binary WebSockets (zero egress fee, raw binary).
    // Seamlessly falls back to the PHP HTTPS-443 tunnel below if WSS fails or peer is older (<= v0.2.7).
    let (ws_handled, returned_cap) = crate::ws_relay::try_run_ws_host_session(
        req.tunnel_id.clone(),
        capturer,
        initial_bounds,
        settings.default_quality,
        permissions,
        stop_rx.clone(),
        app.clone(),
        Arc::clone(&state),
    )
    .await?;
    if ws_handled {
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
        return Ok(());
    }
    let capturer = returned_cap.ok_or_else(|| "Ekran yakalayıcı geri alınamadı.".to_string())?;

    let active_monitor = Arc::new(RwLock::new(0usize));
    let active_quality = Arc::new(RwLock::new(QualityPreset::Auto));
    let active_bounds = Arc::new(RwLock::new(initial_bounds));
    let quality_notify = Arc::new(tokio::sync::Notify::new());
    let input_wake = Arc::new(tokio::sync::Notify::new());
    let last_input_at_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
    // Adaptive bandwidth level (0 = full 1080p crisp .. 4 = 1280p fast). Never drops to blurry 800px!
    let adapt_level = Arc::new(std::sync::atomic::AtomicU8::new(0));
    let cap_adapt = Arc::clone(&adapt_level);
    let up_adapt = Arc::clone(&adapt_level);

    // Pipelined capture + concurrent upload via watch channel (latest frame wins, zero lag buildup!)
    let (frame_tx, mut frame_rx) =
        watch::channel::<Option<Arc<desk_capture::CapturedFrame>>>(None);
    let mut cap_stop = stop_rx.clone();
    let cap_mon = Arc::clone(&active_monitor);
    let cap_qual = Arc::clone(&active_quality);
    let cap_bounds = Arc::clone(&active_bounds);
    let cap_notify = Arc::clone(&quality_notify);
    let cap_input_wake = Arc::clone(&input_wake);
    let cap_last_input_ms = Arc::clone(&last_input_at_ms);
    let capture_task = tokio::spawn(async move {
        use std::sync::atomic::Ordering;
        let mut cap = capturer;
        let mut last_hash: Option<[u8; 32]> = None;
        let mut last_change_at = Instant::now();
        let mut refined_sent = false;
        let mut last_mon_refresh = Instant::now() - Duration::from_secs(10);

        loop {
            if *cap_stop.borrow() {
                break;
            }
            let mon_idx = *cap_mon.read().await;
            let qual = *cap_qual.read().await;
            // Crisp resolutions on unthrottled HTTPS-443 server (never blurry 800px!).
            const LEVELS: [(usize, u8); 5] = [
                (1920, 72),
                (1920, 60),
                (1600, 56),
                (1440, 50),
                (1280, 44),
            ];
            let min_level: u8 = if matches!(qual, QualityPreset::LowBandwidth) { 3 } else { 0 };
            let level = cap_adapt
                .load(Ordering::Relaxed)
                .max(min_level)
                .min(4);
            let (lvl_w, lvl_q) = LEVELS[level as usize];
            let idle_since_input =
                crate::state::now_ms().saturating_sub(cap_last_input_ms.load(Ordering::Relaxed));
            // Zero idle heartbeat traffic: only capture/upload when pixels actually change!
            let need_refine = matches!(qual, QualityPreset::Auto | QualityPreset::Balanced)
                && !refined_sent
                && last_hash.is_some()
                && last_change_at.elapsed() >= Duration::from_millis(450)
                && idle_since_input >= 550;

            let (opts, min_interval, hash_arg) = match qual {
                QualityPreset::Ultra => (
                    desk_capture::CaptureOptions {
                        jpeg_quality: 92,
                        max_width: None,
                        sharp_chroma_444: true,
                        allow_dirty_rect: false,
                    },
                    Duration::from_millis(40),
                    last_hash,
                ),
                QualityPreset::High => (
                    desk_capture::CaptureOptions {
                        jpeg_quality: 86,
                        max_width: Some(1920),
                        sharp_chroma_444: true,
                        allow_dirty_rect: false,
                    },
                    Duration::from_millis(40),
                    last_hash,
                ),
                QualityPreset::LowBandwidth => (
                    desk_capture::CaptureOptions {
                        jpeg_quality: 44,
                        max_width: Some(1280),
                        sharp_chroma_444: false,
                        allow_dirty_rect: false,
                    },
                    Duration::from_millis(75),
                    last_hash,
                ),
                QualityPreset::Auto | QualityPreset::Balanced => {
                    if need_refine {
                        (
                            desk_capture::CaptureOptions {
                                jpeg_quality: 84,
                                max_width: Some(1920),
                                sharp_chroma_444: false,
                                allow_dirty_rect: false,
                            },
                            Duration::from_millis(50),
                            None,
                        )
                    } else {
                        (
                            desk_capture::CaptureOptions {
                                jpeg_quality: lvl_q,
                                max_width: Some(lvl_w),
                                sharp_chroma_444: false,
                                allow_dirty_rect: false,
                            },
                            Duration::from_millis(40),
                            last_hash,
                        )
                    }
                }
            };
            let refresh_mons = last_mon_refresh.elapsed() >= Duration::from_secs(3);

            let started = Instant::now();
            let res_pair = tokio::task::spawn_blocking(move || {
                let mons = if refresh_mons {
                    cap.monitors().ok()
                } else {
                    None
                };
                let res = cap.capture_frame_with_options(mon_idx, opts, hash_arg);
                (cap, mons, res)
            })
            .await;
            let Ok((returned_cap, mons_opt, res)) = res_pair else {
                break;
            };
            cap = returned_cap;

            if refresh_mons {
                last_mon_refresh = Instant::now();
            }
            if let Some(mons) = mons_opt
                && let Some(m) = mons.get(mon_idx).or_else(|| mons.first())
            {
                *cap_bounds.write().await = m.rect;
            }

            if let Ok(Some(frame)) = res {
                if need_refine {
                    refined_sent = true;
                } else {
                    if last_hash != Some(frame.hash) {
                        last_change_at = Instant::now();
                        refined_sent = false;
                    }
                    last_hash = Some(frame.hash);
                }
                let _ = frame_tx.send(Some(Arc::new(frame)));
            }

            let elapsed = started.elapsed();
            if elapsed < min_interval {
                tokio::select! {
                    _ = tokio::time::sleep(min_interval - elapsed) => {}
                    _ = cap_input_wake.notified() => {}
                    _ = cap_notify.notified() => {
                        last_hash = None;
                        refined_sent = false;
                    }
                    _ = cap_stop.changed() => { break; }
                }
            }
        }
    });

    let f_reg = reg_url.clone();
    let f_tid = req.tunnel_id.clone();
    let mut f_stop = stop_rx.clone();
    let upload_task = tokio::spawn(async move {
        let upload_client = desk_net::build_http_client(Duration::from_secs(6))
            .unwrap_or_else(|_| http_client());
        let mut seq = 0u64;
        let mut good_streak = 0u32;
        loop {
            tokio::select! {
                res = frame_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                }
                _ = f_stop.changed() => {
                    break;
                }
            }
            let Some(frame) = frame_rx.borrow_and_update().clone() else {
                continue;
            };
            seq += 1;
            let put_url = format!(
                "{f_reg}/api/v1/tunnel/frame?id={f_tid}&w={}&h={}&seq={seq}",
                frame.width, frame.height
            );
            let up_started = Instant::now();
            match upload_client
                .post(&put_url)
                .header("Content-Type", "application/octet-stream")
                .body(frame.jpeg_bytes.clone())
                .send()
                .await
            {
                Ok(r) if r.status().as_u16() == 410 || r.status().as_u16() == 404 => {
                    let _ = stop_tx.send(true);
                    break;
                }
                Ok(_) => {
                    // Adaptive bandwidth control: slow uploads => smaller/lighter frames; fast => restore quality.
                    let dur = up_started.elapsed();
                    let big_refine = frame.jpeg_bytes.len() > 200_000;
                    let cur = up_adapt.load(std::sync::atomic::Ordering::Relaxed);
                    if dur > Duration::from_millis(400) && !big_refine {
                        let step = if dur > Duration::from_millis(1200) { 2 } else { 1 };
                        up_adapt.store((cur + step).min(4), std::sync::atomic::Ordering::Relaxed);
                        good_streak = 0;
                    } else if dur < Duration::from_millis(260) {
                        good_streak += 1;
                        if good_streak >= 12 && cur > 0 {
                            up_adapt.store(cur - 1, std::sync::atomic::Ordering::Relaxed);
                            good_streak = 0;
                        }
                    }
                }
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
            }
        }
    });

    // Control event long-polling task (instant click/key delivery!)
    let ctrl_client = desk_net::build_http_client(Duration::from_secs(6))
        .unwrap_or_else(|_| http_client());
    let mut injector = create_injector();
    let mut file_rx = crate::clipboard_files::FileClipReceiver::new();
    let mut after_seq = 0u64;
    let mut c_stop = stop_rx.clone();
    loop {
        if *c_stop.borrow() {
            break;
        }
        let poll_started = Instant::now();
        let poll_url = format!(
            "{reg_url}/api/v1/tunnel/events?id={}&after={after_seq}&wait=2000",
            req.tunnel_id
        );
        let mut fast_empty = false;
        match ctrl_client.get(&poll_url).send().await {
            Ok(resp) if resp.status().as_u16() == 410 || resp.status().as_u16() == 404 => break,
            Ok(resp) if resp.status().is_success() => {
                if let Ok(parsed) = resp.json::<TunnelEventsResponse>().await {
                    after_seq = parsed.seq;
                    if parsed.events.is_empty() && poll_started.elapsed() < Duration::from_millis(120) {
                        fast_empty = true;
                    }
                    for msg in parsed.events {
                        match msg {
                            ControlMessage::Input(ev) => {
                                if permissions.allow_input {
                                    last_input_at_ms.store(
                                        crate::state::now_ms(),
                                        std::sync::atomic::Ordering::Relaxed,
                                    );
                                    let wake = matches!(
                                        ev,
                                        InputEvent::MouseButton { .. }
                                            | InputEvent::Key { .. }
                                            | InputEvent::MouseWheel { .. }
                                    );
                                    let bounds = *active_bounds.read().await;
                                    let _ = injector.inject(&ev, bounds);
                                    if wake {
                                        input_wake.notify_one();
                                    }
                                }
                            }
                            ControlMessage::ClipboardSync { text } => {
                                if permissions.allow_clipboard {
                                    tokio::task::spawn_blocking(move || {
                                        if let Ok(mut cb) = arboard::Clipboard::new() {
                                            let _ = cb.set_text(text);
                                        }
                                    });
                                }
                            }
                            ControlMessage::SwitchSidesRequest {
                                requester_target,
                                requester_label,
                            } => {
                                if permissions.allow_input {
                                    let _ = app.emit(
                                        "switch-sides-requested",
                                        serde_json::json!({
                                            "session_id": session_id,
                                            "target": requester_target,
                                            "label": requester_label,
                                        }),
                                    );
                                }
                            }
                            ControlMessage::RemoteRestart => {
                                if permissions.allow_input {
                                    tokio::task::spawn_blocking(|| {
                                        if let Err(e) =
                                            crate::clipboard_files::perform_local_restart()
                                        {
                                            tracing::warn!("HTTPS remote restart failed: {e}");
                                        }
                                    });
                                }
                            }
                            ControlMessage::FileClipStart {
                                batch_id,
                                file_idx,
                                file_count,
                                filename,
                                total_size,
                            } => {
                                if permissions.allow_clipboard
                                    && state.current_settings().clipboard_file_transfer
                                    && let Err(e) = file_rx.handle_start(
                                        &batch_id,
                                        file_idx,
                                        file_count,
                                        &filename,
                                        total_size,
                                    )
                                {
                                    tracing::warn!("HTTPS FileClipStart failed: {e}");
                                }
                            }
                            ControlMessage::FileClipChunk {
                                batch_id,
                                file_idx,
                                offset,
                                data_b64,
                            } => {
                                if permissions.allow_clipboard
                                    && state.current_settings().clipboard_file_transfer
                                    && let Err(e) = file_rx.handle_chunk(
                                        &batch_id,
                                        file_idx,
                                        offset,
                                        &data_b64,
                                    )
                                {
                                    tracing::warn!("HTTPS FileClipChunk failed: {e}");
                                }
                            }
                            ControlMessage::FileClipCommit {
                                batch_id,
                                file_idx,
                                blake3_hex,
                                auto_paste,
                            } => {
                                if permissions.allow_clipboard
                                    && state.current_settings().clipboard_file_transfer
                                    && let Ok(Some(ready)) = file_rx.handle_commit(
                                        &batch_id,
                                        file_idx,
                                        &blake3_hex,
                                        auto_paste,
                                        true,
                                    )
                                    && ready.auto_paste
                                    && permissions.allow_input
                                {
                                    tokio::time::sleep(Duration::from_millis(60)).await;
                                    let bounds = *active_bounds.read().await;
                                    let mod_key = if cfg!(target_os = "macos") {
                                        "MetaLeft"
                                    } else {
                                        "ControlLeft"
                                    };
                                    let _ = injector.inject(
                                        &InputEvent::Key {
                                            code: mod_key.into(),
                                            down: true,
                                        },
                                        bounds,
                                    );
                                    tokio::time::sleep(Duration::from_millis(20)).await;
                                    let _ = injector.inject(
                                        &InputEvent::Key {
                                            code: "KeyV".into(),
                                            down: true,
                                        },
                                        bounds,
                                    );
                                    tokio::time::sleep(Duration::from_millis(20)).await;
                                    let _ = injector.inject(
                                        &InputEvent::Key {
                                            code: "KeyV".into(),
                                            down: false,
                                        },
                                        bounds,
                                    );
                                    tokio::time::sleep(Duration::from_millis(20)).await;
                                    let _ = injector.inject(
                                        &InputEvent::Key {
                                            code: mod_key.into(),
                                            down: false,
                                        },
                                        bounds,
                                    );
                                    input_wake.notify_one();
                                }
                            }
                            ControlMessage::SelectMonitor { index } => {
                                *active_monitor.write().await = index;
                                quality_notify.notify_one();
                            }
                            ControlMessage::SetQuality { preset } => {
                                *active_quality.write().await = preset;
                                quality_notify.notify_one();
                            }
                            ControlMessage::Disconnect { .. } => {
                                let _ = injector.release_all();
                                capture_task.abort();
                                upload_task.abort();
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
            _ => {
                fast_empty = true;
            }
        }
        if fast_empty {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(45)) => {}
                _ = c_stop.changed() => { break; }
            }
        }
    }

    let _ = injector.release_all();
    capture_task.abort();
    upload_task.abort();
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
    manual_consent: bool,
    fallback_reason: Option<String>,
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
    let auth = if manual_consent {
        AuthPayload::ManualConsent
    } else if let Some(p) = password.filter(|p| !p.is_empty()) {
        AuthPayload::UnattendedPassword { password: p }
    } else {
        AuthPayload::Interactive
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
            message: format!("HTTPS tünele bağlanılamadı: {}", desk_net::format_error_chain(&e)),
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
                    let raw_reason = st.reason.unwrap_or_else(|| "Bağlantı reddedildi.".to_string());
                    let (code, message) = if raw_reason == REASON_PASSWORD_REQUIRED {
                        (
                            "password_required".to_string(),
                            "Bu cihazda şifreli erişim etkin. Bağlanmak için şifreyi girin."
                                .to_string(),
                        )
                    } else if let Some(msg) = raw_reason.strip_prefix(REASON_INVALID_PASSWORD_PREFIX) {
                        ("invalid_password".to_string(), msg.to_string())
                    } else {
                        ("rejected".to_string(), raw_reason)
                    };
                    return Err(ConnectErrorPayload {
                        code,
                        message,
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

    // Primary fast relay: try persistent dual Cloudflare Binary WebSockets (zero egress fee, raw binary).
    // If host is older (<= v0.2.7) or WSS is blocked, fall through seamlessly to PHP HTTPS-443.
    if let Some(started) = crate::ws_relay::try_connect_ws_client_session(
        opened.tunnel_id.clone(),
        session_id.clone(),
        target_input.clone(),
        status.host_id.clone(),
        status.host_alias.clone(),
        status.host_hostname.clone(),
        status.monitors.clone(),
        status.permissions,
        caller_id.clone(),
        caller_alias.clone(),
        reg_url.clone(),
        started_at,
        frame_channel.clone(),
        Arc::clone(&state),
        app.clone(),
    )
    .await
    {
        return Ok(started);
    }

    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<ControlMessage>(256);
    let local_ws_hub = state.local_ws.lock().await.clone();
    let (frame_sink, local_ws_url, local_ws_token) = if let Some(ref hub) = local_ws_hub {
        let sink = hub.register_session(session_id.clone(), ctrl_tx.clone(), frame_channel);
        (sink, Some(hub.ws_url()), Some(hub.token().to_string()))
    } else {
        (crate::local_ws::LocalFrameSink::fallback_only(frame_channel), None, None)
    };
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
    let rtt_ctrl = Arc::clone(&rtt_shared);
    let rtt_vid = Arc::clone(&rtt_shared);
    let fps_vid = Arc::clone(&fps_shared);
    let rtt_stats = Arc::clone(&rtt_shared);
    let fps_stats = Arc::clone(&fps_shared);
    let host_id_end = status.host_id.clone();
    let host_alias_end = status.host_alias.clone();

    let join = tokio::spawn(async move {
        // Control sender: zero-delay, order-preserving batching on a dedicated HTTPS keep-alive socket.
        // Clicks/keys NEVER wait behind video frames!
        let send_task = tokio::spawn(async move {
            let ctrl_client = desk_net::build_http_client(Duration::from_secs(6))
                .unwrap_or_else(|_| http_client());
            let url = format!("{reg_send}/api/v1/tunnel/events?id={tid_send}");
            // Quick initial RTT probe against health endpoint so toolbar shows real ms immediately.
            let p0 = Instant::now();
            if ctrl_client
                .get(format!("{reg_send}/api/v1/health"))
                .send()
                .await
                .is_ok()
            {
                *rtt_ctrl.lock().await = p0.elapsed().as_millis() as u64;
            }
            loop {
                let Some(first) = ctrl_rx.recv().await else {
                    break;
                };
                let mut batch: Vec<ControlMessage> = vec![first];
                while let Ok(next) = ctrl_rx.try_recv() {
                    batch.push(next);
                }
                // Collapse consecutive mouse-move runs to the latest position (keeps click/key order intact).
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
                    }
                    compact.push(msg);
                }
                let is_disc = compact
                    .iter()
                    .any(|m| matches!(m, ControlMessage::Disconnect { .. }));
                let post_t0 = Instant::now();
                if ctrl_client
                    .post(&url)
                    .json(&serde_json::json!({ "events": compact }))
                    .send()
                    .await
                    .is_ok()
                {
                    *rtt_ctrl.lock().await = post_t0.elapsed().as_millis() as u64;
                }
                if is_disc {
                    break;
                }
            }
        });

        // Video frame receiver over HTTPS GET long-polling with dedicated keep-alive client.
        let mut vid_task = tokio::spawn(async move {
            let vid_client = desk_net::build_http_client(Duration::from_secs(8))
                .unwrap_or_else(|_| http_client());
            let mut after = 0u64;
            let mut frames = 0u32;
            let mut window = Instant::now();
            loop {
                let t0 = Instant::now();
                let url = format!("{reg_vid}/api/v1/tunnel/frame?id={tid_vid}&after={after}&wait=2000");
                match vid_client.get(&url).send().await {
                    Ok(resp) if resp.status().as_u16() == 410 || resp.status().as_u16() == 404 => {
                        return "Oturum kapandı.".to_string();
                    }
                    Ok(resp) if resp.status().as_u16() == 204 => {
                        if t0.elapsed() < Duration::from_millis(120) {
                            tokio::time::sleep(Duration::from_millis(35)).await;
                        }
                    }
                    Ok(resp) if resp.status().is_success() => {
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
                        let body_t0 = Instant::now();
                        if let Ok(bytes) = resp.bytes().await
                            && !bytes.is_empty()
                        {
                            // Only update RTT from fast non-idle fetches so long-poll idle waits don't inflate ms.
                            let total_ms = t0.elapsed().as_millis() as u64;
                            if total_ms < 250 {
                                *rtt_vid.lock().await = total_ms;
                            } else {
                                let dl_ms = body_t0.elapsed().as_millis() as u64;
                                if dl_ms > 0 {
                                    let mut guard = rtt_vid.lock().await;
                                    if *guard == 0 {
                                        *guard = dl_ms;
                                    }
                                }
                            }
                            let mut payload = Vec::with_capacity(5 + bytes.len());
                            payload.push(desk_core::FRAME_CODEC_JPEG);
                            payload.extend_from_slice(&w.to_le_bytes());
                            payload.extend_from_slice(&h.to_le_bytes());
                            payload.extend_from_slice(&bytes);
                            frame_sink.send_frame(payload);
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
                        tokio::time::sleep(Duration::from_millis(150)).await;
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
        if let Some(hub) = state_task.local_ws.lock().await.as_ref() {
            hub.unregister_session(&sid_task);
        }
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
        fingerprint: match &fallback_reason {
            Some(r) => {
                let short: String = r.chars().take(70).collect();
                format!("HTTPS-443 · {short}")
            }
            None => "HTTPS-443".to_string(),
        },
        monitors: status.monitors,
        permissions: status.permissions,
        transport: TransportKind::Relay,
        local_ws_url,
        local_ws_token,
    })
}

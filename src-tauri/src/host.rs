use std::sync::Arc;
use std::time::{Duration, Instant};

use desk_capture::create_capturer;
use desk_core::{
    AuthPayload, ControlMessage, FRAME_CODEC_JPEG, FRAME_CODEC_JPEG_RECT, MonitorRect,
    PROTOCOL_VERSION, QualityPreset, REASON_INVALID_PASSWORD_PREFIX, REASON_PASSWORD_REQUIRED,
    SessionPermissions, safety_fingerprint_from_pubkey,
};
use desk_crypto::verify_unattended_password;
use desk_input::create_injector;
use desk_net::{DeskEndpoint, read_control_message, write_control_message, write_frame_codec};
use iroh::endpoint::Connection;
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::{RwLock, oneshot, watch};
use tracing::{info, warn};
use uuid::Uuid;

use crate::state::{AppState, IncomingDecision, now_ms};

#[derive(Debug, Clone, Serialize)]
pub struct IncomingRequestPayload {
    pub request_id: String,
    pub caller_id: String,
    pub caller_alias: Option<String>,
    pub caller_hostname: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HostSessionEvent {
    pub session_id: String,
    pub active: bool,
    pub caller_label: String,
    pub caller_id: String,
    pub allow_input: bool,
    pub allow_clipboard: bool,
}

pub async fn run_host_loop(ep: DeskEndpoint, state: Arc<AppState>, app: AppHandle) {
    info!("Host listener ready on {}", ep.endpoint_id_hex);
    while let Some(conn) = ep.accept().await {
        let state_c = Arc::clone(&state);
        let app_c = app.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_incoming_connection(conn, state_c, app_c).await {
                warn!("Incoming session ended: {e}");
            }
        });
    }
}

async fn handle_incoming_connection(
    conn: Connection,
    state: Arc<AppState>,
    app: AppHandle,
) -> Result<(), String> {
    let remote_eid = conn.remote_id();
    let fingerprint = safety_fingerprint_from_pubkey(remote_eid.as_bytes());

    let (mut ctrl_send, mut ctrl_recv) = conn
        .accept_bi()
        .await
        .map_err(|e| format!("Control bi-stream accept failed: {e}"))?;
    let _ = ctrl_send.set_priority(10);

    let first_msg = read_control_message(&mut ctrl_recv)
        .await
        .map_err(|e| e.to_string())?;

    let (protocol_version, caller_id, caller_alias, caller_hostname, auth, supports_cursor) =
        match first_msg {
            ControlMessage::Hello {
                protocol_version,
                caller_id,
                caller_alias,
                caller_hostname,
                auth,
                supports_cursor,
            } => (
                protocol_version,
                caller_id,
                caller_alias,
                caller_hostname,
                auth,
                supports_cursor,
            ),
            _ => return Err("Beklenmeyen ilk mesaj".into()),
        };

    if protocol_version != PROTOCOL_VERSION {
        let _ = write_control_message(
            &mut ctrl_send,
            &ControlMessage::HelloResponse {
                accepted: false,
                reason: Some("Protokol sürümü uyumsuz.".into()),
                host_id: String::new(),
                host_alias: None,
                host_hostname: String::new(),
                monitors: Vec::new(),
                permissions: SessionPermissions::default(),
            },
        )
        .await;
        return Err("Protocol mismatch".into());
    }

    let settings = state.current_settings();
    let has_unattended = settings.allow_unattended && settings.unattended_password_hash.is_some();
    let mut permissions = SessionPermissions {
        allow_input: true,
        allow_clipboard: true,
    };
    let mut accepted = false;
    let mut reject_reason: Option<String> = None;

    match &auth {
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
            // Host has unattended password configured — ask caller for password instead of popping manual consent!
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
                        caller_id: caller_id.clone(),
                        caller_alias: caller_alias.clone(),
                        caller_hostname: caller_hostname.clone(),
                        fingerprint,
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
                    Ok(Ok(_)) => {
                        reject_reason = Some("Kullanıcı bağlantı isteğini reddetti.".into());
                    }
                    _ => {
                        reject_reason = Some("Bağlantı onayı zaman aşımına uğradı.".into());
                    }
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
        let _ = write_control_message(
            &mut ctrl_send,
            &ControlMessage::HelloResponse {
                accepted: false,
                reason: reject_reason,
                host_id,
                host_alias,
                host_hostname,
                monitors: Vec::new(),
                permissions,
            },
        )
        .await;
        return Ok(());
    }

    // Enumerate host monitors safely.
    let capturer = create_capturer();
    let monitor_descs = capturer.monitors().unwrap_or_default();
    let monitor_infos = monitor_descs.iter().map(|m| m.info.clone()).collect();
    let initial_bounds = monitor_descs
        .first()
        .map(|m| m.rect)
        .unwrap_or(MonitorRect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        });

    write_control_message(
        &mut ctrl_send,
        &ControlMessage::HelloResponse {
            accepted: true,
            reason: None,
            host_id,
            host_alias,
            host_hostname,
            monitors: monitor_infos,
            permissions,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    let session_id = Uuid::new_v4().to_string();
    let (stop_tx, stop_rx) = watch::channel(false);
    state
        .host_sessions
        .lock()
        .await
        .insert(session_id.clone(), stop_tx);

    let caller_label = caller_alias
        .clone()
        .unwrap_or_else(|| format!("{} ({})", caller_hostname, caller_id));

    let _ = app.emit(
        "host-session-status",
        HostSessionEvent {
            session_id: session_id.clone(),
            active: true,
            caller_label: caller_label.clone(),
            caller_id: caller_id.clone(),
            allow_input: permissions.allow_input,
            allow_clipboard: permissions.allow_clipboard,
        },
    );

    let active_monitor = Arc::new(RwLock::new(0usize));
    let active_quality = Arc::new(RwLock::new(settings.default_quality));
    let active_bounds = Arc::new(RwLock::new(initial_bounds));
    let quality_notify = Arc::new(tokio::sync::Notify::new());
    let send_lock = Arc::new(tokio::sync::Mutex::new(ctrl_send));

    // Credit-based QUIC flow control with latest-frame-wins queue and adaptive pacing.
    // Control stream runs at priority 10, video at -10 so input/ack ALWAYS preempts video.
    let sent_seq = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let acked_seq = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let peer_acks_frames = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let last_ack_rtt_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let last_frame_bytes = Arc::new(std::sync::atomic::AtomicU64::new(0));
    // Rolling measured link throughput in bytes/sec (0 = unknown yet).
    // Free public relays (e.g. n0) cap around ~45 KB/s; LAN/direct P2P is >1 MB/s.
    let throughput_bps = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let last_sent_at_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let last_input_at_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let probe_seq = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let probe_sent_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let probe_bytes = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let last_write_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let min_rtt_ms = Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));
    let adapt_level = Arc::new(std::sync::atomic::AtomicU8::new(0));
    let good_streak = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let ack_notify = Arc::new(tokio::sync::Notify::new());
    let input_wake = Arc::new(tokio::sync::Notify::new());
    let mouse_down = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let (frame_tx, mut frame_rx) =
        watch::channel::<Option<Arc<Vec<desk_capture::CapturedFrame>>>>(None);
    let mut video_send = conn
        .open_uni()
        .await
        .map_err(|e| format!("Video uni-stream open failed: {e}"))?;
    let _ = video_send.set_priority(-10);

    let mut cap_stop = stop_rx.clone();
    let vid_monitor = Arc::clone(&active_monitor);
    let vid_quality = Arc::clone(&active_quality);
    let vid_bounds = Arc::clone(&active_bounds);
    let cap_notify = Arc::clone(&quality_notify);
    let cap_input_wake = Arc::clone(&input_wake);
    let cap_sent = Arc::clone(&sent_seq);
    let cap_acked = Arc::clone(&acked_seq);
    let cap_peer_acks = Arc::clone(&peer_acks_frames);
    let cap_last_rtt = Arc::clone(&last_ack_rtt_ms);
    let cap_last_bytes = Arc::clone(&last_frame_bytes);
    let cap_throughput = Arc::clone(&throughput_bps);
    let cap_last_sent_ms = Arc::clone(&last_sent_at_ms);
    let cap_last_input_ms = Arc::clone(&last_input_at_ms);
    let cap_adapt = Arc::clone(&adapt_level);
    let cap_ack_notify = Arc::clone(&ack_notify);
    let cap_send_lock = Arc::clone(&send_lock);

    let capture_task = tokio::spawn(async move {
        use std::sync::atomic::Ordering;
        let mut cap = capturer;
        let mut last_hash: Option<[u8; 32]> = None;
        let mut last_change_at = Instant::now();
        let mut refined_sent = false;
        let mut last_sent_was_native = false;
        let mut last_mon_refresh = Instant::now() - Duration::from_secs(10);
        let mut last_cursor: Option<&'static str> = None;
        // Fast P2P / LAN levels (when throughput >= 150 KB/s): native res + dirty-rect.
        const AUTO_LEVELS: [(Option<usize>, u8); 5] = [
            (None, 72),       // Level 0: Native res + dirty-rect, crisp
            (None, 58),       // Level 1: Native res + dirty-rect, fast
            (None, 46),       // Level 2: Native res + dirty-rect, compact
            (Some(1440), 46), // Level 3: Moderate congestion
            (Some(1280), 40), // Level 4: Heavy congestion
        ];

        loop {
            if *cap_stop.borrow() {
                break;
            }
            let level = cap_adapt.load(Ordering::Relaxed).min(4);
            let rtt_now = cap_last_rtt.load(Ordering::Relaxed);
            let bytes_now = cap_last_bytes.load(Ordering::Relaxed);
            let bps = cap_throughput.load(Ordering::Relaxed);
            // Slow relay detected when measured throughput is below 150 KB/s (e.g. n0 relay ~45 KB/s).
            let slow_relay = bps > 0 && bps < 150_000;

            // Allow 8 in-flight chunks (2 full 4-strip frames) on fast LAN/P2P links for true 60 FPS!
            // On slow public relays (~45 KB/s), strict stop-and-wait (max 1) prevents bufferbloat.
            let fast_link = !slow_relay && (rtt_now == 0 || rtt_now <= 80);
            let max_in_flight = if fast_link {
                8u64
            } else if !slow_relay && rtt_now <= 160 && bytes_now <= 60_000 {
                2u64
            } else {
                1u64
            };

            let s = cap_sent.load(Ordering::Relaxed);
            let a = cap_acked.load(Ordering::Relaxed);
            let last_ms = cap_last_sent_ms.load(Ordering::Relaxed);
            let ack_supported = cap_peer_acks.load(Ordering::Relaxed);
            // Once peer sends even 1 FrameAck, NEVER bypass flow control on a short timer (10s dead-link watchdog only).
            let watchdog_ms = if ack_supported { 10_000 } else { 2_500 };
            if s.saturating_sub(a) >= max_in_flight
                && last_ms > 0
                && now_ms().saturating_sub(last_ms) < watchdog_ms
            {
                tokio::select! {
                    _ = cap_ack_notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(35)) => {}
                    _ = cap_stop.changed() => { break; }
                }
                continue;
            }

            let mon_idx = *vid_monitor.read().await;
            let quality = *vid_quality.read().await;
            let frame_interval = Duration::from_millis((1000 / quality.target_fps()).max(16));
            // NO periodic full-screen heartbeat! Control Ping (1s) keeps QUIC alive;
            // sending pointless 150 KB full frames on idle screens saturates 45 KB/s relays for 4+ seconds!
            let idle_since_input =
                now_ms().saturating_sub(cap_last_input_ms.load(Ordering::Relaxed));
            let active_motion = idle_since_input < 550;
            let need_refine = matches!(quality, QualityPreset::Auto | QualityPreset::Balanced)
                && !refined_sent
                && last_hash.is_some()
                && last_change_at.elapsed() >= Duration::from_millis(500)
                && idle_since_input >= 700;

            let (opts, hash_arg) = match quality {
                QualityPreset::Ultra => (
                    desk_capture::CaptureOptions {
                        jpeg_quality: 94,
                        max_width: None,
                        sharp_chroma_444: true,
                        allow_dirty_rect: last_sent_was_native,
                    },
                    last_hash,
                ),
                QualityPreset::High => (
                    desk_capture::CaptureOptions {
                        jpeg_quality: if slow_relay { 78 } else { 86 },
                        max_width: None,
                        sharp_chroma_444: !slow_relay,
                        allow_dirty_rect: last_sent_was_native,
                    },
                    last_hash,
                ),
                QualityPreset::LowBandwidth => (
                    desk_capture::CaptureOptions {
                        jpeg_quality: 38,
                        max_width: Some(960),
                        sharp_chroma_444: false,
                        allow_dirty_rect: false,
                    },
                    last_hash,
                ),
                QualityPreset::Auto | QualityPreset::Balanced => {
                    if need_refine {
                        // Single crisp native-res frame once motion stops, so subsequent clicks/typing
                        // can use tiny 2-15 KB native dirty-rects!
                        (
                            desk_capture::CaptureOptions {
                                jpeg_quality: if slow_relay { 76 } else { 88 },
                                max_width: None,
                                sharp_chroma_444: !slow_relay,
                                allow_dirty_rect: false,
                            },
                            None,
                        )
                    } else if slow_relay && active_motion && bytes_now > 55_000 {
                        // Large full-screen change on slow relay: stay at readable 1280p (never blurry 960px!).
                        (
                            desk_capture::CaptureOptions {
                                jpeg_quality: 44,
                                max_width: Some(1280),
                                sharp_chroma_444: false,
                                allow_dirty_rect: false,
                            },
                            last_hash,
                        )
                    } else {
                        let (mw, jq) = if slow_relay {
                            // Keep native res so small clicks/cursor/text changes send tiny 2-15 KB dirty-rects!
                            (None, 52)
                        } else {
                            AUTO_LEVELS[level as usize]
                        };
                        (
                            desk_capture::CaptureOptions {
                                jpeg_quality: jq,
                                max_width: mw,
                                sharp_chroma_444: false,
                                allow_dirty_rect: last_sent_was_native,
                            },
                            last_hash,
                        )
                    }
                }
            };
            let refresh_mons = last_mon_refresh.elapsed() >= Duration::from_secs(3);

            let started = Instant::now();
            let frame_res = tokio::task::spawn_blocking(move || {
                let mons = if refresh_mons {
                    cap.monitors().ok()
                } else {
                    None
                };
                let cursor_shape = if supports_cursor {
                    cap.cursor_css_shape()
                } else {
                    None
                };
                let res = cap.capture_tiles_with_options(mon_idx, opts, hash_arg, 0);
                (cap, mons, cursor_shape, res)
            })
            .await;

            let Ok((returned_cap, mons_opt, cursor_shape, res)) = frame_res else {
                break;
            };
            cap = returned_cap;

            if refresh_mons {
                last_mon_refresh = Instant::now();
            }
            if let Some(mons) = mons_opt
                && let Some(m) = mons.get(mon_idx).or_else(|| mons.first())
            {
                *vid_bounds.write().await = m.rect;
            }
            if let Some(shape) = cursor_shape
                && last_cursor != Some(shape)
            {
                last_cursor = Some(shape);
                let mut s = cap_send_lock.lock().await;
                let _ = write_control_message(
                    &mut s,
                    &ControlMessage::CursorShape {
                        shape: shape.to_string(),
                    },
                )
                .await;
            }

            match res {
                Ok(tiles) if !tiles.is_empty() => {
                    let first_hash = tiles[0].hash;
                    last_sent_was_native = opts.max_width.is_none();
                    if need_refine {
                        refined_sent = true;
                    } else {
                        if last_hash != Some(first_hash) {
                            last_change_at = Instant::now();
                            refined_sent = false;
                        }
                        last_hash = Some(first_hash);
                    }
                    if frame_tx.send(Some(Arc::new(tiles))).is_err() {
                        break;
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    warn!("Screen capture error: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }

            let elapsed = started.elapsed();
            if elapsed < frame_interval {
                tokio::select! {
                    _ = tokio::time::sleep(frame_interval - elapsed) => {}
                    _ = cap_input_wake.notified() => {}
                    _ = cap_notify.notified() => {
                        last_hash = None;
                        refined_sent = false;
                        last_sent_was_native = false;
                    }
                    _ = cap_stop.changed() => { break; }
                }
            }
        }
    });

    let mut send_stop = stop_rx.clone();
    let send_seq_ref = Arc::clone(&sent_seq);
    let send_last_ms_ref = Arc::clone(&last_sent_at_ms);
    let send_probe_seq = Arc::clone(&probe_seq);
    let send_probe_ms = Arc::clone(&probe_sent_ms);
    let send_probe_bytes = Arc::clone(&probe_bytes);
    let send_write_ms = Arc::clone(&last_write_ms);
    let send_last_bytes = Arc::clone(&last_frame_bytes);
    let send_last_rtt = Arc::clone(&last_ack_rtt_ms);
    let send_adapt = Arc::clone(&adapt_level);
    let send_streak = Arc::clone(&good_streak);
    let send_acked_ref = Arc::clone(&acked_seq);
    let video_send_task = tokio::spawn(async move {
        use std::sync::atomic::Ordering;
        let mut seq = 0u64;
        loop {
            let frame_opt = tokio::select! {
                res = frame_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                    frame_rx.borrow_and_update().clone()
                }
                _ = send_stop.changed() => {
                    break;
                }
            };
            let Some(tiles) = frame_opt else {
                continue;
            };
            let mut failed = false;
            for frame in tiles.iter() {
                seq += 1;
                let payload_bytes = frame.jpeg_bytes.len() as u64;
                let is_full_frame = frame.dirty_rect.is_none();
                let write_started = Instant::now();
                let write_res = if let Some(r) = frame.dirty_rect {
                    let mut payload = Vec::with_capacity(8 + frame.jpeg_bytes.len());
                    payload.extend_from_slice(&r.x.to_le_bytes());
                    payload.extend_from_slice(&r.y.to_le_bytes());
                    payload.extend_from_slice(&r.width.to_le_bytes());
                    payload.extend_from_slice(&r.height.to_le_bytes());
                    payload.extend_from_slice(&frame.jpeg_bytes);
                    write_frame_codec(
                        &mut video_send,
                        FRAME_CODEC_JPEG_RECT,
                        frame.width,
                        frame.height,
                        seq,
                        &payload,
                    )
                    .await
                } else {
                    write_frame_codec(
                        &mut video_send,
                        FRAME_CODEC_JPEG,
                        frame.width,
                        frame.height,
                        seq,
                        &frame.jpeg_bytes,
                    )
                    .await
                };
                if write_res.is_err() {
                    failed = true;
                    break;
                }
                let write_ms = write_started.elapsed().as_millis() as u64;
                let sent_ts = now_ms();
                send_last_bytes.store(payload_bytes, Ordering::Relaxed);
                send_write_ms.store(write_ms, Ordering::Relaxed);
                send_last_ms_ref.store(sent_ts, Ordering::Relaxed);
                send_seq_ref.store(seq, Ordering::Relaxed);

                if is_full_frame
                    && payload_bytes > 120_000
                    && send_last_rtt.load(Ordering::Relaxed) > 180
                {
                    let cur = send_adapt.load(Ordering::Relaxed);
                    if cur < 3 {
                        send_adapt.store(cur + 1, Ordering::Relaxed);
                        send_streak.store(0, Ordering::Relaxed);
                    }
                }

                let prev_probe = send_probe_seq.load(Ordering::Relaxed);
                if prev_probe == 0 || send_acked_ref.load(Ordering::Relaxed) >= prev_probe {
                    send_probe_ms.store(sent_ts, Ordering::Relaxed);
                    send_probe_bytes.store(payload_bytes, Ordering::Relaxed);
                    send_probe_seq.store(seq, Ordering::Relaxed);
                }

                if write_ms > 350 {
                    let cur = send_adapt.load(Ordering::Relaxed);
                    send_adapt.store(cur.saturating_add(2).min(4), Ordering::Relaxed);
                    send_streak.store(0, Ordering::Relaxed);
                } else if write_ms > 180 {
                    let cur = send_adapt.load(Ordering::Relaxed);
                    send_adapt.store(cur.saturating_add(1).min(4), Ordering::Relaxed);
                    send_streak.store(0, Ordering::Relaxed);
                }
            }
            if failed {
                break;
            }
        }
    });

    // Control receiver loop
    let mut injector = create_injector();
    let mut ctrl_stop = stop_rx.clone();
    loop {
        use std::sync::atomic::Ordering;
        let msg = tokio::select! {
            res = read_control_message(&mut ctrl_recv) => {
                match res {
                    Ok(m) => m,
                    Err(_) => break,
                }
            }
            _ = ctrl_stop.changed() => {
                let mut s = send_lock.lock().await;
                let _ = write_control_message(
                    &mut s,
                    &ControlMessage::Disconnect { reason: "Oturum ana bilgisayar tarafından sonlandırıldı.".into() },
                ).await;
                break;
            }
        };

        match msg {
            ControlMessage::Input(ev) => {
                if permissions.allow_input {
                    last_input_at_ms.store(now_ms(), Ordering::Relaxed);
                    if let desk_core::InputEvent::MouseButton { down, .. } = ev {
                        mouse_down.store(down, Ordering::Relaxed);
                    }
                    let is_drag_move = matches!(ev, desk_core::InputEvent::MouseMove { .. })
                        && mouse_down.load(Ordering::Relaxed);
                    let wake = is_drag_move
                        || matches!(
                            ev,
                            desk_core::InputEvent::MouseButton { .. }
                                | desk_core::InputEvent::Key { .. }
                                | desk_core::InputEvent::MouseWheel { .. }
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
            ControlMessage::SelectMonitor { index } => {
                *active_monitor.write().await = index;
                quality_notify.notify_one();
            }
            ControlMessage::SetQuality { preset } => {
                *active_quality.write().await = preset;
                quality_notify.notify_one();
            }
            ControlMessage::Ping { ts_ms } => {
                let mut s = send_lock.lock().await;
                let _ = write_control_message(&mut s, &ControlMessage::Pong { ts_ms }).await;
            }
            ControlMessage::FrameAck { seq } => {
                peer_acks_frames.store(true, Ordering::Relaxed);
                acked_seq.fetch_max(seq, Ordering::Relaxed);
                let p_seq = probe_seq.load(Ordering::Relaxed);
                if p_seq > 0 && seq >= p_seq {
                    let p_ms = probe_sent_ms.load(Ordering::Relaxed);
                    if probe_seq
                        .compare_exchange(p_seq, 0, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok()
                        && p_ms > 0
                    {
                        let ack_delay_ms = now_ms().saturating_sub(p_ms);
                        last_ack_rtt_ms.store(ack_delay_ms, Ordering::Relaxed);
                        let p_bytes = probe_bytes.load(Ordering::Relaxed);
                        if p_bytes >= 16_000 && ack_delay_ms > 0 {
                            let sample_bps = p_bytes.saturating_mul(1000) / ack_delay_ms;
                            let prev_bps = throughput_bps.load(Ordering::Relaxed);
                            let smoothed = if prev_bps == 0 {
                                sample_bps
                            } else {
                                (prev_bps * 3 + sample_bps) / 4
                            };
                            throughput_bps.store(smoothed, Ordering::Relaxed);
                        }
                        let baseline = min_rtt_ms.fetch_min(ack_delay_ms.max(10), Ordering::Relaxed);
                        let min_rtt = baseline.min(ack_delay_ms.max(10));
                        let excess_ms = ack_delay_ms.saturating_sub(min_rtt);
                        let w_ms = last_write_ms.load(Ordering::Relaxed);
                        // React only to real queueing bloat above the relay/P2P baseline RTT.
                        if excess_ms > 650 || w_ms > 450 {
                            let cur = adapt_level.load(Ordering::Relaxed);
                            adapt_level.store(cur.saturating_add(2).min(4), Ordering::Relaxed);
                            good_streak.store(0, Ordering::Relaxed);
                        } else if excess_ms > 300 || w_ms > 200 {
                            let cur = adapt_level.load(Ordering::Relaxed);
                            adapt_level.store(cur.saturating_add(1).min(4), Ordering::Relaxed);
                            good_streak.store(0, Ordering::Relaxed);
                        } else if excess_ms < 120 && w_ms < 60 {
                            let streak = good_streak.fetch_add(1, Ordering::Relaxed) + 1;
                            if streak >= 5 {
                                good_streak.store(0, Ordering::Relaxed);
                                let cur = adapt_level.load(Ordering::Relaxed);
                                adapt_level.store(cur.saturating_sub(1), Ordering::Relaxed);
                            }
                        } else {
                            good_streak.store(0, Ordering::Relaxed);
                        }
                    }
                }
                ack_notify.notify_one();
            }
            ControlMessage::Disconnect { .. } => break,
            _ => {}
        }
    }

    let _ = injector.release_all();
    capture_task.abort();
    video_send_task.abort();
    state.host_sessions.lock().await.remove(&session_id);
    let _ = app.emit(
        "host-session-status",
        HostSessionEvent {
            session_id,
            active: false,
            caller_label,
            caller_id,
            allow_input: false,
            allow_clipboard: false,
        },
    );
    Ok(())
}

#[allow(dead_code)]
fn _keep_quality(_q: QualityPreset) {}

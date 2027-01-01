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
use tokio::sync::{oneshot, watch};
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
        _ if state.take_switch_accept(&caller_id, caller_alias.as_deref()).await => {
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

    let active_monitor = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let active_quality = Arc::new(std::sync::atomic::AtomicU8::new(quality_to_u8(
        settings.default_quality,
    )));
    let active_bounds = Arc::new(std::sync::RwLock::new(initial_bounds));
    let force_refresh = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let wake_cv = Arc::new((std::sync::Mutex::new(0u64), std::sync::Condvar::new()));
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
    let auto_detect_link = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let pending_resolution =
        Arc::new(std::sync::Mutex::new(None::<(u32, u32, bool)>));
    let good_streak = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let mouse_down = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let (frame_tx, mut frame_rx) =
        watch::channel::<Option<Arc<desk_capture::CapturedFrame>>>(None);
    let (cursor_tx, mut cursor_rx) = tokio::sync::mpsc::channel::<&'static str>(16);
    let mut video_send = conn
        .open_uni()
        .await
        .map_err(|e| format!("Video uni-stream open failed: {e}"))?;
    let _ = video_send.set_priority(-10);

    // Lightweight async cursor-shape sender so the dedicated capture thread never blocks on QUIC.
    let cursor_send_lock = Arc::clone(&send_lock);
    let cursor_task = tokio::spawn(async move {
        while let Some(shape) = cursor_rx.recv().await {
            let mut s = cursor_send_lock.lock().await;
            if write_control_message(
                &mut s,
                &ControlMessage::CursorShape {
                    shape: shape.to_string(),
                },
            )
            .await
            .is_err()
            {
                break;
            }
        }
    });

    // Dedicated pinned OS thread for DXGI Desktop Duplication + AVX2 SIMD encode (<0.05ms Condvar wake!).
    let cap_stop_flag = Arc::clone(&stop_flag);
    let cap_wake = Arc::clone(&wake_cv);
    let cap_force = Arc::clone(&force_refresh);
    let vid_monitor = Arc::clone(&active_monitor);
    let vid_quality = Arc::clone(&active_quality);
    let vid_bounds = Arc::clone(&active_bounds);
    let cap_sent = Arc::clone(&sent_seq);
    let cap_acked = Arc::clone(&acked_seq);
    let cap_peer_acks = Arc::clone(&peer_acks_frames);
    let cap_last_rtt = Arc::clone(&last_ack_rtt_ms);
    let cap_last_bytes = Arc::clone(&last_frame_bytes);
    let cap_throughput = Arc::clone(&throughput_bps);
    let cap_last_sent_ms = Arc::clone(&last_sent_at_ms);
    let cap_last_input_ms = Arc::clone(&last_input_at_ms);
    let cap_adapt = Arc::clone(&adapt_level);
    let cap_auto_detect = Arc::clone(&auto_detect_link);
    let cap_pending_res = Arc::clone(&pending_resolution);

    let capture_thread = std::thread::Builder::new()
        .name("desk-host-cap".to_string())
        .spawn(move || {
            use std::sync::atomic::Ordering;
            let mut cap = capturer;
            let mut last_hash: Option<[u8; 32]> = None;
            let mut last_change_at = Instant::now();
            let mut refined_sent = false;
            let mut last_was_420_motion = false;
            let mut last_sent_was_native = false;
            let mut last_mon_refresh = Instant::now() - Duration::from_secs(10);
            let mut last_cursor: Option<&'static str> = None;
            // Auto delivers the highest sustainable native quality and steps down only under real link load.
            const AUTO_LEVELS: [(Option<usize>, u8); 5] = [
                (None, 90),
                (None, 76),
                (None, 62),
                (Some(1600), 54),
                (Some(1280), 46),
            ];

            loop {
                if cap_stop_flag.load(Ordering::Acquire) {
                    cap.restore_resolution();
                    break;
                }
                if let Ok(mut pr) = cap_pending_res.lock()
                    && let Some((rw, rh, restore)) = pr.take()
                {
                    let mon_idx = vid_monitor.load(Ordering::Relaxed);
                    if restore {
                        cap.restore_resolution();
                    } else if let Err(e) = cap.adapt_resolution(mon_idx, rw, rh) {
                        warn!("Resolution adapt skipped: {e}");
                    }
                    last_mon_refresh = Instant::now() - Duration::from_secs(10);
                    last_hash = None;
                    refined_sent = false;
                    last_sent_was_native = false;
                    last_was_420_motion = false;
                }
                if cap_force.swap(false, Ordering::AcqRel) {
                    last_hash = None;
                    refined_sent = false;
                    last_sent_was_native = false;
                    last_was_420_motion = false;
                }

                let auto_detect = cap_auto_detect.load(Ordering::Relaxed);
                let level = if auto_detect {
                    cap_adapt.load(Ordering::Relaxed).min(4)
                } else {
                    0
                };
                let rtt_now = cap_last_rtt.load(Ordering::Relaxed);
                let bytes_now = cap_last_bytes.load(Ordering::Relaxed);
                let bps = cap_throughput.load(Ordering::Relaxed);
                let slow_relay = auto_detect && bps > 0 && bps < 150_000;

                // 3 atomic frames in flight overlaps DXGI capture + QUIC + decode with zero RTT creep!
                let fast_link = !slow_relay && (rtt_now == 0 || rtt_now <= 80);
                let max_in_flight = if fast_link {
                    3u64
                } else if !slow_relay && rtt_now <= 160 && bytes_now <= 60_000 {
                    2u64
                } else {
                    1u64
                };

                let s = cap_sent.load(Ordering::Relaxed);
                let a = cap_acked.load(Ordering::Relaxed);
                let last_ms = cap_last_sent_ms.load(Ordering::Relaxed);
                let ack_supported = cap_peer_acks.load(Ordering::Relaxed);
                let watchdog_ms = if ack_supported { 10_000 } else { 2_500 };
                if s.saturating_sub(a) >= max_in_flight
                    && last_ms > 0
                    && now_ms().saturating_sub(last_ms) < watchdog_ms
                {
                    wait_wake(&cap_wake, Duration::from_millis(12));
                    continue;
                }

                let mon_idx = vid_monitor.load(Ordering::Relaxed);
                let quality = u8_to_quality(vid_quality.load(Ordering::Relaxed));
                let frame_interval = Duration::from_millis((1000 / quality.target_fps()).max(16));
                let idle_since_input =
                    now_ms().saturating_sub(cap_last_input_ms.load(Ordering::Relaxed));
                let active_motion = idle_since_input < 140;
                let heavy_motion = active_motion && bytes_now > 95_000;
                let need_refine = match quality {
                    QualityPreset::Ultra | QualityPreset::High => {
                        last_was_420_motion
                            && last_hash.is_some()
                            && last_change_at.elapsed() >= Duration::from_millis(120)
                            && idle_since_input >= 120
                    }
                    QualityPreset::Auto | QualityPreset::Balanced => {
                        !refined_sent
                            && last_hash.is_some()
                            && last_change_at.elapsed() >= Duration::from_millis(200)
                            && idle_since_input >= 200
                    }
                    QualityPreset::LowBandwidth => false,
                };

                let (opts, hash_arg, used_420_motion) = match quality {
                    QualityPreset::Ultra => {
                        if need_refine {
                            (
                                desk_capture::CaptureOptions {
                                    jpeg_quality: 94,
                                    max_width: None,
                                    sharp_chroma_444: true,
                                    allow_dirty_rect: false,
                                },
                                None,
                                false,
                            )
                        } else if heavy_motion {
                            (
                                desk_capture::CaptureOptions {
                                    jpeg_quality: 78,
                                    max_width: None,
                                    sharp_chroma_444: false,
                                    allow_dirty_rect: last_sent_was_native,
                                },
                                last_hash,
                                true,
                            )
                        } else {
                            (
                                desk_capture::CaptureOptions {
                                    jpeg_quality: 94,
                                    max_width: None,
                                    sharp_chroma_444: true,
                                    allow_dirty_rect: last_sent_was_native,
                                },
                                last_hash,
                                false,
                            )
                        }
                    }
                    QualityPreset::High => {
                        if need_refine {
                            (
                                desk_capture::CaptureOptions {
                                    jpeg_quality: if slow_relay { 78 } else { 86 },
                                    max_width: None,
                                    sharp_chroma_444: !slow_relay,
                                    allow_dirty_rect: false,
                                },
                                None,
                                false,
                            )
                        } else if heavy_motion && !slow_relay {
                            (
                                desk_capture::CaptureOptions {
                                    jpeg_quality: 72,
                                    max_width: None,
                                    sharp_chroma_444: false,
                                    allow_dirty_rect: last_sent_was_native,
                                },
                                last_hash,
                                true,
                            )
                        } else {
                            (
                                desk_capture::CaptureOptions {
                                    jpeg_quality: if slow_relay { 78 } else { 86 },
                                    max_width: None,
                                    sharp_chroma_444: !slow_relay,
                                    allow_dirty_rect: last_sent_was_native,
                                },
                                last_hash,
                                false,
                            )
                        }
                    }
                    QualityPreset::LowBandwidth => (
                        desk_capture::CaptureOptions {
                            jpeg_quality: 38,
                            max_width: Some(960),
                            sharp_chroma_444: false,
                            allow_dirty_rect: false,
                        },
                        last_hash,
                        false,
                    ),
                    QualityPreset::Auto | QualityPreset::Balanced => {
                        if need_refine {
                            (
                                desk_capture::CaptureOptions {
                                    jpeg_quality: if slow_relay { 76 } else { 88 },
                                    max_width: None,
                                    sharp_chroma_444: !slow_relay,
                                    allow_dirty_rect: false,
                                },
                                None,
                                false,
                            )
                        } else if slow_relay && active_motion && bytes_now > 55_000 {
                            (
                                desk_capture::CaptureOptions {
                                    jpeg_quality: 44,
                                    max_width: Some(1280),
                                    sharp_chroma_444: false,
                                    allow_dirty_rect: false,
                                },
                                last_hash,
                                false,
                            )
                        } else {
                            let (mw, jq) = if slow_relay {
                                (None, 58)
                            } else {
                                AUTO_LEVELS[level as usize]
                            };
                            let idle_crisp = !slow_relay
                                && level == 0
                                && !active_motion
                                && (rtt_now == 0 || rtt_now <= 40);
                            (
                                desk_capture::CaptureOptions {
                                    jpeg_quality: jq,
                                    max_width: mw,
                                    sharp_chroma_444: idle_crisp,
                                    allow_dirty_rect: last_sent_was_native,
                                },
                                last_hash,
                                !idle_crisp,
                            )
                        }
                    }
                };

                let started = Instant::now();
                if last_mon_refresh.elapsed() >= Duration::from_secs(3) {
                    last_mon_refresh = Instant::now();
                    if let Ok(mons) = cap.monitors()
                        && let Some(m) = mons.get(mon_idx).or_else(|| mons.first())
                        && let Ok(mut b) = vid_bounds.write()
                    {
                        *b = m.rect;
                    }
                }
                if supports_cursor
                    && let Some(shape) = cap.cursor_css_shape()
                    && last_cursor != Some(shape)
                {
                    last_cursor = Some(shape);
                    let _ = cursor_tx.try_send(shape);
                }

                match cap.capture_tiles_with_options(mon_idx, opts, hash_arg, 0) {
                    Ok(mut tiles) if !tiles.is_empty() => {
                        let frame = tiles.remove(0);
                        last_sent_was_native = opts.max_width.is_none();
                        last_was_420_motion = used_420_motion;
                        if need_refine {
                            refined_sent = true;
                        } else {
                            if last_hash != Some(frame.hash) {
                                last_change_at = Instant::now();
                                refined_sent = false;
                            }
                            last_hash = Some(frame.hash);
                        }
                        if frame_tx.send(Some(Arc::new(frame))).is_err() {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        warn!("Screen capture error: {e}");
                        wait_wake(&cap_wake, Duration::from_millis(120));
                    }
                }

                let elapsed = started.elapsed();
                if elapsed < frame_interval {
                    wait_wake(&cap_wake, frame_interval - elapsed);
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
            let Some(frame) = frame_opt else {
                continue;
            };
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
    });

    // Control receiver loop
    let mut injector = create_injector();
    let mut file_rx = crate::clipboard_files::FileClipReceiver::new();
    let mut chunks_since_ack = 0u32;
    let host_clip_seq = Arc::new(std::sync::atomic::AtomicU64::new(
        crate::clipboard_files::clipboard_seq_number(),
    ));
    let clip_watch_task = {
        #[cfg(windows)]
        {
            let lock_cw = Arc::clone(&send_lock);
            let seq_cw = Arc::clone(&host_clip_seq);
            let mut cw_stop = stop_rx.clone();
            let allow_cb = permissions.allow_clipboard;
            tokio::spawn(async move {
                if !allow_cb {
                    return;
                }
                let mut tick = tokio::time::interval(Duration::from_millis(500));
                tick.tick().await;
                loop {
                    tokio::select! {
                        _ = tick.tick() => {
                            let s = crate::clipboard_files::clipboard_seq_number();
                            if s != 0 && s != seq_cw.swap(s, std::sync::atomic::Ordering::Relaxed) {
                                let mut sink = lock_cw.lock().await;
                                if write_control_message(
                                    &mut sink,
                                    &ControlMessage::HostClipboardChanged,
                                )
                                .await
                                .is_err()
                                {
                                    break;
                                }
                            }
                        }
                        _ = cw_stop.changed() => break,
                    }
                }
            })
        }
        #[cfg(not(windows))]
        {
            tokio::spawn(async move {})
        }
    };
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
                    let is_sas = matches!(ev, desk_core::InputEvent::SendSas);
                    if let desk_core::InputEvent::MouseButton { down, .. } = ev {
                        mouse_down.store(down, Ordering::Relaxed);
                    }
                    let is_drag_move = matches!(ev, desk_core::InputEvent::MouseMove { .. })
                        && mouse_down.load(Ordering::Relaxed);
                    let wake = is_sas
                        || is_drag_move
                        || matches!(
                            ev,
                            desk_core::InputEvent::MouseButton { .. }
                                | desk_core::InputEvent::Key { .. }
                                | desk_core::InputEvent::MouseWheel { .. }
                        );
                    let bounds = active_bounds.read().map(|b| *b).unwrap_or(initial_bounds);
                    let res = injector.inject(&ev, bounds);
                    if is_sas {
                        force_refresh.store(true, Ordering::Release);
                        let (ok, message) = match res {
                            Ok(()) => (true, "Ctrl + Alt + Delete uygulandı.".into()),
                            Err(e) => (false, e.to_string()),
                        };
                        let mut s = send_lock.lock().await;
                        let _ = write_control_message(
                            &mut s,
                            &ControlMessage::ActionResult {
                                action: "send_sas".into(),
                                ok,
                                message,
                            },
                        )
                        .await;
                    }
                    if wake {
                        signal_wake(&wake_cv);
                    }
                }
            }
            ControlMessage::ClipboardSync { text } => {
                if permissions.allow_clipboard {
                    let seq_upd = Arc::clone(&host_clip_seq);
                    tokio::task::spawn_blocking(move || {
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            let _ = cb.set_text(text);
                            seq_upd.store(
                                crate::clipboard_files::clipboard_seq_number(),
                                std::sync::atomic::Ordering::Relaxed,
                            );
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
                    let send_lock_r = Arc::clone(&send_lock);
                    tokio::spawn(async move {
                        let res = tokio::task::spawn_blocking(
                            crate::clipboard_files::perform_local_restart,
                        )
                        .await;
                        let (ok, message) = match res {
                            Ok(Ok(())) => {
                                (true, "Uzak bilgisayar yeniden başlatılıyor...".into())
                            }
                            Ok(Err(e)) => {
                                warn!("Remote restart failed: {e}");
                                (false, e)
                            }
                            Err(e) => {
                                warn!("Remote restart task failed: {e}");
                                (false, format!("Yeniden başlatma görevi hatası: {e}"))
                            }
                        };
                        let mut s = send_lock_r.lock().await;
                        let _ = write_control_message(
                            &mut s,
                            &ControlMessage::ActionResult {
                                action: "restart".into(),
                                ok,
                                message,
                            },
                        )
                        .await;
                    });
                } else {
                    let mut s = send_lock.lock().await;
                    let _ = write_control_message(
                        &mut s,
                        &ControlMessage::ActionResult {
                            action: "restart".into(),
                            ok: false,
                            message: "Bu oturumda yeniden başlatma izni yok.".into(),
                        },
                    )
                    .await;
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
                    && let Err(e) =
                        file_rx.handle_start(&batch_id, file_idx, file_count, &filename, total_size)
                {
                    let mut s = send_lock.lock().await;
                    let _ = write_control_message(
                        &mut s,
                        &ControlMessage::FileClipAck {
                            batch_id,
                            ok: false,
                            message: e,
                        },
                    )
                    .await;
                }
            }
            ControlMessage::FileClipChunk {
                batch_id,
                file_idx,
                offset,
                data_b64,
            } => {
                if permissions.allow_clipboard && state.current_settings().clipboard_file_transfer {
                    match file_rx.handle_chunk(&batch_id, file_idx, offset, &data_b64) {
                        Ok(receipt) => {
                            chunks_since_ack += 1;
                            if receipt.out_of_order
                                || receipt.completed_file
                                || chunks_since_ack >= 8
                            {
                                chunks_since_ack = 0;
                                let mut s = send_lock.lock().await;
                                let _ = write_control_message(
                                    &mut s,
                                    &ControlMessage::FileClipChunkAck {
                                        batch_id,
                                        file_idx,
                                        next_offset: receipt.next_offset,
                                    },
                                )
                                .await;
                            }
                        }
                        Err(e) => {
                            let mut s = send_lock.lock().await;
                            let _ = write_control_message(
                                &mut s,
                                &ControlMessage::FileClipAck {
                                    batch_id,
                                    ok: false,
                                    message: e,
                                },
                            )
                            .await;
                        }
                    }
                }
            }
            ControlMessage::FileClipCommit {
                batch_id,
                file_idx,
                blake3_hex,
                auto_paste,
            } => {
                if permissions.allow_clipboard && state.current_settings().clipboard_file_transfer {
                    match file_rx.handle_commit(&batch_id, file_idx, &blake3_hex, auto_paste, true) {
                        Ok(Some(ready)) => {
                            host_clip_seq.store(
                                crate::clipboard_files::clipboard_seq_number(),
                                std::sync::atomic::Ordering::Relaxed,
                            );
                            let count = ready.paths.len();
                            let msg = format!("{count} dosya panoya kopyalandı.");
                            {
                                let mut s = send_lock.lock().await;
                                let _ = write_control_message(
                                    &mut s,
                                    &ControlMessage::FileClipAck {
                                        batch_id: ready.batch_id,
                                        ok: true,
                                        message: msg,
                                    },
                                )
                                .await;
                            }
                            if ready.auto_paste && permissions.allow_input {
                                tokio::time::sleep(Duration::from_millis(60)).await;
                                let bounds =
                                    active_bounds.read().map(|b| *b).unwrap_or(initial_bounds);
                                let mod_key = if cfg!(target_os = "macos") {
                                    "MetaLeft"
                                } else {
                                    "ControlLeft"
                                };
                                let _ = injector.inject(
                                    &desk_core::InputEvent::Key {
                                        code: mod_key.into(),
                                        down: true,
                                    },
                                    bounds,
                                );
                                tokio::time::sleep(Duration::from_millis(20)).await;
                                let _ = injector.inject(
                                    &desk_core::InputEvent::Key {
                                        code: "KeyV".into(),
                                        down: true,
                                    },
                                    bounds,
                                );
                                tokio::time::sleep(Duration::from_millis(20)).await;
                                let _ = injector.inject(
                                    &desk_core::InputEvent::Key {
                                        code: "KeyV".into(),
                                        down: false,
                                    },
                                    bounds,
                                );
                                tokio::time::sleep(Duration::from_millis(20)).await;
                                let _ = injector.inject(
                                    &desk_core::InputEvent::Key {
                                        code: mod_key.into(),
                                        down: false,
                                    },
                                    bounds,
                                );
                                signal_wake(&wake_cv);
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            let mut s = send_lock.lock().await;
                            let _ = write_control_message(
                                &mut s,
                                &ControlMessage::FileClipAck {
                                    batch_id,
                                    ok: false,
                                    message: e,
                                },
                            )
                            .await;
                        }
                    }
                }
            }
            ControlMessage::SelectMonitor { index } => {
                active_monitor.store(index, Ordering::Relaxed);
                force_refresh.store(true, Ordering::Release);
                signal_wake(&wake_cv);
            }
            ControlMessage::SetQuality { preset } => {
                active_quality.store(quality_to_u8(preset), Ordering::Relaxed);
                force_refresh.store(true, Ordering::Release);
                signal_wake(&wake_cv);
            }
            ControlMessage::AdaptResolution {
                width,
                height,
                restore,
            } => {
                if let Ok(mut pr) = pending_resolution.lock() {
                    *pr = Some((width, height, restore));
                }
                force_refresh.store(true, Ordering::Release);
                signal_wake(&wake_cv);
            }
            ControlMessage::SetAutoDetectLink { enabled } => {
                auto_detect_link.store(enabled, Ordering::Relaxed);
                if !enabled {
                    adapt_level.store(0, Ordering::Relaxed);
                    good_streak.store(0, Ordering::Relaxed);
                }
                force_refresh.store(true, Ordering::Release);
                signal_wake(&wake_cv);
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
                signal_wake(&wake_cv);
            }
            ControlMessage::Disconnect { .. } => break,
            _ => {}
        }
    }

    let _ = injector.release_all();
    stop_flag.store(true, std::sync::atomic::Ordering::Release);
    signal_wake(&wake_cv);
    video_send_task.abort();
    cursor_task.abort();
    clip_watch_task.abort();
    if let Ok(handle) = capture_thread {
        let _ = handle.join();
    }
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

fn quality_to_u8(q: QualityPreset) -> u8 {
    match q {
        QualityPreset::Auto => 0,
        QualityPreset::Ultra => 1,
        QualityPreset::High => 2,
        QualityPreset::Balanced => 3,
        QualityPreset::LowBandwidth => 4,
    }
}

fn u8_to_quality(v: u8) -> QualityPreset {
    match v {
        1 => QualityPreset::Ultra,
        2 => QualityPreset::High,
        3 => QualityPreset::Balanced,
        4 => QualityPreset::LowBandwidth,
        _ => QualityPreset::Auto,
    }
}

fn signal_wake(pair: &(std::sync::Mutex<u64>, std::sync::Condvar)) {
    let (lock, cv) = pair;
    if let Ok(mut g) = lock.lock() {
        *g = g.wrapping_add(1);
        cv.notify_one();
    }
}

fn wait_wake(pair: &(std::sync::Mutex<u64>, std::sync::Condvar), dur: Duration) {
    let (lock, cv) = pair;
    if let Ok(g) = lock.lock() {
        let _ = cv.wait_timeout(g, dur);
    }
}

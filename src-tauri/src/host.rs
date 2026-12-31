use std::sync::Arc;
use std::time::{Duration, Instant};

use desk_capture::create_capturer;
use desk_core::{
    AuthPayload, ControlMessage, MonitorRect, PROTOCOL_VERSION, QualityPreset,
    REASON_INVALID_PASSWORD_PREFIX, REASON_PASSWORD_REQUIRED, SessionPermissions,
    safety_fingerprint_from_pubkey,
};
use desk_crypto::verify_unattended_password;
use desk_input::create_injector;
use desk_net::{DeskEndpoint, read_control_message, write_control_message, write_frame};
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

    let first_msg = read_control_message(&mut ctrl_recv)
        .await
        .map_err(|e| e.to_string())?;

    let (protocol_version, caller_id, caller_alias, caller_hostname, auth) = match first_msg {
        ControlMessage::Hello {
            protocol_version,
            caller_id,
            caller_alias,
            caller_hostname,
            auth,
        } => (
            protocol_version,
            caller_id,
            caller_alias,
            caller_hostname,
            auth,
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

    // Pipelined capture + concurrent QUIC send (latest frame wins, zero lag buildup!)
    let (frame_tx, mut frame_rx) =
        tokio::sync::watch::channel::<Option<Arc<desk_capture::CapturedFrame>>>(None);
    let mut video_send = conn
        .open_uni()
        .await
        .map_err(|e| format!("Video uni-stream open failed: {e}"))?;
    let mut cap_stop = stop_rx.clone();
    let vid_monitor = Arc::clone(&active_monitor);
    let vid_quality = Arc::clone(&active_quality);
    let vid_bounds = Arc::clone(&active_bounds);
    let cap_notify = Arc::clone(&quality_notify);

    let capture_task = tokio::spawn(async move {
        let mut cap = capturer;
        let mut last_hash: Option<[u8; 32]> = None;
        let mut last_change_at = Instant::now();
        let mut refined_sent = false;
        let mut last_sent = Instant::now() - Duration::from_secs(10);
        let mut last_mon_refresh = Instant::now() - Duration::from_secs(10);

        loop {
            if *cap_stop.borrow() {
                break;
            }
            let mon_idx = *vid_monitor.read().await;
            let quality = *vid_quality.read().await;
            let frame_interval = Duration::from_millis((1000 / quality.target_fps()).max(25));
            let need_heartbeat = last_sent.elapsed() > Duration::from_millis(1800);
            let need_refine = matches!(quality, QualityPreset::Auto | QualityPreset::Balanced)
                && !refined_sent
                && last_hash.is_some()
                && last_change_at.elapsed() >= Duration::from_millis(220);

            let (opts, hash_arg) = match quality {
                QualityPreset::High => (
                    desk_capture::CaptureOptions {
                        jpeg_quality: 90,
                        max_width: None,
                        sharp_chroma_444: true,
                    },
                    if need_heartbeat { None } else { last_hash },
                ),
                QualityPreset::LowBandwidth => (
                    desk_capture::CaptureOptions {
                        jpeg_quality: 55,
                        max_width: Some(1280),
                        sharp_chroma_444: false,
                    },
                    if need_heartbeat { None } else { last_hash },
                ),
                QualityPreset::Auto | QualityPreset::Balanced => {
                    if need_refine {
                        (
                            desk_capture::CaptureOptions {
                                jpeg_quality: 90,
                                max_width: None,
                                sharp_chroma_444: true,
                            },
                            None,
                        )
                    } else {
                        (
                            desk_capture::CaptureOptions {
                                jpeg_quality: 74,
                                max_width: None,
                                sharp_chroma_444: false,
                            },
                            if need_heartbeat { None } else { last_hash },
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
                let res = cap.capture_frame_with_options(mon_idx, opts, hash_arg);
                (cap, mons, res)
            })
            .await;

            let Ok((returned_cap, mons_opt, res)) = frame_res else {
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

            match res {
                Ok(Some(frame)) => {
                    if need_refine {
                        refined_sent = true;
                    } else {
                        if last_hash != Some(frame.hash) {
                            last_change_at = Instant::now();
                            refined_sent = false;
                        }
                        last_hash = Some(frame.hash);
                    }
                    last_sent = Instant::now();
                    let _ = frame_tx.send(Some(Arc::new(frame)));
                }
                Ok(None) => {}
                Err(e) => {
                    warn!("Screen capture error: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }

            let elapsed = started.elapsed();
            if elapsed < frame_interval {
                tokio::select! {
                    _ = tokio::time::sleep(frame_interval - elapsed) => {}
                    _ = cap_notify.notified() => {
                        last_hash = None;
                        refined_sent = false;
                    }
                    _ = cap_stop.changed() => { break; }
                }
            }
        }
    });

    let mut send_stop = stop_rx.clone();
    let video_send_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                res = frame_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                }
                _ = send_stop.changed() => {
                    break;
                }
            }
            let Some(frame) = frame_rx.borrow_and_update().clone() else {
                continue;
            };
            if write_frame(
                &mut video_send,
                frame.width,
                frame.height,
                now_ms(),
                &frame.jpeg_bytes,
            )
            .await
            .is_err()
            {
                break;
            }
        }
    });

    // Control receiver loop
    let mut injector = create_injector();
    let mut ctrl_stop = stop_rx.clone();
    loop {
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

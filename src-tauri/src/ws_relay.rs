use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use desk_capture::ScreenCapturer;
use desk_core::{
    ControlMessage, FRAME_CODEC_JPEG, FRAME_CODEC_JPEG_RECT, InputEvent, MonitorInfo, MonitorRect,
    QualityPreset, SessionPermissions, TransportKind,
};
use desk_input::create_injector;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter};
use tokio::sync::{Mutex, RwLock, mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};

use crate::client::{
    ClientSession, SessionClosedEvent, SessionCursorEvent, SessionStarted, SessionStatsEvent,
};
use crate::state::{AppState, now_ms};

/// Cloudflare Workers + SQLite Durable Objects binary WebSocket relay (TCP/WSS 443, zero egress fee).
pub const CF_RELAY_WS_BASE: &str = "wss://myl-ai-desk-relay.mylaidesk.workers.dev";

/// Cloudflare Durable Objects supports up to 32 MiB messages, so full crisp 1080p 4:4:4 frames fit
/// inside a single binary WebSocket frame with zero slicing or Base64 overhead.
const MAX_SAFE_JPEG_BYTES: usize = 1_200_000;

const TAG_WS_READY: u8 = 0x01;
const TAG_WS_HELLO: u8 = 0x02;
const TAG_CTRL_JSON: u8 = 0x10;
const TAG_CURSOR: u8 = 0x11;
const TAG_VIDEO_FRAME: u8 = 0x20;

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
type WsSink = futures_util::stream::SplitSink<WsStream, Message>;
type WsRecv = futures_util::stream::SplitStream<WsStream>;

fn ctrl_room(tid: &str) -> String {
    format!("c-{tid}")
}

fn vid_room(tid: &str) -> String {
    format!("v-{tid}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CtrlBatchPayload {
    msgs: Vec<ControlMessage>,
}

fn encode_ctrl_batch(msgs: Vec<ControlMessage>) -> Option<Vec<u8>> {
    let payload = CtrlBatchPayload { msgs };
    let json = serde_json::to_vec(&payload).ok()?;
    let mut out = Vec::with_capacity(1 + json.len());
    out.push(TAG_CTRL_JSON);
    out.extend_from_slice(&json);
    Some(out)
}

fn decode_ctrl_batch(bytes: &[u8]) -> Option<CtrlBatchPayload> {
    if bytes.first().copied()? != TAG_CTRL_JSON {
        return None;
    }
    serde_json::from_slice(&bytes[1..]).ok()
}

fn encode_cursor(shape: &str) -> Vec<u8> {
    let raw = shape.as_bytes();
    let mut out = Vec::with_capacity(1 + raw.len());
    out.push(TAG_CURSOR);
    out.extend_from_slice(raw);
    out
}

fn decode_cursor(bytes: &[u8]) -> Option<String> {
    if bytes.first().copied()? != TAG_CURSOR {
        return None;
    }
    std::str::from_utf8(&bytes[1..]).ok().map(|s| s.to_string())
}

fn encode_video_frame(seq: u64, frame: &desk_capture::CapturedFrame) -> Vec<u8> {
    let jpeg = &frame.jpeg_bytes;
    if let Some(r) = frame.dirty_rect {
        let mut out = Vec::with_capacity(22 + jpeg.len());
        out.push(TAG_VIDEO_FRAME);
        out.extend_from_slice(&seq.to_le_bytes());
        out.push(FRAME_CODEC_JPEG_RECT);
        out.extend_from_slice(&frame.width.to_le_bytes());
        out.extend_from_slice(&frame.height.to_le_bytes());
        out.extend_from_slice(&r.x.to_le_bytes());
        out.extend_from_slice(&r.y.to_le_bytes());
        out.extend_from_slice(&r.width.to_le_bytes());
        out.extend_from_slice(&r.height.to_le_bytes());
        out.extend_from_slice(jpeg);
        out
    } else {
        let mut out = Vec::with_capacity(14 + jpeg.len());
        out.push(TAG_VIDEO_FRAME);
        out.extend_from_slice(&seq.to_le_bytes());
        out.push(FRAME_CODEC_JPEG);
        out.extend_from_slice(&frame.width.to_le_bytes());
        out.extend_from_slice(&frame.height.to_le_bytes());
        out.extend_from_slice(jpeg);
        out
    }
}

fn decode_video_frame(bytes: &[u8]) -> Option<(u64, Vec<u8>)> {
    if bytes.len() < 14 || bytes[0] != TAG_VIDEO_FRAME {
        return None;
    }
    let seq = u64::from_le_bytes(bytes[1..9].try_into().ok()?);
    let codec = bytes[9];
    match codec {
        FRAME_CODEC_JPEG => Some((seq, bytes[9..].to_vec())),
        FRAME_CODEC_JPEG_RECT => {
            if bytes.len() < 22 {
                return None;
            }
            let rw = u16::from_le_bytes([bytes[18], bytes[19]]);
            let rh = u16::from_le_bytes([bytes[20], bytes[21]]);
            if rw == 0 || rh == 0 {
                return None;
            }
            Some((seq, bytes[9..].to_vec()))
        }
        _ => None,
    }
}

async fn connect_room(room: &str, role: &str) -> Result<(WsSink, WsRecv), String> {
    // Corporate proxies require HTTP CONNECT tunnel; fall back to reqwest-based http_tunnel when set.
    if desk_net::detect_system_proxy_url().is_some() {
        return Err("Sistem proxy algılandı; HTTPS-443 yedek tünel kullanılacak".into());
    }
    let url = format!("{CF_RELAY_WS_BASE}/ws/{room}/{role}");
    let (ws, _resp) = tokio::time::timeout(
        Duration::from_secs(4),
        tokio_tungstenite::connect_async_with_config(&url, None, true),
    )
    .await
    .map_err(|_| "WSS bağlantı zaman aşımı".to_string())?
    .map_err(|e| format!("WSS bağlanamadı: {e}"))?;

    Ok(ws.split())
}

/// Attempts to run the host side of a remote desktop session over persistent dual Cloudflare
/// binary WebSockets (independent `ctrl_ws` + `vid_ws`).
///
/// Returns `true` if the WSS handshake succeeded and the session ran to completion over WSS.
/// Returns `false` if WSS was unreachable or the peer is older (`<= v0.2.29`), allowing seamless
/// fallback to the PHP `HTTPS-443` tunnel.
#[allow(clippy::too_many_arguments)]
pub async fn try_run_ws_host_session(
    tunnel_id: String,
    capturer: Box<dyn ScreenCapturer>,
    initial_bounds: MonitorRect,
    initial_quality: QualityPreset,
    permissions: SessionPermissions,
    stop_rx: watch::Receiver<bool>,
    app: AppHandle,
    state: Arc<AppState>,
) -> Result<(bool, Option<Box<dyn ScreenCapturer>>), String> {
    let c_room = ctrl_room(&tunnel_id);
    let v_room = vid_room(&tunnel_id);

    let (ctrl_res, vid_res) = tokio::join!(
        connect_room(&c_room, "host"),
        connect_room(&v_room, "host")
    );
    let (mut ctrl_sink, mut ctrl_recv) = match ctrl_res {
        Ok(pair) => pair,
        Err(e) => {
            warn!("WSS host ctrl connect failed ({e}); falling back to HTTPS-443");
            return Ok((false, Some(capturer)));
        }
    };
    let (mut vid_sink, mut vid_recv) = match vid_res {
        Ok(pair) => pair,
        Err(e) => {
            warn!("WSS host vid connect failed ({e}); falling back to HTTPS-443");
            return Ok((false, Some(capturer)));
        }
    };

    // Announce readiness and wait up to 2.5s for client's TAG_WS_HELLO.
    let ready_pkt = Message::Binary(vec![TAG_WS_READY].into());
    let _ = ctrl_sink.send(ready_pkt.clone()).await;

    let mut hello_ok = false;
    let handshake_deadline = Instant::now() + Duration::from_millis(2500);
    let mut next_announce = Instant::now() + Duration::from_millis(300);
    while Instant::now() < handshake_deadline {
        if *stop_rx.borrow() {
            return Ok((true, None));
        }
        let rem = next_announce
            .min(handshake_deadline)
            .saturating_duration_since(Instant::now());
        match tokio::time::timeout(rem, ctrl_recv.next()).await {
            Ok(Some(Ok(Message::Binary(bin)))) => {
                if bin.first().copied() == Some(TAG_WS_HELLO) {
                    let _ = ctrl_sink.send(ready_pkt.clone()).await;
                    hello_ok = true;
                    break;
                }
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => break,
            Err(_) => {
                let _ = ctrl_sink.send(ready_pkt.clone()).await;
                next_announce = Instant::now() + Duration::from_millis(300);
            }
            _ => {}
        }
    }

    if !hello_ok {
        info!("WSS host handshake timed out (older peer?); falling back to HTTPS-443");
        let _ = ctrl_sink.close().await;
        let _ = vid_sink.close().await;
        return Ok((false, Some(capturer)));
    }

    info!("WSS-443 dual-WebSocket host session active for tunnel {tunnel_id}");

    // Drain any incoming control/pong frames on the video socket so its TCP buffer stays clean.
    let vid_drain_task = tokio::spawn(async move {
        while let Some(Ok(msg)) = vid_recv.next().await {
            if matches!(msg, Message::Close(_)) {
                break;
            }
        }
    });

    let ctrl_sink = Arc::new(Mutex::new(ctrl_sink));
    let active_monitor = Arc::new(RwLock::new(0usize));
    let active_quality = Arc::new(RwLock::new(initial_quality));
    let active_bounds = Arc::new(RwLock::new(initial_bounds));
    let quality_notify = Arc::new(tokio::sync::Notify::new());
    let input_wake = Arc::new(tokio::sync::Notify::new());
    let ack_notify = Arc::new(tokio::sync::Notify::new());
    let mouse_down = Arc::new(AtomicBool::new(false));

    let sent_seq = Arc::new(AtomicU64::new(0));
    let acked_seq = Arc::new(AtomicU64::new(0));
    let last_sent_at_ms = Arc::new(AtomicU64::new(0));
    let last_input_at_ms = Arc::new(AtomicU64::new(0));
    let adapt_level = Arc::new(AtomicU8::new(0));
    let auto_detect_link = Arc::new(AtomicBool::new(true));
    let pending_resolution = Arc::new(std::sync::Mutex::new(None::<(u32, u32, bool)>));
    let good_streak = Arc::new(AtomicU32::new(0));

    let (frame_tx, mut frame_rx) =
        watch::channel::<Option<Arc<Vec<desk_capture::CapturedFrame>>>>(None);

    // Task 1: Capture (native 1080p + 4:4:4 crisp refine + exact dirty-rect & automatic strip tiling!)
    let mut cap_stop = stop_rx.clone();
    let cap_mon = Arc::clone(&active_monitor);
    let cap_qual = Arc::clone(&active_quality);
    let cap_bounds = Arc::clone(&active_bounds);
    let cap_notify = Arc::clone(&quality_notify);
    let cap_input_wake = Arc::clone(&input_wake);
    let cap_ack_notify = Arc::clone(&ack_notify);
    let cap_sent = Arc::clone(&sent_seq);
    let cap_acked = Arc::clone(&acked_seq);
    let cap_last_sent_ms = Arc::clone(&last_sent_at_ms);
    let cap_last_input_ms = Arc::clone(&last_input_at_ms);
    let cap_adapt = Arc::clone(&adapt_level);
    let cap_auto_detect = Arc::clone(&auto_detect_link);
    let cap_pending_res = Arc::clone(&pending_resolution);
    let cap_ctrl_sink = Arc::clone(&ctrl_sink);

    let capture_task = tokio::spawn(async move {
        let mut cap = capturer;
        let mut last_hash: Option<[u8; 32]> = None;
        let mut last_change_at = Instant::now();
        let mut refined_sent = false;
        let mut last_sent_was_native = false;
        let mut last_mon_refresh = Instant::now() - Duration::from_secs(10);
        let mut last_cap_err_log = Instant::now() - Duration::from_secs(10);
        let mut last_cursor: Option<&'static str> = None;

        // Auto picks the highest crisp native quality the WSS link can carry and steps down only on congestion.
        const WSS_LEVELS: [(Option<usize>, u8); 5] = [
            (None, 84),       // Native full-res, crisp (max Auto)
            (None, 72),       // Native full-res, balanced
            (None, 58),       // Native full-res, compact
            (Some(1600), 52), // Compact motion
            (Some(1440), 46), // Heavy motion
        ];

        loop {
            if *cap_stop.borrow() {
                cap.restore_resolution();
                break;
            }
            let pending_res = cap_pending_res.lock().ok().and_then(|mut g| g.take());
            if let Some((rw, rh, restore)) = pending_res {
                let mon_idx = *cap_mon.read().await;
                let res_pair = tokio::task::spawn_blocking(move || {
                    if restore {
                        cap.restore_resolution();
                    } else if let Err(e) = cap.adapt_resolution(mon_idx, rw, rh) {
                        warn!("WSS resolution adapt skipped: {e}");
                    }
                    cap
                })
                .await;
                let Ok(ret) = res_pair else { break };
                cap = ret;
                last_mon_refresh = Instant::now() - Duration::from_secs(10);
                last_hash = None;
                refined_sent = false;
                last_sent_was_native = false;
            }
            let qual = *cap_qual.read().await;
            let max_in_flight: u64 = if matches!(qual, QualityPreset::Ultra | QualityPreset::High) {
                6
            } else {
                4
            };
            let s = cap_sent.load(Ordering::Relaxed);
            let a = cap_acked.load(Ordering::Relaxed);
            let last_ms = cap_last_sent_ms.load(Ordering::Relaxed);
            if s.saturating_sub(a) >= max_in_flight
                && last_ms > 0
                && now_ms().saturating_sub(last_ms) < 1500
            {
                tokio::select! {
                    _ = cap_ack_notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                    _ = cap_stop.changed() => { break; }
                }
                continue;
            }

            let mon_idx = *cap_mon.read().await;
            let level = if cap_auto_detect.load(Ordering::Relaxed) {
                cap_adapt.load(Ordering::Relaxed).min(4)
            } else {
                0
            };
            let idle_since_input = now_ms().saturating_sub(cap_last_input_ms.load(Ordering::Relaxed));
            let active_recently =
                idle_since_input < 1000 || last_change_at.elapsed() < Duration::from_millis(800);
            let active_interval = if active_recently {
                Duration::from_millis(16)
            } else {
                Duration::from_millis(45)
            };
            let need_refine = matches!(qual, QualityPreset::Auto | QualityPreset::Balanced)
                && !refined_sent
                && last_hash.is_some()
                && last_change_at.elapsed() >= Duration::from_millis(250)
                && idle_since_input >= 280;

            let (opts, min_interval, hash_arg) = match qual {
                QualityPreset::Ultra => (
                    desk_capture::CaptureOptions {
                        jpeg_quality: 94,
                        max_width: None,
                        sharp_chroma_444: true,
                        allow_dirty_rect: last_sent_was_native,
                    },
                    active_interval,
                    last_hash,
                ),
                QualityPreset::High => (
                    desk_capture::CaptureOptions {
                        jpeg_quality: 86,
                        max_width: None,
                        sharp_chroma_444: true,
                        allow_dirty_rect: last_sent_was_native,
                    },
                    active_interval,
                    last_hash,
                ),
                QualityPreset::LowBandwidth => (
                    desk_capture::CaptureOptions {
                        jpeg_quality: 46,
                        max_width: Some(1280),
                        sharp_chroma_444: false,
                        allow_dirty_rect: false,
                    },
                    Duration::from_millis(55),
                    last_hash,
                ),
                QualityPreset::Auto | QualityPreset::Balanced => {
                    if need_refine {
                        (
                            desk_capture::CaptureOptions {
                                jpeg_quality: if matches!(qual, QualityPreset::Auto) {
                                    92
                                } else {
                                    82
                                },
                                max_width: None,
                                sharp_chroma_444: true,
                                allow_dirty_rect: false,
                            },
                            active_interval,
                            None,
                        )
                    } else {
                        let (mw, jq) = WSS_LEVELS[level as usize];
                        (
                            desk_capture::CaptureOptions {
                                jpeg_quality: jq,
                                max_width: mw,
                                sharp_chroma_444: false,
                                allow_dirty_rect: last_sent_was_native && mw.is_none(),
                            },
                            active_interval,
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
                let cursor_shape = cap.cursor_css_shape();
                let res =
                    cap.capture_tiles_with_options(mon_idx, opts, hash_arg, MAX_SAFE_JPEG_BYTES);
                (cap, mons, cursor_shape, res)
            })
            .await;
            let Ok((returned_cap, mons_opt, cursor_shape, res)) = res_pair else {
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
            if let Some(shape) = cursor_shape
                && last_cursor != Some(shape)
            {
                last_cursor = Some(shape);
                let pkt = encode_cursor(shape);
                let mut s = cap_ctrl_sink.lock().await;
                let _ = s.send(Message::Binary(pkt.into())).await;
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
                    if last_cap_err_log.elapsed() >= Duration::from_secs(3) {
                        last_cap_err_log = Instant::now();
                        warn!("WSS capture error: {e}");
                    }
                    tokio::time::sleep(Duration::from_millis(80)).await;
                }
            }

            let elapsed = started.elapsed();
            if elapsed < min_interval {
                tokio::select! {
                    _ = tokio::time::sleep(min_interval - elapsed) => {}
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

    // Task 2: Video WebSocket sender (with 25s edge auto-response ping/pong keepalive)
    let mut vid_stop = stop_rx.clone();
    let vid_sent_seq = Arc::clone(&sent_seq);
    let vid_last_ms = Arc::clone(&last_sent_at_ms);
    let vid_adapt = Arc::clone(&adapt_level);
    let vid_streak = Arc::clone(&good_streak);
    let video_send_task = tokio::spawn(async move {
        let mut seq = 0u64;
        let mut hb_tick = tokio::time::interval(Duration::from_secs(25));
        hb_tick.tick().await;
        loop {
            tokio::select! {
                res = frame_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                    let Some(tiles) = frame_rx.borrow_and_update().clone() else {
                        continue;
                    };
                    let mut failed = false;
                    for frame in tiles.iter() {
                        if frame.jpeg_bytes.len() > MAX_SAFE_JPEG_BYTES {
                            continue;
                        }
                        seq += 1;
                        let pkt = encode_video_frame(seq, frame);
                        let t0 = Instant::now();
                        if vid_sink.send(Message::Binary(pkt.into())).await.is_err() {
                            failed = true;
                            break;
                        }
                        let write_ms = t0.elapsed().as_millis() as u64;
                        vid_last_ms.store(now_ms(), Ordering::Relaxed);
                        vid_sent_seq.store(seq, Ordering::Relaxed);
                        if write_ms > 220 {
                            let cur = vid_adapt.load(Ordering::Relaxed);
                            vid_adapt.store(cur.saturating_add(1).min(4), Ordering::Relaxed);
                            vid_streak.store(0, Ordering::Relaxed);
                        } else if frame.jpeg_bytes.len() < 85_000 && write_ms < 80 {
                            let st = vid_streak.fetch_add(1, Ordering::Relaxed) + 1;
                            if st >= 12 {
                                vid_streak.store(0, Ordering::Relaxed);
                                let cur = vid_adapt.load(Ordering::Relaxed);
                                vid_adapt.store(cur.saturating_sub(1), Ordering::Relaxed);
                            }
                        }
                    }
                    if failed {
                        break;
                    }
                }
                _ = hb_tick.tick() => {
                    if vid_sink.send(Message::Text("ping".into())).await.is_err() {
                        break;
                    }
                }
                _ = vid_stop.changed() => {
                    break;
                }
            }
        }
        let _ = vid_sink.close().await;
    });

    // Task 3: Edge auto-response keepalive ping for control socket
    let ctrl_sink_hb = Arc::clone(&ctrl_sink);
    let mut hb_stop = stop_rx.clone();
    let ctrl_hb_task = tokio::spawn(async move {
        let mut hb_tick = tokio::time::interval(Duration::from_secs(25));
        hb_tick.tick().await;
        loop {
            tokio::select! {
                _ = hb_tick.tick() => {
                    let mut s = ctrl_sink_hb.lock().await;
                    if s.send(Message::Text("ping".into())).await.is_err() {
                        break;
                    }
                }
                _ = hb_stop.changed() => break,
            }
        }
    });

    // Main control receiver loop (independent WebSocket -> instant clicks & keys!)
    let mut injector = create_injector();
    let mut file_rx = crate::clipboard_files::FileClipReceiver::new();
    let mut chunks_since_ack = 0u32;
    let host_clip_seq = Arc::new(std::sync::atomic::AtomicU64::new(
        crate::clipboard_files::clipboard_seq_number(),
    ));
    let clip_watch_task = {
        #[cfg(windows)]
        {
            let sink_cw = Arc::clone(&ctrl_sink);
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
                            if s != 0 && s != seq_cw.swap(s, Ordering::Relaxed) {
                                if let Some(pkt) = encode_ctrl_batch(vec![ControlMessage::HostClipboardChanged]) {
                                    let mut sink = sink_cw.lock().await;
                                    if sink.send(Message::Binary(pkt.into())).await.is_err() {
                                        break;
                                    }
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
        let ws_item = tokio::select! {
            item = ctrl_recv.next() => item,
            _ = ctrl_stop.changed() => {
                if let Some(pkt) = encode_ctrl_batch(vec![ControlMessage::Disconnect {
                    reason: "Oturum ana bilgisayar tarafından sonlandırıldı.".into(),
                }]) {
                    let mut s = ctrl_sink.lock().await;
                    let _ = s.send(Message::Binary(pkt.into())).await;
                }
                break;
            }
        };

        let Some(Ok(ws_msg)) = ws_item else {
            break;
        };
        let bin = match ws_msg {
            Message::Binary(b) => b,
            Message::Close(_) => break,
            _ => continue,
        };
        let Some(batch) = decode_ctrl_batch(&bin) else {
            continue;
        };

        let mut should_break = false;
        for msg in batch.msgs {
            match msg {
                ControlMessage::Input(ev) => {
                    if permissions.allow_input {
                        last_input_at_ms.store(now_ms(), Ordering::Relaxed);
                        let is_sas = matches!(ev, InputEvent::SendSas);
                        if let InputEvent::MouseButton { down, .. } = ev {
                            mouse_down.store(down, Ordering::Relaxed);
                        }
                        let is_drag_move = matches!(ev, InputEvent::MouseMove { .. })
                            && mouse_down.load(Ordering::Relaxed);
                        let wake = is_sas
                            || is_drag_move
                            || matches!(
                                ev,
                                InputEvent::MouseButton { .. }
                                    | InputEvent::Key { .. }
                                    | InputEvent::MouseWheel { .. }
                            );
                        let bounds = *active_bounds.read().await;
                        let res = injector.inject(&ev, bounds);
                        if is_sas {
                            let (ok, message) = match res {
                                Ok(()) => (true, "Ctrl + Alt + Delete uygulandı.".into()),
                                Err(e) => (false, e.to_string()),
                            };
                            if let Some(pkt) = encode_ctrl_batch(vec![ControlMessage::ActionResult {
                                action: "send_sas".into(),
                                ok,
                                message,
                            }]) {
                                let mut s = ctrl_sink.lock().await;
                                let _ = s.send(Message::Binary(pkt.into())).await;
                            }
                        }
                        if wake {
                            input_wake.notify_one();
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
                                    Ordering::Relaxed,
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
                                "session_id": format!("tun-{tunnel_id}"),
                                "target": requester_target,
                                "label": requester_label,
                            }),
                        );
                    }
                }
                ControlMessage::RemoteRestart => {
                    if permissions.allow_input {
                        let sink_r = Arc::clone(&ctrl_sink);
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
                                    warn!("WSS remote restart failed: {e}");
                                    (false, e)
                                }
                                Err(e) => {
                                    warn!("WSS remote restart task failed: {e}");
                                    (false, format!("Yeniden başlatma görevi hatası: {e}"))
                                }
                            };
                            if let Some(pkt) = encode_ctrl_batch(vec![ControlMessage::ActionResult {
                                action: "restart".into(),
                                ok,
                                message,
                            }]) {
                                let mut s = sink_r.lock().await;
                                let _ = s.send(Message::Binary(pkt.into())).await;
                            }
                        });
                    } else if let Some(pkt) = encode_ctrl_batch(vec![ControlMessage::ActionResult {
                        action: "restart".into(),
                        ok: false,
                        message: "Bu oturumda yeniden başlatma izni yok.".into(),
                    }]) {
                        let mut s = ctrl_sink.lock().await;
                        let _ = s.send(Message::Binary(pkt.into())).await;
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
                        && let Some(pkt) = encode_ctrl_batch(vec![ControlMessage::FileClipAck {
                            batch_id,
                            ok: false,
                            message: e,
                        }])
                    {
                        let mut s = ctrl_sink.lock().await;
                        let _ = s.send(Message::Binary(pkt.into())).await;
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
                    {
                        match file_rx.handle_chunk(&batch_id, file_idx, offset, &data_b64) {
                            Ok(receipt) => {
                                chunks_since_ack += 1;
                                if receipt.out_of_order
                                    || receipt.completed_file
                                    || chunks_since_ack >= 2
                                {
                                    chunks_since_ack = 0;
                                    if let Some(pkt) =
                                        encode_ctrl_batch(vec![ControlMessage::FileClipChunkAck {
                                            batch_id,
                                            file_idx,
                                            next_offset: receipt.next_offset,
                                        }])
                                    {
                                        let mut s = ctrl_sink.lock().await;
                                        let _ = s.send(Message::Binary(pkt.into())).await;
                                    }
                                }
                            }
                            Err(e) => {
                                if let Some(pkt) =
                                    encode_ctrl_batch(vec![ControlMessage::FileClipAck {
                                        batch_id,
                                        ok: false,
                                        message: e,
                                    }])
                                {
                                    let mut s = ctrl_sink.lock().await;
                                    let _ = s.send(Message::Binary(pkt.into())).await;
                                }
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
                    if permissions.allow_clipboard
                        && state.current_settings().clipboard_file_transfer
                    {
                        match file_rx.handle_commit(
                            &batch_id,
                            file_idx,
                            &blake3_hex,
                            auto_paste,
                            true,
                        ) {
                            Ok(Some(ready)) => {
                                host_clip_seq.store(
                                    crate::clipboard_files::clipboard_seq_number(),
                                    Ordering::Relaxed,
                                );
                                let count = ready.paths.len();
                                if let Some(pkt) =
                                    encode_ctrl_batch(vec![ControlMessage::FileClipAck {
                                        batch_id: ready.batch_id,
                                        ok: true,
                                        message: format!("{count} dosya panoya kopyalandı."),
                                    }])
                                {
                                    let mut s = ctrl_sink.lock().await;
                                    let _ = s.send(Message::Binary(pkt.into())).await;
                                }
                                if ready.auto_paste && permissions.allow_input {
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
                            Ok(None) => {}
                            Err(e) => {
                                if let Some(pkt) =
                                    encode_ctrl_batch(vec![ControlMessage::FileClipAck {
                                        batch_id,
                                        ok: false,
                                        message: e,
                                    }])
                                {
                                    let mut s = ctrl_sink.lock().await;
                                    let _ = s.send(Message::Binary(pkt.into())).await;
                                }
                            }
                        }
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
                ControlMessage::AdaptResolution {
                    width,
                    height,
                    restore,
                } => {
                    if let Ok(mut pr) = pending_resolution.lock() {
                        *pr = Some((width, height, restore));
                    }
                    quality_notify.notify_one();
                }
                ControlMessage::SetAutoDetectLink { enabled } => {
                    auto_detect_link.store(enabled, Ordering::Relaxed);
                    if !enabled {
                        adapt_level.store(0, Ordering::Relaxed);
                        good_streak.store(0, Ordering::Relaxed);
                    }
                    quality_notify.notify_one();
                }
                ControlMessage::Ping { ts_ms } => {
                    if let Some(pkt) = encode_ctrl_batch(vec![ControlMessage::Pong { ts_ms }]) {
                        let mut s = ctrl_sink.lock().await;
                        let _ = s.send(Message::Binary(pkt.into())).await;
                    }
                }
                ControlMessage::FrameAck { seq } => {
                    acked_seq.fetch_max(seq, Ordering::Relaxed);
                    ack_notify.notify_one();
                }
                ControlMessage::Disconnect { .. } => {
                    should_break = true;
                    break;
                }
                _ => {}
            }
        }
        if should_break {
            break;
        }
    }

    let _ = injector.release_all();
    capture_task.abort();
    video_send_task.abort();
    ctrl_hb_task.abort();
    vid_drain_task.abort();
    clip_watch_task.abort();
    let mut s = ctrl_sink.lock().await;
    let _ = s.close().await;
    Ok((true, None))
}

/// Attempts to connect the client side over persistent dual Cloudflare binary WebSockets (WSS-443).
/// Returns `Some(SessionStarted)` on success, or `None` if WSS fails or peer is older (falls back to PHP HTTPS-443).
#[allow(clippy::too_many_arguments)]
pub async fn try_connect_ws_client_session(
    tunnel_id: String,
    session_id: String,
    target_input: String,
    host_id: String,
    host_alias: Option<String>,
    host_hostname: String,
    monitors: Vec<MonitorInfo>,
    permissions: SessionPermissions,
    caller_id: String,
    caller_alias: Option<String>,
    reg_url: String,
    started_at: Instant,
    frame_channel: Channel<InvokeResponseBody>,
    state: Arc<AppState>,
    app: AppHandle,
) -> Option<SessionStarted> {
    let c_room = ctrl_room(&tunnel_id);
    let v_room = vid_room(&tunnel_id);

    let (ctrl_res, vid_res) = tokio::join!(
        connect_room(&c_room, "client"),
        connect_room(&v_room, "client")
    );
    let (mut ctrl_sink, mut ctrl_recv) = ctrl_res.ok()?;
    let (mut vid_sink_keep, mut vid_recv) = vid_res.ok()?;

    // Handshake: send TAG_WS_HELLO every 250ms up to 2.5s waiting for host's TAG_WS_READY.
    let hello_pkt = Message::Binary(vec![TAG_WS_HELLO].into());
    let _ = ctrl_sink.send(hello_pkt.clone()).await;

    let mut ready = false;
    let deadline = Instant::now() + Duration::from_millis(2500);
    let mut next_hello = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        let rem = next_hello.min(deadline).saturating_duration_since(Instant::now());
        match tokio::time::timeout(rem, ctrl_recv.next()).await {
            Ok(Some(Ok(Message::Binary(bin)))) => {
                if bin.first().copied() == Some(TAG_WS_READY) {
                    let _ = ctrl_sink.send(hello_pkt.clone()).await;
                    ready = true;
                    break;
                }
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => break,
            Err(_) => {
                let _ = ctrl_sink.send(hello_pkt.clone()).await;
                next_hello = Instant::now() + Duration::from_millis(250);
            }
            _ => {}
        }
    }

    if !ready {
        info!("WSS client handshake timed out (older host?); falling back to HTTPS-443");
        let _ = ctrl_sink.close().await;
        let _ = vid_sink_keep.close().await;
        return None;
    }

    info!("WSS-443 dual-WebSocket client session active for tunnel {tunnel_id}");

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
    let rtt_reader = Arc::clone(&rtt_shared);
    let rtt_writer = Arc::clone(&rtt_shared);
    let fps_reader = Arc::clone(&fps_shared);
    let fps_writer = Arc::clone(&fps_shared);
    let host_id_end = host_id.clone();
    let host_alias_end = host_alias.clone();

    let join = tokio::spawn(async move {
        // Task 1: control writer with order-preserving MouseMove & FrameAck coalescing
        let send_task = tokio::spawn(async move {
            if let Some(pkt) = encode_ctrl_batch(vec![ControlMessage::Ping { ts_ms: now_ms() }]) {
                let _ = ctrl_sink.send(Message::Binary(pkt.into())).await;
            }
            let mut ping_interval = tokio::time::interval(Duration::from_secs(2));
            ping_interval.tick().await;
            let mut hb_tick = tokio::time::interval(Duration::from_secs(25));
            hb_tick.tick().await;

            let mut pending_ack: Option<u64> = None;
            let mut ack_count: u32 = 0;
            let mut ack_deadline: Option<Instant> = None;

            loop {
                let flush_sleep = async {
                    match ack_deadline {
                        Some(dl) => tokio::time::sleep_until(dl.into()).await,
                        None => std::future::pending::<()>().await,
                    }
                };
                tokio::select! {
                    Some(first) = ctrl_rx.recv() => {
                        let mut batch = vec![first];
                        while let Ok(next) = ctrl_rx.try_recv() {
                            batch.push(next);
                        }
                        let mut compact: Vec<ControlMessage> = Vec::with_capacity(batch.len() + 1);
                        let mut has_non_ack = false;
                        for msg in batch {
                            if let ControlMessage::FrameAck { seq: aseq } = msg {
                                pending_ack = Some(pending_ack.map_or(aseq, |p| p.max(aseq)));
                                ack_count += 1;
                                if ack_deadline.is_none() {
                                    ack_deadline = Some(Instant::now() + Duration::from_millis(20));
                                }
                                continue;
                            }
                            has_non_ack = true;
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
                        let should_flush = has_non_ack || ack_count >= 2;
                        if should_flush {
                            if let Some(aseq) = pending_ack.take() {
                                compact.push(ControlMessage::FrameAck { seq: aseq });
                            }
                            ack_count = 0;
                            ack_deadline = None;
                        }
                        if compact.is_empty() {
                            continue;
                        }
                        // Send every FileClipStart/Chunk/Commit in its own WebSocket frame for prompt ACKs.
                        let is_file_clip = |m: &ControlMessage| {
                            matches!(
                                m,
                                ControlMessage::FileClipStart { .. }
                                    | ControlMessage::FileClipChunk { .. }
                                    | ControlMessage::FileClipCommit { .. }
                            )
                        };
                        let mut is_disc = false;
                        let mut normal_buf: Vec<ControlMessage> = Vec::new();
                        let mut send_failed = false;
                        for m in compact {
                            if matches!(m, ControlMessage::Disconnect { .. }) {
                                is_disc = true;
                            }
                            if is_file_clip(&m) {
                                if !normal_buf.is_empty()
                                    && let Some(pkt) = encode_ctrl_batch(std::mem::take(&mut normal_buf))
                                    && ctrl_sink.send(Message::Binary(pkt.into())).await.is_err()
                                {
                                    send_failed = true;
                                    break;
                                }
                                if let Some(pkt) = encode_ctrl_batch(vec![m])
                                    && ctrl_sink.send(Message::Binary(pkt.into())).await.is_err()
                                {
                                    send_failed = true;
                                    break;
                                }
                            } else {
                                normal_buf.push(m);
                            }
                        }
                        if !send_failed
                            && !normal_buf.is_empty()
                            && let Some(pkt) = encode_ctrl_batch(normal_buf)
                            && ctrl_sink.send(Message::Binary(pkt.into())).await.is_err()
                        {
                            send_failed = true;
                        }
                        if send_failed || is_disc {
                            break;
                        }
                    }
                    _ = flush_sleep => {
                        if let Some(aseq) = pending_ack.take() {
                            ack_count = 0;
                            ack_deadline = None;
                            if let Some(pkt) = encode_ctrl_batch(vec![ControlMessage::FrameAck { seq: aseq }])
                                && ctrl_sink.send(Message::Binary(pkt.into())).await.is_err()
                            {
                                break;
                            }
                        } else {
                            ack_deadline = None;
                        }
                    }
                    _ = ping_interval.tick() => {
                        let mut msgs = vec![ControlMessage::Ping { ts_ms: now_ms() }];
                        if let Some(aseq) = pending_ack.take() {
                            ack_count = 0;
                            ack_deadline = None;
                            msgs.push(ControlMessage::FrameAck { seq: aseq });
                        }
                        if let Some(pkt) = encode_ctrl_batch(msgs)
                            && ctrl_sink.send(Message::Binary(pkt.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    _ = hb_tick.tick() => {
                        if ctrl_sink.send(Message::Text("ping".into())).await.is_err() {
                            break;
                        }
                    }
                    else => break,
                }
            }
            let _ = ctrl_sink.close().await;
        });

        // Task 2: control reader (Pong + CursorShape + FileClipFeedback + Disconnect)
        let app_cursor = app_task.clone();
        let sid_cursor = sid_task.clone();
        let state_fb = Arc::clone(&state_task);
        let mut ctrl_read_task = tokio::spawn(async move {
            while let Some(Ok(ws_msg)) = ctrl_recv.next().await {
                let bin = match ws_msg {
                    Message::Binary(b) => b,
                    Message::Close(_) => return "Bağlantı kapandı.".to_string(),
                    _ => continue,
                };
                if let Some(shape) = decode_cursor(&bin) {
                    let _ = app_cursor.emit(
                        "session-cursor",
                        SessionCursorEvent {
                            session_id: sid_cursor.clone(),
                            cursor: shape,
                        },
                    );
                    continue;
                }
                let Some(batch) = decode_ctrl_batch(&bin) else {
                    continue;
                };
                for m in batch.msgs {
                    match m {
                        ControlMessage::Pong { ts_ms } => {
                            *rtt_writer.lock().await = now_ms().saturating_sub(ts_ms);
                        }
                        ControlMessage::CursorShape { shape } => {
                            let _ = app_cursor.emit(
                                "session-cursor",
                                SessionCursorEvent {
                                    session_id: sid_cursor.clone(),
                                    cursor: shape,
                                },
                            );
                        }
                        ControlMessage::HostClipboardChanged => {
                            crate::clipboard_files::mark_remote_clipboard_active(
                                &sid_cursor,
                                &state_fb,
                            )
                            .await;
                        }
                        ControlMessage::FileClipChunkAck {
                            batch_id,
                            file_idx,
                            next_offset,
                        } => {
                            if let Some(tx) =
                                state_fb.file_clip_feedback.lock().await.get(&batch_id)
                            {
                                let _ = tx.send(crate::state::FileClipFeedback::ChunkAck {
                                    file_idx,
                                    next_offset,
                                });
                            }
                        }
                        ControlMessage::FileClipAck {
                            batch_id,
                            ok,
                            message,
                        } => {
                            if let Some(tx) =
                                state_fb.file_clip_feedback.lock().await.get(&batch_id)
                            {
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
                        ControlMessage::ActionResult {
                            action,
                            ok,
                            message,
                        } => {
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
                        ControlMessage::Disconnect { reason } => return reason,
                        _ => {}
                    }
                }
            }
            "WSS kontrol bağlantısı kesildi.".to_string()
        });

        // Task 3: video WebSocket reader -> immediate FrameAck + unified binary Channel
        let mut vid_read_task = tokio::spawn(async move {
            let mut frames_in_window = 0u32;
            let mut window_start = Instant::now();
            let mut hb_tick = tokio::time::interval(Duration::from_secs(25));
            hb_tick.tick().await;
            loop {
                tokio::select! {
                    item = vid_recv.next() => {
                        let Some(Ok(ws_msg)) = item else {
                            break;
                        };
                        let bin = match ws_msg {
                            Message::Binary(b) => b,
                            Message::Close(_) => break,
                            _ => continue,
                        };
                        let Some((seq, raw)) = decode_video_frame(&bin) else {
                            continue;
                        };
                        let _ = ctrl_tx_ack.try_send(ControlMessage::FrameAck { seq });
                        frame_sink.send_frame(raw);
                        frames_in_window += 1;
                        let elapsed = window_start.elapsed().as_secs_f32();
                        if elapsed >= 1.0 {
                            *fps_writer.lock().await = frames_in_window as f32 / elapsed;
                            frames_in_window = 0;
                            window_start = Instant::now();
                        }
                    }
                    _ = hb_tick.tick() => {
                        if vid_sink_keep.send(Message::Text("ping".into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = vid_sink_keep.close().await;
        });

        // Task 4: 1s stats emitter
        let sid_stats = sid_task.clone();
        let app_stats = app_task.clone();
        let stats_task = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                let rtt = *rtt_reader.lock().await;
                let fps = *fps_reader.lock().await;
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

        let close_reason = tokio::select! {
            r = &mut ctrl_read_task => r.unwrap_or_else(|_| "Oturum kapandı.".into()),
            _ = &mut vid_read_task => "Görüntü akışı sonlandı.".into(),
        };

        send_task.abort();
        ctrl_read_task.abort();
        vid_read_task.abort();
        stats_task.abort();

        let _ = crate::registry::http_client()
            .post(format!("{reg_url}/api/v1/tunnel/close?id={tunnel_id}"))
            .json(&serde_json::json!({ "reason": close_reason }))
            .send()
            .await;

        state_task.client_sessions.lock().await.remove(&sid_task);
        state_task.remote_clip_suppressed_seq.lock().await.remove(&sid_task);
        state_task.last_clip_sig.lock().await.remove(&sid_task);
        if let Some(hub) = state_task.local_ws.lock().await.as_ref() {
            hub.unregister_session(&sid_task);
        }
        let dur_secs = started_at.elapsed().as_secs();
        tokio::spawn(crate::registry::report_session_event(
            reg_url,
            crate::registry::SessionEventPayload {
                session_id: sid_task.clone(),
                event: "ended".into(),
                caller_device_id: caller_id,
                caller_alias,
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

    Some(SessionStarted {
        session_id,
        target: target_input,
        host_id,
        host_alias,
        host_hostname,
        fingerprint: "WSS-443 · Cloudflare Binary".to_string(),
        monitors,
        permissions,
        transport: TransportKind::Relay,
        local_ws_url,
        local_ws_token,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_ctrl_batch_roundtrip_works() {
        let wire = encode_ctrl_batch(vec![ControlMessage::Ping { ts_ms: 42 }]).expect("encode ctrl");
        assert_eq!(wire[0], TAG_CTRL_JSON);
        let decoded = decode_ctrl_batch(&wire).expect("decode ctrl");
        assert!(matches!(decoded.msgs.as_slice(), [ControlMessage::Ping { ts_ms: 42 }]));
        assert!(decode_ctrl_batch(&[TAG_CURSOR, b'a']).is_none());
    }

    #[test]
    fn binary_cursor_roundtrip_works() {
        let wire = encode_cursor("pointer");
        assert_eq!(wire[0], TAG_CURSOR);
        assert_eq!(decode_cursor(&wire).as_deref(), Some("pointer"));
        assert!(decode_cursor(&[TAG_CTRL_JSON, b'{', b'}']).is_none());
    }

    #[test]
    fn binary_video_frame_roundtrips_full_and_dirty_rect() {
        let full = desk_capture::CapturedFrame {
            width: 1920,
            height: 1080,
            jpeg_bytes: vec![0xFF, 0xD8, 0xFF, 0xD9],
            hash: [0u8; 32],
            dirty_rect: None,
        };
        let wire_full = encode_video_frame(7, &full);
        let (seq_full, raw_full) = decode_video_frame(&wire_full).expect("decode full");
        assert_eq!(seq_full, 7);
        assert_eq!(raw_full[0], FRAME_CODEC_JPEG);
        assert_eq!(u16::from_le_bytes([raw_full[1], raw_full[2]]), 1920);
        assert_eq!(u16::from_le_bytes([raw_full[3], raw_full[4]]), 1080);
        assert_eq!(&raw_full[5..], &[0xFF, 0xD8, 0xFF, 0xD9]);

        let rect = desk_capture::CapturedFrame {
            width: 1920,
            height: 1080,
            jpeg_bytes: vec![0xFF, 0xD8, 0xAA, 0xD9],
            hash: [1u8; 32],
            dirty_rect: Some(desk_capture::DirtyRect {
                x: 10,
                y: 20,
                width: 64,
                height: 32,
            }),
        };
        let wire_rect = encode_video_frame(8, &rect);
        let (seq_rect, raw_rect) = decode_video_frame(&wire_rect).expect("decode rect");
        assert_eq!(seq_rect, 8);
        assert_eq!(raw_rect[0], FRAME_CODEC_JPEG_RECT);
        assert_eq!(u16::from_le_bytes([raw_rect[5], raw_rect[6]]), 10);
        assert_eq!(u16::from_le_bytes([raw_rect[7], raw_rect[8]]), 20);
        assert_eq!(u16::from_le_bytes([raw_rect[9], raw_rect[10]]), 64);
        assert_eq!(u16::from_le_bytes([raw_rect[11], raw_rect[12]]), 32);
        assert_eq!(&raw_rect[13..], &[0xFF, 0xD8, 0xAA, 0xD9]);

        assert!(decode_video_frame(&[TAG_VIDEO_FRAME, 1, 2, 3]).is_none());
    }
}

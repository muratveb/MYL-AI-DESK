use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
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

/// Public anon-key WebSocket endpoint for the project's Supabase Realtime broker (eu-central-1, TCP/WSS 443).
/// Broadcast channels carry only ephemeral encrypted/session frames with zero DB writes.
pub const SUPABASE_RT_URL: &str = "wss://ntjgrmuuezjrlbmsmmuw.supabase.co/realtime/v1/websocket?apikey=eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJzdXBhYmFzZSIsInJlZiI6Im50amdybXV1ZXpqcmxibXNtbXV3Iiwicm9sZSI6ImFub24iLCJpYXQiOjE3OTg3MDQwODksImV4cCI6MjExNDI4MDA4OX0.ZBvJqj-3f9yZqbIGqyFjlR6HtRz5SBKe8l41h1RP5m0&vsn=1.0.0";

const MAX_SAFE_JPEG_BYTES: usize = 145_000; // base64 ~193 KB (safely under 250 KB Realtime payload limit)

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
type WsSink = futures_util::stream::SplitSink<WsStream, Message>;
type WsRecv = futures_util::stream::SplitStream<WsStream>;

fn ctrl_topic(tid: &str) -> String {
    format!("realtime:myl-c-{tid}")
}

fn vid_topic(tid: &str) -> String {
    format!("realtime:myl-v-{tid}")
}

fn phx_join_msg(topic: &str) -> String {
    serde_json::json!({
        "topic": topic,
        "event": "phx_join",
        "payload": {
            "config": {
                "broadcast": { "self": false, "ack": false }
            }
        },
        "ref": "1"
    })
    .to_string()
}

fn phx_heartbeat_msg(seq: u64) -> String {
    serde_json::json!({
        "topic": "phoenix",
        "event": "heartbeat",
        "payload": {},
        "ref": format!("hb{seq}")
    })
    .to_string()
}

fn phx_broadcast_msg<T: Serialize>(topic: &str, event: &str, payload: &T, ref_id: &str) -> String {
    serde_json::json!({
        "topic": topic,
        "event": "broadcast",
        "payload": {
            "type": "broadcast",
            "event": event,
            "payload": payload
        },
        "ref": ref_id
    })
    .to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CtrlBatchPayload {
    msgs: Vec<ControlMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VideoFramePayload {
    s: u64,
    c: u8,
    w: u16,
    h: u16,
    #[serde(default)]
    rx: u16,
    #[serde(default)]
    ry: u16,
    #[serde(default)]
    rw: u16,
    #[serde(default)]
    rh: u16,
    d: String,
}

fn extract_broadcast(raw: &str) -> Option<(String, serde_json::Value)> {
    let val: serde_json::Value = serde_json::from_str(raw).ok()?;
    if val.get("event")?.as_str()? != "broadcast" {
        return None;
    }
    let p = val.get("payload")?;
    let ev = p.get("event")?.as_str()?.to_string();
    let data = p.get("payload").cloned().unwrap_or(serde_json::Value::Null);
    Some((ev, data))
}

fn frame_payload_to_raw_channel_bytes(f: &VideoFramePayload) -> Option<Vec<u8>> {
    let jpeg = B64.decode(&f.d).ok()?;
    if f.c == FRAME_CODEC_JPEG_RECT && f.rw > 0 && f.rh > 0 {
        let mut out = Vec::with_capacity(13 + jpeg.len());
        out.push(FRAME_CODEC_JPEG_RECT);
        out.extend_from_slice(&f.w.to_le_bytes());
        out.extend_from_slice(&f.h.to_le_bytes());
        out.extend_from_slice(&f.rx.to_le_bytes());
        out.extend_from_slice(&f.ry.to_le_bytes());
        out.extend_from_slice(&f.rw.to_le_bytes());
        out.extend_from_slice(&f.rh.to_le_bytes());
        out.extend_from_slice(&jpeg);
        Some(out)
    } else {
        let mut out = Vec::with_capacity(5 + jpeg.len());
        out.push(FRAME_CODEC_JPEG);
        out.extend_from_slice(&f.w.to_le_bytes());
        out.extend_from_slice(&f.h.to_le_bytes());
        out.extend_from_slice(&jpeg);
        Some(out)
    }
}

async fn connect_and_join(topic: &str) -> Result<(WsSink, WsRecv), String> {
    // Corporate proxies require HTTP CONNECT tunnel; fall back to reqwest-based http_tunnel when set.
    if desk_net::detect_system_proxy_url().is_some() {
        return Err("Sistem proxy algılandı; HTTPS-443 yedek tünel kullanılacak".into());
    }
    let (ws, _resp) = tokio::time::timeout(
        Duration::from_secs(4),
        tokio_tungstenite::connect_async_with_config(SUPABASE_RT_URL, None, true),
    )
    .await
    .map_err(|_| "WSS bağlantı zaman aşımı".to_string())?
    .map_err(|e| format!("WSS bağlanamadı: {e}"))?;

    let (mut sink, mut recv) = ws.split();
    sink.send(Message::Text(phx_join_msg(topic).into()))
        .await
        .map_err(|e| format!("WSS join gönderilemedi: {e}"))?;

    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err("WSS join yanıt zaman aşımı".into());
        }
        match tokio::time::timeout(rem, recv.next()).await {
            Ok(Some(Ok(Message::Text(txt)))) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt)
                    && v.get("event").and_then(|e| e.as_str()) == Some("phx_reply")
                    && v.get("ref").and_then(|r| r.as_str()) == Some("1")
                {
                    let status = v
                        .get("payload")
                        .and_then(|p| p.get("status"))
                        .and_then(|s| s.as_str())
                        .unwrap_or("");
                    if status == "ok" {
                        return Ok((sink, recv));
                    } else {
                        return Err(format!("WSS join reddedildi: {status}"));
                    }
                }
            }
            Ok(Some(Ok(Message::Ping(_)))) | Ok(Some(Ok(Message::Pong(_)))) => {}
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) => {
                return Err("WSS join sırasında kapandı".into());
            }
            Ok(Some(Err(e))) => return Err(format!("WSS join hatası: {e}")),
            _ => return Err("WSS join yanıt alınamadı".into()),
        }
    }
}

/// Attempts to run the host side of a remote desktop session over persistent dual Supabase Realtime
/// WebSockets (independent `ctrl_ws` + `vid_ws`).
///
/// Returns `true` if the WSS handshake succeeded and the session ran to completion over WSS.
/// Returns `false` if WSS was unreachable or the peer is older (`<= v0.2.7`), allowing seamless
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
    let c_topic = ctrl_topic(&tunnel_id);
    let v_topic = vid_topic(&tunnel_id);

    let (ctrl_res, vid_res) = tokio::join!(connect_and_join(&c_topic), connect_and_join(&v_topic));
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

    // Announce readiness and wait up to 2.5s for client's ws_hello.
    let ready_pkt = phx_broadcast_msg(&c_topic, "ws_ready", &serde_json::json!({}), "rdy0");
    let _ = ctrl_sink.send(Message::Text(ready_pkt.clone().into())).await;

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
            Ok(Some(Ok(Message::Text(txt)))) => {
                if let Some((ev, _)) = extract_broadcast(&txt)
                    && ev == "ws_hello"
                {
                    let _ = ctrl_sink.send(Message::Text(ready_pkt.clone().into())).await;
                    hello_ok = true;
                    break;
                }
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => break,
            Err(_) => {
                let _ = ctrl_sink.send(Message::Text(ready_pkt.clone().into())).await;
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
    let cap_c_topic = c_topic.clone();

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
                let pkt = phx_broadcast_msg(
                    &cap_c_topic,
                    "cursor",
                    &serde_json::json!({ "s": shape }),
                    "cur",
                );
                let mut s = cap_ctrl_sink.lock().await;
                let _ = s.send(Message::Text(pkt.into())).await;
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

    // Task 2: Video WebSocket sender (with 25s Phoenix heartbeat)
    let mut vid_stop = stop_rx.clone();
    let v_topic_send = v_topic.clone();
    let vid_sent_seq = Arc::clone(&sent_seq);
    let vid_last_ms = Arc::clone(&last_sent_at_ms);
    let vid_adapt = Arc::clone(&adapt_level);
    let vid_streak = Arc::clone(&good_streak);
    let video_send_task = tokio::spawn(async move {
        let mut seq = 0u64;
        let mut hb_seq = 0u64;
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
                        let b64 = B64.encode(&frame.jpeg_bytes);
                        let (c, rx, ry, rw, rh) = match frame.dirty_rect {
                            Some(r) => (FRAME_CODEC_JPEG_RECT, r.x, r.y, r.width, r.height),
                            None => (FRAME_CODEC_JPEG, 0, 0, 0, 0),
                        };
                        let payload = VideoFramePayload {
                            s: seq,
                            c,
                            w: frame.width,
                            h: frame.height,
                            rx,
                            ry,
                            rw,
                            rh,
                            d: b64,
                        };
                        let msg = phx_broadcast_msg(&v_topic_send, "frame", &payload, &format!("f{seq}"));
                        let t0 = Instant::now();
                        if vid_sink.send(Message::Text(msg.into())).await.is_err() {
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
                    hb_seq += 1;
                    if vid_sink.send(Message::Text(phx_heartbeat_msg(hb_seq).into())).await.is_err() {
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

    // Task 3: Phoenix heartbeat for control socket
    let ctrl_sink_hb = Arc::clone(&ctrl_sink);
    let mut hb_stop = stop_rx.clone();
    let ctrl_hb_task = tokio::spawn(async move {
        let mut hb_seq = 0u64;
        let mut hb_tick = tokio::time::interval(Duration::from_secs(25));
        hb_tick.tick().await;
        loop {
            tokio::select! {
                _ = hb_tick.tick() => {
                    hb_seq += 1;
                    let mut s = ctrl_sink_hb.lock().await;
                    if s.send(Message::Text(phx_heartbeat_msg(hb_seq).into())).await.is_err() {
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
            let topic_cw = c_topic.clone();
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
                                let msg = CtrlBatchPayload {
                                    msgs: vec![ControlMessage::HostClipboardChanged],
                                };
                                let pkt = phx_broadcast_msg(&topic_cw, "ctrl", &msg, "hcb");
                                let mut sink = sink_cw.lock().await;
                                if sink.send(Message::Text(pkt.into())).await.is_err() {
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
        let ws_item = tokio::select! {
            item = ctrl_recv.next() => item,
            _ = ctrl_stop.changed() => {
                let disc = CtrlBatchPayload {
                    msgs: vec![ControlMessage::Disconnect {
                        reason: "Oturum ana bilgisayar tarafından sonlandırıldı.".into(),
                    }],
                };
                let pkt = phx_broadcast_msg(&c_topic, "ctrl", &disc, "disc");
                let mut s = ctrl_sink.lock().await;
                let _ = s.send(Message::Text(pkt.into())).await;
                break;
            }
        };

        let Some(Ok(ws_msg)) = ws_item else {
            break;
        };
        let txt = match ws_msg {
            Message::Text(t) => t,
            Message::Close(_) => break,
            _ => continue,
        };
        let Some((ev, data)) = extract_broadcast(&txt) else {
            continue;
        };
        if ev != "ctrl" {
            continue;
        }
        let Ok(batch) = serde_json::from_value::<CtrlBatchPayload>(data) else {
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
                            let ack = CtrlBatchPayload {
                                msgs: vec![ControlMessage::ActionResult {
                                    action: "send_sas".into(),
                                    ok,
                                    message,
                                }],
                            };
                            let pkt = phx_broadcast_msg(&c_topic, "ctrl", &ack, "sas");
                            let mut s = ctrl_sink.lock().await;
                            let _ = s.send(Message::Text(pkt.into())).await;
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
                        let topic_r = c_topic.clone();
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
                            let ack = CtrlBatchPayload {
                                msgs: vec![ControlMessage::ActionResult {
                                    action: "restart".into(),
                                    ok,
                                    message,
                                }],
                            };
                            let pkt = phx_broadcast_msg(&topic_r, "ctrl", &ack, "rst");
                            let mut s = sink_r.lock().await;
                            let _ = s.send(Message::Text(pkt.into())).await;
                        });
                    } else {
                        let ack = CtrlBatchPayload {
                            msgs: vec![ControlMessage::ActionResult {
                                action: "restart".into(),
                                ok: false,
                                message: "Bu oturumda yeniden başlatma izni yok.".into(),
                            }],
                        };
                        let pkt = phx_broadcast_msg(&c_topic, "ctrl", &ack, "rst");
                        let mut s = ctrl_sink.lock().await;
                        let _ = s.send(Message::Text(pkt.into())).await;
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
                        let ack = CtrlBatchPayload {
                            msgs: vec![ControlMessage::FileClipAck {
                                batch_id,
                                ok: false,
                                message: e,
                            }],
                        };
                        let pkt = phx_broadcast_msg(&c_topic, "ctrl", &ack, "fack");
                        let mut s = ctrl_sink.lock().await;
                        let _ = s.send(Message::Text(pkt.into())).await;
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
                                    let ack = CtrlBatchPayload {
                                        msgs: vec![ControlMessage::FileClipChunkAck {
                                            batch_id,
                                            file_idx,
                                            next_offset: receipt.next_offset,
                                        }],
                                    };
                                    let pkt = phx_broadcast_msg(&c_topic, "ctrl", &ack, "cack");
                                    let mut s = ctrl_sink.lock().await;
                                    let _ = s.send(Message::Text(pkt.into())).await;
                                }
                            }
                            Err(e) => {
                                let ack = CtrlBatchPayload {
                                    msgs: vec![ControlMessage::FileClipAck {
                                        batch_id,
                                        ok: false,
                                        message: e,
                                    }],
                                };
                                let pkt = phx_broadcast_msg(&c_topic, "ctrl", &ack, "fack");
                                let mut s = ctrl_sink.lock().await;
                                let _ = s.send(Message::Text(pkt.into())).await;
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
                                let ack = CtrlBatchPayload {
                                    msgs: vec![ControlMessage::FileClipAck {
                                        batch_id: ready.batch_id,
                                        ok: true,
                                        message: format!("{count} dosya panoya kopyalandı."),
                                    }],
                                };
                                let pkt = phx_broadcast_msg(&c_topic, "ctrl", &ack, "fack");
                                {
                                    let mut s = ctrl_sink.lock().await;
                                    let _ = s.send(Message::Text(pkt.into())).await;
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
                                let ack = CtrlBatchPayload {
                                    msgs: vec![ControlMessage::FileClipAck {
                                        batch_id,
                                        ok: false,
                                        message: e,
                                    }],
                                };
                                let pkt = phx_broadcast_msg(&c_topic, "ctrl", &ack, "fack");
                                let mut s = ctrl_sink.lock().await;
                                let _ = s.send(Message::Text(pkt.into())).await;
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
                    let pong = CtrlBatchPayload {
                        msgs: vec![ControlMessage::Pong { ts_ms }],
                    };
                    let pkt = phx_broadcast_msg(&c_topic, "ctrl", &pong, "pong");
                    let mut s = ctrl_sink.lock().await;
                    let _ = s.send(Message::Text(pkt.into())).await;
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

/// Attempts to connect the client side over persistent dual Supabase Realtime WebSockets (WSS-443).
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
    let c_topic = ctrl_topic(&tunnel_id);
    let v_topic = vid_topic(&tunnel_id);

    let (ctrl_res, vid_res) = tokio::join!(connect_and_join(&c_topic), connect_and_join(&v_topic));
    let (mut ctrl_sink, mut ctrl_recv) = ctrl_res.ok()?;
    let (_vid_sink, mut vid_recv) = vid_res.ok()?;

    // Handshake: send ws_hello every 250ms up to 2.5s waiting for host's ws_ready.
    let hello_pkt = phx_broadcast_msg(&c_topic, "ws_hello", &serde_json::json!({}), "hi0");
    let _ = ctrl_sink.send(Message::Text(hello_pkt.clone().into())).await;

    let mut ready = false;
    let deadline = Instant::now() + Duration::from_millis(2500);
    let mut next_hello = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        let rem = next_hello.min(deadline).saturating_duration_since(Instant::now());
        match tokio::time::timeout(rem, ctrl_recv.next()).await {
            Ok(Some(Ok(Message::Text(txt)))) => {
                if let Some((ev, _)) = extract_broadcast(&txt)
                    && ev == "ws_ready"
                {
                    let _ = ctrl_sink.send(Message::Text(hello_pkt.clone().into())).await;
                    ready = true;
                    break;
                }
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => break,
            Err(_) => {
                let _ = ctrl_sink.send(Message::Text(hello_pkt.clone().into())).await;
                next_hello = Instant::now() + Duration::from_millis(250);
            }
            _ => {}
        }
    }

    if !ready {
        info!("WSS client handshake timed out (older host?); falling back to HTTPS-443");
        let _ = ctrl_sink.close().await;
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
        // (keeps well below Supabase's 100 msg/s broadcast limit while keeping clicks/keys instant!)
        let c_topic_send = c_topic.clone();
        let send_task = tokio::spawn(async move {
            let mut seq = 0u64;
            let mut hb_seq = 0u64;
            let init_ping = CtrlBatchPayload {
                msgs: vec![ControlMessage::Ping { ts_ms: now_ms() }],
            };
            let _ = ctrl_sink
                .send(Message::Text(
                    phx_broadcast_msg(&c_topic_send, "ctrl", &init_ping, "p0").into(),
                ))
                .await;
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
                        // Never merge FileClipStart/Chunk/Commit messages into one Broadcast frame
                        // so every Supabase Realtime frame stays strictly under the 250 KB limit.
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
                                if !normal_buf.is_empty() {
                                    seq += 1;
                                    let pkt = phx_broadcast_msg(
                                        &c_topic_send,
                                        "ctrl",
                                        &CtrlBatchPayload {
                                            msgs: std::mem::take(&mut normal_buf),
                                        },
                                        &format!("c{seq}"),
                                    );
                                    if ctrl_sink.send(Message::Text(pkt.into())).await.is_err() {
                                        send_failed = true;
                                        break;
                                    }
                                }
                                seq += 1;
                                let pkt = phx_broadcast_msg(
                                    &c_topic_send,
                                    "ctrl",
                                    &CtrlBatchPayload { msgs: vec![m] },
                                    &format!("f{seq}"),
                                );
                                if ctrl_sink.send(Message::Text(pkt.into())).await.is_err() {
                                    send_failed = true;
                                    break;
                                }
                            } else {
                                normal_buf.push(m);
                            }
                        }
                        if !send_failed && !normal_buf.is_empty() {
                            seq += 1;
                            let pkt = phx_broadcast_msg(
                                &c_topic_send,
                                "ctrl",
                                &CtrlBatchPayload { msgs: normal_buf },
                                &format!("c{seq}"),
                            );
                            if ctrl_sink.send(Message::Text(pkt.into())).await.is_err() {
                                send_failed = true;
                            }
                        }
                        if send_failed || is_disc {
                            break;
                        }
                    }
                    _ = flush_sleep => {
                        if let Some(aseq) = pending_ack.take() {
                            ack_count = 0;
                            ack_deadline = None;
                            seq += 1;
                            let pkt = phx_broadcast_msg(
                                &c_topic_send,
                                "ctrl",
                                &CtrlBatchPayload { msgs: vec![ControlMessage::FrameAck { seq: aseq }] },
                                &format!("a{seq}"),
                            );
                            if ctrl_sink.send(Message::Text(pkt.into())).await.is_err() {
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
                        seq += 1;
                        let pkt = phx_broadcast_msg(
                            &c_topic_send,
                            "ctrl",
                            &CtrlBatchPayload { msgs },
                            &format!("p{seq}"),
                        );
                        if ctrl_sink.send(Message::Text(pkt.into())).await.is_err() {
                            break;
                        }
                    }
                    _ = hb_tick.tick() => {
                        hb_seq += 1;
                        if ctrl_sink.send(Message::Text(phx_heartbeat_msg(hb_seq).into())).await.is_err() {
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
                let txt = match ws_msg {
                    Message::Text(t) => t,
                    Message::Close(_) => return "Bağlantı kapandı.".to_string(),
                    _ => continue,
                };
                let Some((ev, data)) = extract_broadcast(&txt) else {
                    continue;
                };
                if ev == "cursor" {
                    if let Some(shape) = data.get("s").and_then(|v| v.as_str()) {
                        let _ = app_cursor.emit(
                            "session-cursor",
                            SessionCursorEvent {
                                session_id: sid_cursor.clone(),
                                cursor: shape.to_string(),
                            },
                        );
                    }
                    continue;
                }
                if ev != "ctrl" {
                    continue;
                }
                let Ok(batch) = serde_json::from_value::<CtrlBatchPayload>(data) else {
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
            let mut _vid_sink_keep = _vid_sink;
            let mut hb_seq = 0u64;
            let mut hb_tick = tokio::time::interval(Duration::from_secs(25));
            hb_tick.tick().await;
            loop {
                tokio::select! {
                    item = vid_recv.next() => {
                        let Some(Ok(ws_msg)) = item else {
                            break;
                        };
                        let txt = match ws_msg {
                            Message::Text(t) => t,
                            Message::Close(_) => break,
                            _ => continue,
                        };
                        let Some((ev, data)) = extract_broadcast(&txt) else {
                            continue;
                        };
                        if ev != "frame" {
                            continue;
                        }
                        let Ok(frame) = serde_json::from_value::<VideoFramePayload>(data) else {
                            continue;
                        };
                        let _ = ctrl_tx_ack.try_send(ControlMessage::FrameAck { seq: frame.s });
                        if let Some(raw) = frame_payload_to_raw_channel_bytes(&frame) {
                            frame_sink.send_frame(raw);
                            frames_in_window += 1;
                            let elapsed = window_start.elapsed().as_secs_f32();
                            if elapsed >= 1.0 {
                                *fps_writer.lock().await = frames_in_window as f32 / elapsed;
                                frames_in_window = 0;
                                window_start = Instant::now();
                            }
                        }
                    }
                    _ = hb_tick.tick() => {
                        hb_seq += 1;
                        if _vid_sink_keep.send(Message::Text(phx_heartbeat_msg(hb_seq).into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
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
        fingerprint: "WSS-443 · Hızlı WebSocket".to_string(),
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
    fn phoenix_broadcast_roundtrip_works() {
        let batch = CtrlBatchPayload {
            msgs: vec![ControlMessage::Ping { ts_ms: 42 }],
        };
        let wire = phx_broadcast_msg("realtime:myl-c-abc", "ctrl", &batch, "c1");
        let (ev, data) = extract_broadcast(&wire).expect("extract broadcast");
        assert_eq!(ev, "ctrl");
        let decoded: CtrlBatchPayload = serde_json::from_value(data).expect("decode batch");
        assert!(matches!(decoded.msgs.as_slice(), [ControlMessage::Ping { ts_ms: 42 }]));
    }

    #[test]
    fn video_frame_payload_decodes_full_and_dirty_rect() {
        let full = VideoFramePayload {
            s: 7,
            c: FRAME_CODEC_JPEG,
            w: 1920,
            h: 1080,
            rx: 0,
            ry: 0,
            rw: 0,
            rh: 0,
            d: B64.encode([0xFFu8, 0xD8, 0xFF, 0xD9]),
        };
        let raw_full = frame_payload_to_raw_channel_bytes(&full).expect("full bytes");
        assert_eq!(raw_full[0], FRAME_CODEC_JPEG);
        assert_eq!(u16::from_le_bytes([raw_full[1], raw_full[2]]), 1920);
        assert_eq!(u16::from_le_bytes([raw_full[3], raw_full[4]]), 1080);
        assert_eq!(&raw_full[5..], &[0xFF, 0xD8, 0xFF, 0xD9]);

        let rect = VideoFramePayload {
            s: 8,
            c: FRAME_CODEC_JPEG_RECT,
            w: 1920,
            h: 1080,
            rx: 10,
            ry: 20,
            rw: 64,
            rh: 32,
            d: B64.encode([0xFFu8, 0xD8, 0xAA, 0xD9]),
        };
        let raw_rect = frame_payload_to_raw_channel_bytes(&rect).expect("rect bytes");
        assert_eq!(raw_rect[0], FRAME_CODEC_JPEG_RECT);
        assert_eq!(u16::from_le_bytes([raw_rect[5], raw_rect[6]]), 10);
        assert_eq!(u16::from_le_bytes([raw_rect[7], raw_rect[8]]), 20);
        assert_eq!(u16::from_le_bytes([raw_rect[9], raw_rect[10]]), 64);
        assert_eq!(u16::from_le_bytes([raw_rect[11], raw_rect[12]]), 32);
        assert_eq!(&raw_rect[13..], &[0xFF, 0xD8, 0xAA, 0xD9]);
    }
}

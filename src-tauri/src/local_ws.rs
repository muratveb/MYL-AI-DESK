use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use desk_core::{ControlMessage, InputEvent, MouseBtn};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info};

type WsSlot = Arc<StdMutex<Option<mpsc::Sender<Vec<u8>>>>>;
type SessionEntry = (WsSlot, mpsc::Sender<ControlMessage>);

/// Sends encoded video frames directly over the zero-overhead `127.0.0.1` binary WebSocket
/// (bypassing Tauri's `eval()` + `ipc://fetch` round-trip!), falling back seamlessly to the
/// Tauri `Channel` until the socket opens or if it closes.
#[derive(Clone)]
pub struct LocalFrameSink {
    ws_tx: WsSlot,
    fallback: Channel<InvokeResponseBody>,
}

impl LocalFrameSink {
    pub fn fallback_only(fallback: Channel<InvokeResponseBody>) -> Self {
        Self {
            ws_tx: Arc::new(StdMutex::new(None)),
            fallback,
        }
    }

    pub fn send_frame(&self, bytes: Vec<u8>) {
        let mut fallback_bytes = None;
        if let Ok(mut guard) = self.ws_tx.lock() {
            if let Some(tx) = guard.as_ref() {
                match tx.try_send(bytes) {
                    Ok(()) => return,
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        // Drop stale frame rather than building multi-frame WebView latency.
                        return;
                    }
                    Err(mpsc::error::TrySendError::Closed(b)) => {
                        *guard = None;
                        fallback_bytes = Some(b);
                    }
                }
            } else {
                fallback_bytes = Some(bytes);
            }
        }
        if let Some(b) = fallback_bytes {
            let _ = self.fallback.send(InvokeResponseBody::Raw(b));
        }
    }
}

pub struct LocalWsHub {
    port: u16,
    token: String,
    sessions: Arc<StdMutex<HashMap<String, SessionEntry>>>,
}

impl LocalWsHub {
    pub fn ws_url(&self) -> String {
        format!("ws://127.0.0.1:{}", self.port)
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn register_session(
        &self,
        session_id: String,
        control_tx: mpsc::Sender<ControlMessage>,
        fallback: Channel<InvokeResponseBody>,
    ) -> LocalFrameSink {
        let ws_tx = Arc::new(StdMutex::new(None));
        if let Ok(mut map) = self.sessions.lock() {
            map.insert(session_id, (Arc::clone(&ws_tx), control_tx));
        }
        LocalFrameSink { ws_tx, fallback }
    }

    pub fn unregister_session(&self, session_id: &str) {
        if let Ok(mut map) = self.sessions.lock()
            && let Some((slot, _)) = map.remove(session_id)
            && let Ok(mut g) = slot.lock()
        {
            *g = None;
        }
    }
}

#[derive(Debug, Deserialize)]
struct LocalWsAuth {
    token: String,
    session_id: String,
}

/// Decodes a compact binary `InputEvent` sent from the WebView over `ws://127.0.0.1:<port>`.
/// Layout:
/// - `1` + `x: f32 LE` + `y: f32 LE` -> `MouseMove`
/// - `2` + `btn: u8` (`0`=Left, `1`=Middle, `2`=Right) + `down: u8` -> `MouseButton`
/// - `3` + `dx: i32 LE` + `dy: i32 LE` -> `MouseWheel`
/// - `4` + `down: u8` + `utf8(code)` -> `Key`
/// - `5` -> `ReleaseAllKeys`
pub fn decode_binary_input(data: &[u8]) -> Option<InputEvent> {
    let kind = *data.first()?;
    match kind {
        1 if data.len() >= 9 => {
            let x = f32::from_le_bytes(data[1..5].try_into().ok()?).clamp(0.0, 1.0);
            let y = f32::from_le_bytes(data[5..9].try_into().ok()?).clamp(0.0, 1.0);
            if !x.is_finite() || !y.is_finite() {
                return None;
            }
            Some(InputEvent::MouseMove { x, y })
        }
        2 if data.len() >= 3 => {
            let button = match data[1] {
                0 => MouseBtn::Left,
                1 => MouseBtn::Middle,
                2 => MouseBtn::Right,
                _ => return None,
            };
            Some(InputEvent::MouseButton {
                button,
                down: data[2] != 0,
            })
        }
        3 if data.len() >= 9 => {
            let dx = i32::from_le_bytes(data[1..5].try_into().ok()?);
            let dy = i32::from_le_bytes(data[5..9].try_into().ok()?);
            Some(InputEvent::MouseWheel { dx, dy })
        }
        4 if data.len() >= 3 => {
            let down = data[1] != 0;
            let code = std::str::from_utf8(&data[2..]).ok()?.to_string();
            if code.is_empty() || code.len() > 64 {
                return None;
            }
            Some(InputEvent::Key { code, down })
        }
        5 => Some(InputEvent::ReleaseAllKeys),
        6 => Some(InputEvent::SendSas),
        _ => None,
    }
}

pub async fn start_local_ws_hub() -> Option<Arc<LocalWsHub>> {
    let listener = TcpListener::bind("127.0.0.1:0").await.ok()?;
    let port = listener.local_addr().ok()?.port();
    let mut rand_bytes = [0u8; 16];
    getrandom::fill(&mut rand_bytes).ok()?;
    let token = hex::encode(rand_bytes);
    let sessions: Arc<StdMutex<HashMap<String, SessionEntry>>> =
        Arc::new(StdMutex::new(HashMap::new()));

    let hub = Arc::new(LocalWsHub {
        port,
        token: token.clone(),
        sessions: Arc::clone(&sessions),
    });

    info!("Local zero-latency binary WebSocket bridge listening on ws://127.0.0.1:{port}");

    tokio::spawn(async move {
        loop {
            let Ok((stream, _peer)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            let _ = stream.set_nodelay(true);
            let tok = token.clone();
            let sess_map = Arc::clone(&sessions);
            tokio::spawn(async move {
                let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let (mut sink, mut recv) = ws.split();

                // Require matching session token as the very first text frame.
                let auth_msg =
                    match tokio::time::timeout(Duration::from_secs(5), recv.next()).await {
                        Ok(Some(Ok(Message::Text(txt)))) => txt,
                        _ => return,
                    };
                let Ok(auth) = serde_json::from_str::<LocalWsAuth>(&auth_msg) else {
                    return;
                };
                if auth.token != tok {
                    debug!("Local WS auth token mismatch");
                    return;
                }
                let entry = sess_map
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&auth.session_id).cloned());
                let Some((ws_slot, control_tx)) = entry else {
                    return;
                };

                let (frame_tx, mut frame_rx) = mpsc::channel::<Vec<u8>>(32);
                if let Ok(mut g) = ws_slot.lock() {
                    *g = Some(frame_tx);
                }

                let writer = tokio::spawn(async move {
                    while let Some(frame) = frame_rx.recv().await {
                        if sink.send(Message::Binary(frame.into())).await.is_err() {
                            break;
                        }
                    }
                    let _ = sink.close().await;
                });

                let reader = tokio::spawn(async move {
                    while let Some(Ok(msg)) = recv.next().await {
                        match msg {
                            Message::Binary(bin) => {
                                if let Some(ev) = decode_binary_input(&bin) {
                                    let _ = control_tx.try_send(ControlMessage::Input(ev));
                                }
                            }
                            Message::Close(_) => break,
                            _ => {}
                        }
                    }
                });

                tokio::select! {
                    _ = writer => {}
                    _ = reader => {}
                }
                if let Ok(mut g) = ws_slot.lock() {
                    *g = None;
                }
            });
        }
    });

    Some(hub)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_binary_input_roundtrip_all_variants() {
        let mut mv = vec![1u8];
        mv.extend_from_slice(&0.42f32.to_le_bytes());
        mv.extend_from_slice(&1.5f32.to_le_bytes());
        match decode_binary_input(&mv).expect("mouse move") {
            InputEvent::MouseMove { x, y } => {
                assert!((x - 0.42).abs() < 1e-5);
                assert_eq!(y, 1.0);
            }
            _ => panic!("wrong variant"),
        }

        match decode_binary_input(&[2, 2, 1]).expect("mouse button") {
            InputEvent::MouseButton { button, down } => {
                assert_eq!(button, MouseBtn::Right);
                assert!(down);
            }
            _ => panic!("wrong variant"),
        }

        let mut wh = vec![3u8];
        wh.extend_from_slice(&(-120i32).to_le_bytes());
        wh.extend_from_slice(&120i32.to_le_bytes());
        match decode_binary_input(&wh).expect("mouse wheel") {
            InputEvent::MouseWheel { dx, dy } => {
                assert_eq!(dx, -120);
                assert_eq!(dy, 120);
            }
            _ => panic!("wrong variant"),
        }

        let mut key = vec![4u8, 1u8];
        key.extend_from_slice(b"KeyA");
        match decode_binary_input(&key).expect("key") {
            InputEvent::Key { code, down } => {
                assert_eq!(code, "KeyA");
                assert!(down);
            }
            _ => panic!("wrong variant"),
        }

        assert!(matches!(
            decode_binary_input(&[5]),
            Some(InputEvent::ReleaseAllKeys)
        ));
        assert!(matches!(
            decode_binary_input(&[6]),
            Some(InputEvent::SendSas)
        ));
        assert!(decode_binary_input(&[9, 0]).is_none());
    }
}

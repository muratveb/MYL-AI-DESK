use serde::{Deserialize, Serialize};

pub const ALPN: &[u8] = b"myl-ai-desk/v1";
pub const PROTOCOL_VERSION: u32 = 1;
pub const FRAME_CODEC_JPEG: u8 = 1;
pub const FRAME_CODEC_JPEG_RECT: u8 = 2;
pub const REASON_PASSWORD_REQUIRED: &str = "PASSWORD_REQUIRED";
pub const REASON_INVALID_PASSWORD_PREFIX: &str = "INVALID_PASSWORD:";

/// Physical monitor information reported by the host OS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

/// Virtual desktop bounds of a monitor (for accurate pointer mapping).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorRect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QualityPreset {
    #[default]
    Auto,
    Ultra,
    High,
    Balanced,
    LowBandwidth,
}

impl QualityPreset {
    pub fn jpeg_quality(self) -> u8 {
        match self {
            Self::Ultra => 94,
            Self::High => 86,
            Self::Auto => 80,
            Self::Balanced => 74,
            Self::LowBandwidth => 50,
        }
    }

    pub fn scale_factor(self) -> f32 {
        match self {
            Self::Ultra | Self::High | Self::Auto | Self::Balanced => 1.0,
            Self::LowBandwidth => 0.75,
        }
    }

    pub fn target_fps(self) -> u64 {
        match self {
            Self::Ultra | Self::High | Self::Auto => 60,
            Self::Balanced => 45,
            Self::LowBandwidth => 24,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    P2p,
    Relay,
    Lan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPermissions {
    pub allow_input: bool,
    pub allow_clipboard: bool,
}

impl Default for SessionPermissions {
    fn default() -> Self {
        Self {
            allow_input: true,
            allow_clipboard: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthPayload {
    Interactive,
    UnattendedPassword { password: String },
    ManualConsent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseBtn {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputEvent {
    MouseMove { x: f32, y: f32 },
    MouseButton { button: MouseBtn, down: bool },
    MouseWheel { dx: i32, dy: i32 },
    Key { code: String, down: bool },
    ReleaseAllKeys,
    SendSas,
}

/// Length-prefixed JSON control message exchanged over the reliable bi-di QUIC stream.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "msg", rename_all = "snake_case")]
pub enum ControlMessage {
    Hello {
        protocol_version: u32,
        caller_id: String,
        caller_alias: Option<String>,
        caller_hostname: String,
        auth: AuthPayload,
        #[serde(default)]
        supports_cursor: bool,
    },
    HelloResponse {
        accepted: bool,
        reason: Option<String>,
        host_id: String,
        host_alias: Option<String>,
        host_hostname: String,
        monitors: Vec<MonitorInfo>,
        permissions: SessionPermissions,
    },
    Input(InputEvent),
    ClipboardSync {
        text: String,
    },
    HostClipboardChanged,
    SelectMonitor {
        index: usize,
    },
    SetQuality {
        preset: QualityPreset,
    },
    AdaptResolution {
        width: u32,
        height: u32,
        restore: bool,
    },
    SetAutoDetectLink {
        enabled: bool,
    },
    Ping {
        ts_ms: u64,
    },
    Pong {
        ts_ms: u64,
    },
    FrameAck {
        seq: u64,
    },
    CursorShape {
        shape: String,
    },
    SwitchSidesRequest {
        requester_target: String,
        requester_label: String,
    },
    RemoteRestart,
    FileClipStart {
        batch_id: String,
        file_idx: u32,
        file_count: u32,
        filename: String,
        total_size: u64,
    },
    FileClipChunk {
        batch_id: String,
        file_idx: u32,
        offset: u64,
        data_b64: String,
    },
    FileClipChunkAck {
        batch_id: String,
        file_idx: u32,
        next_offset: u64,
    },
    FileClipCommit {
        batch_id: String,
        file_idx: u32,
        blake3_hex: String,
        auto_paste: bool,
    },
    FileClipAck {
        batch_id: String,
        ok: bool,
        message: String,
    },
    ActionResult {
        action: String,
        ok: bool,
        message: String,
    },
    Disconnect {
        reason: String,
    },
}

/// Fixed 17-byte binary header preceding every encoded video frame on the uni-di QUIC stream.
/// Layout: `[codec: u8][width: u16 LE][height: u16 LE][ts_ms: u64 LE][payload_len: u32 LE]`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub codec: u8,
    pub width: u16,
    pub height: u16,
    pub ts_ms: u64,
    pub payload_len: u32,
}

impl FrameHeader {
    pub const SIZE: usize = 17;

    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut buf = [0u8; Self::SIZE];
        buf[0] = self.codec;
        buf[1..3].copy_from_slice(&self.width.to_le_bytes());
        buf[3..5].copy_from_slice(&self.height.to_le_bytes());
        buf[5..13].copy_from_slice(&self.ts_ms.to_le_bytes());
        buf[13..17].copy_from_slice(&self.payload_len.to_le_bytes());
        buf
    }

    pub fn decode(buf: &[u8; Self::SIZE]) -> Self {
        Self {
            codec: buf[0],
            width: u16::from_le_bytes([buf[1], buf[2]]),
            height: u16::from_le_bytes([buf[3], buf[4]]),
            ts_ms: u64::from_le_bytes(buf[5..13].try_into().unwrap()),
            payload_len: u32::from_le_bytes(buf[13..17].try_into().unwrap()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_header_roundtrip() {
        let h = FrameHeader {
            codec: FRAME_CODEC_JPEG,
            width: 1920,
            height: 1080,
            ts_ms: 1_735_600_000_123,
            payload_len: 98_432,
        };
        let encoded = h.encode();
        assert_eq!(FrameHeader::decode(&encoded), h);
    }

    #[test]
    fn control_message_json_roundtrip() {
        let msg = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            caller_id: "4829103759208412".into(),
            caller_alias: Some("murat@myldesk".into()),
            caller_hostname: "EV-PC".into(),
            auth: AuthPayload::Interactive,
            supports_cursor: true,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let back: ControlMessage = serde_json::from_str(&json).unwrap();
        assert!(matches!(back, ControlMessage::Hello { .. }));
    }
}

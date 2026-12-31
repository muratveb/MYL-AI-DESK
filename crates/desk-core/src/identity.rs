use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const ALIAS_DOMAIN: &str = "myldesk";
pub const DEVICE_ID_LEN: usize = 16;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum IdentityError {
    #[error("Geçersiz cihaz ID: 16 haneli rakam olmalıdır (ör. 4829 1037 5920 8412).")]
    InvalidDeviceId,
    #[error("Geçersiz takma ad: 3-32 karakter olmalı ve sadece a-z, 0-9, '.', '_', '-' içermelidir.")]
    InvalidAlias,
    #[error("Geçersiz bağlantı hedefi: '{0}'")]
    InvalidTarget(String),
    #[error("Geçersiz e-posta adresi.")]
    InvalidEmail,
    #[error("Rastgele sayı üretimi başarısız oldu: {0}")]
    RandomFailure(String),
}

/// Cryptographically random 16-digit numeric device ID (first digit 1-9).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(String);

impl DeviceId {
    pub fn generate_random() -> Result<Self, IdentityError> {
        let mut bytes = [0u8; DEVICE_ID_LEN];
        getrandom::fill(&mut bytes).map_err(|e| IdentityError::RandomFailure(e.to_string()))?;
        let mut digits = String::with_capacity(DEVICE_ID_LEN);
        for (i, b) in bytes.iter().enumerate() {
            let d = if i == 0 { 1 + (b % 9) } else { b % 10 };
            digits.push((b'0' + d) as char);
        }
        Ok(Self(digits))
    }

    pub fn parse(input: &str) -> Result<Self, IdentityError> {
        let cleaned: String = input
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
            .collect();
        if cleaned.len() != DEVICE_ID_LEN
            || !cleaned.bytes().all(|b| b.is_ascii_digit())
            || cleaned.starts_with('0')
        {
            return Err(IdentityError::InvalidDeviceId);
        }
        Ok(Self(cleaned))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Formats 16 digits as `XXXX XXXX XXXX XXXX`.
    pub fn formatted(&self) -> String {
        format!(
            "{} {} {} {}",
            &self.0[0..4],
            &self.0[4..8],
            &self.0[8..12],
            &self.0[12..16]
        )
    }
}

impl std::fmt::Display for DeviceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.formatted())
    }
}

/// Normalized user alias in the form `kullanici@myldesk`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceAlias(String);

impl DeviceAlias {
    pub fn normalize(input: &str) -> Result<Self, IdentityError> {
        let trimmed = input.trim().to_ascii_lowercase();
        let local = if let Some((name, domain)) = trimmed.split_once('@') {
            if domain != ALIAS_DOMAIN {
                return Err(IdentityError::InvalidAlias);
            }
            name
        } else {
            trimmed.as_str()
        };

        if local.len() < 3 || local.len() > 32 {
            return Err(IdentityError::InvalidAlias);
        }
        let valid_chars = local
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'));
        let valid_edges = !local.starts_with('.')
            && !local.ends_with('.')
            && !local.starts_with('-')
            && !local.ends_with('-');
        if !valid_chars || !valid_edges {
            return Err(IdentityError::InvalidAlias);
        }

        Ok(Self(format!("{local}@{ALIAS_DOMAIN}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn local_part(&self) -> &str {
        self.0.split('@').next().unwrap_or(&self.0)
    }
}

impl std::fmt::Display for DeviceAlias {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Parsed connection target entered in Quick Connect or loaded from address book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ConnectTarget {
    DeviceId(DeviceId),
    Alias(DeviceAlias),
    EndpointId(String),
    EndpointWithRelay {
        endpoint_id: String,
        relay_url: String,
    },
    DirectAddr(String),
}

impl ConnectTarget {
    pub fn parse(input: &str) -> Result<Self, IdentityError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(IdentityError::InvalidTarget(trimmed.to_string()));
        }

        // 0. Direct directory-independent ticket: `myl1:<64-hex-eid>@<relay_url>`
        if let Some(rest) = trimmed.strip_prefix("myl1:") {
            let (eid_part, relay_part) = rest
                .split_once('@')
                .ok_or_else(|| IdentityError::InvalidTarget(trimmed.to_string()))?;
            let eid = eid_part.trim().to_ascii_lowercase();
            let relay = relay_part.trim().to_string();
            if eid.len() == 64
                && eid.bytes().all(|b| b.is_ascii_hexdigit())
                && (relay.starts_with("https://") || relay.starts_with("http://"))
            {
                return Ok(Self::EndpointWithRelay {
                    endpoint_id: eid,
                    relay_url: relay,
                });
            }
            return Err(IdentityError::InvalidTarget(trimmed.to_string()));
        }

        // 1. Try 16-digit numeric DeviceId first (ignores spaces, hyphens, underscores).
        let stripped: String = trimmed
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
            .collect();
        if stripped.len() == DEVICE_ID_LEN && stripped.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(Self::DeviceId(DeviceId::parse(&stripped)?));
        }

        // 2. Direct IP:Port (for local debugging or direct links).
        if trimmed.contains(':') && trimmed.parse::<std::net::SocketAddr>().is_ok() {
            return Ok(Self::DirectAddr(trimmed.to_string()));
        }

        // 3. Raw 64-char hex iroh EndpointId.
        if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(Self::EndpointId(trimmed.to_ascii_lowercase()));
        }

        // 4. Alias (`murat@myldesk` or bare `murat` auto-expanded to `murat@myldesk`).
        if let Ok(alias) = DeviceAlias::normalize(trimmed) {
            return Ok(Self::Alias(alias));
        }

        Err(IdentityError::InvalidTarget(trimmed.to_string()))
    }

    /// Canonical key used for TOFU trust pinning and recent session lookup.
    pub fn canonical_key(&self) -> String {
        match self {
            Self::DeviceId(id) => format!("id:{}", id.as_str()),
            Self::Alias(alias) => format!("alias:{}", alias.as_str()),
            Self::EndpointId(eid) => format!("eid:{eid}"),
            Self::EndpointWithRelay { endpoint_id, .. } => format!("eid:{endpoint_id}"),
            Self::DirectAddr(addr) => format!("addr:{addr}"),
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::DeviceId(id) => id.formatted(),
            Self::Alias(alias) => alias.to_string(),
            Self::EndpointId(eid) => format!("{}…{}", &eid[..8], &eid[eid.len() - 6..]),
            Self::EndpointWithRelay { endpoint_id, .. } => {
                format!("{}…{}", &endpoint_id[..8], &endpoint_id[endpoint_id.len() - 6..])
            }
            Self::DirectAddr(addr) => addr.clone(),
        }
    }
}

pub const RECOVERY_KEY_LEN: usize = 64;
const RECOVERY_ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

/// Generates a cryptographically random 64-character unambiguous alphanumeric recovery key.
pub fn generate_recovery_key_64() -> Result<String, IdentityError> {
    let mut bytes = [0u8; RECOVERY_KEY_LEN];
    getrandom::fill(&mut bytes).map_err(|e| IdentityError::RandomFailure(e.to_string()))?;
    let mut out = String::with_capacity(RECOVERY_KEY_LEN);
    for b in bytes {
        let idx = (b as usize) % RECOVERY_ALPHABET.len();
        out.push(RECOVERY_ALPHABET[idx] as char);
    }
    Ok(out)
}

/// Strips spaces, dashes, and line breaks so pasted/grouped recovery keys normalize cleanly.
pub fn normalize_recovery_key(input: &str) -> String {
    input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .collect()
}

/// Formats a 64-character recovery key into 4 lines / groups of 16 characters separated by spaces.
pub fn format_recovery_key(raw: &str) -> String {
    let clean = normalize_recovery_key(raw);
    clean
        .as_bytes()
        .chunks(16)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("-")
}

/// Validates and lowercases an email address (`local@domain.tld`).
pub fn validate_email(input: &str) -> Result<String, IdentityError> {
    let trimmed = input.trim().to_ascii_lowercase();
    if trimmed.len() < 5 || trimmed.len() > 254 || trimmed.contains(char::is_whitespace) {
        return Err(IdentityError::InvalidEmail);
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return Err(IdentityError::InvalidEmail);
    };
    if local.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || domain.contains("..")
    {
        return Err(IdentityError::InvalidEmail);
    }
    Ok(trimmed)
}

/// Masks an email address for safe UI display (e.g. `murat@example.com` -> `m***t@example.com`).
pub fn mask_email(email: &str) -> String {
    let Some((local, domain)) = email.split_once('@') else {
        return "***".to_string();
    };
    let chars: Vec<char> = local.chars().collect();
    if chars.len() <= 2 {
        format!("{}***@{domain}", chars.first().copied().unwrap_or('*'))
    } else {
        format!("{}***{}@{domain}", chars[0], chars[chars.len() - 1])
    }
}

/// Generates a cryptographically random 6-digit numeric OTP code (`000000..=999999`).
pub fn generate_otp_6() -> Result<String, IdentityError> {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).map_err(|e| IdentityError::RandomFailure(e.to_string()))?;
    let val = u32::from_le_bytes(bytes) % 1_000_000;
    Ok(format!("{val:06}"))
}

/// Computes a human-friendly 6-char uppercase fingerprint (`XXX-XXX`) from a 32-byte public key.
pub fn safety_fingerprint_from_pubkey(pubkey_bytes: &[u8]) -> String {
    let hash = blake3::hash(pubkey_bytes);
    let hex_str = hex::encode_upper(&hash.as_bytes()[..3]);
    format!("{}-{}", &hex_str[0..3], &hex_str[3..6])
}

/// Persistent device identity stored locally in the data directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceIdentity {
    pub device_id: DeviceId,
    pub alias: Option<DeviceAlias>,
    pub secret_key_hex: String,
    pub endpoint_id: String,
    pub hostname: String,
}

impl DeviceIdentity {
    pub fn safety_fingerprint(&self) -> String {
        let bytes = hex::decode(&self.endpoint_id).unwrap_or_default();
        safety_fingerprint_from_pubkey(&bytes)
    }

    pub fn secret_key_bytes(&self) -> Result<[u8; 32], IdentityError> {
        let raw = hex::decode(&self.secret_key_hex)
            .map_err(|_| IdentityError::InvalidTarget("secret_key_hex".into()))?;
        let arr: [u8; 32] = raw
            .try_into()
            .map_err(|_| IdentityError::InvalidTarget("secret_key_len".into()))?;
        Ok(arr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_generation_and_formatting() {
        let id = DeviceId::generate_random().unwrap();
        assert_eq!(id.as_str().len(), 16);
        assert!(!id.as_str().starts_with('0'));
        let formatted = id.formatted();
        assert_eq!(formatted.len(), 19);
        assert_eq!(DeviceId::parse(&formatted).unwrap(), id);
        assert_eq!(
            DeviceId::parse(&formatted.replace(' ', "-")).unwrap(),
            id
        );
        assert!(DeviceId::parse("0123456789012345").is_err());
        assert!(DeviceId::parse("1234").is_err());
    }

    #[test]
    fn alias_normalization() {
        assert_eq!(
            DeviceAlias::normalize("Murat").unwrap().as_str(),
            "murat@myldesk"
        );
        assert_eq!(
            DeviceAlias::normalize("  ofis_pc-1@MYLDESK ").unwrap().as_str(),
            "ofis_pc-1@myldesk"
        );
        assert!(DeviceAlias::normalize("ab").is_err());
        assert!(DeviceAlias::normalize("murat@other.com").is_err());
        assert!(DeviceAlias::normalize(".murat").is_err());
        assert!(DeviceAlias::normalize("murat!").is_err());
    }

    #[test]
    fn connect_target_parsing() {
        assert!(matches!(
            ConnectTarget::parse("4829 1037 5920 8412").unwrap(),
            ConnectTarget::DeviceId(_)
        ));
        assert!(matches!(
            ConnectTarget::parse("murat@myldesk").unwrap(),
            ConnectTarget::Alias(a) if a.as_str() == "murat@myldesk"
        ));
        assert!(matches!(
            ConnectTarget::parse("murat").unwrap(),
            ConnectTarget::Alias(a) if a.as_str() == "murat@myldesk"
        ));
        assert!(matches!(
            ConnectTarget::parse("192.168.1.10:47822").unwrap(),
            ConnectTarget::DirectAddr(_)
        ));
        let eid = "a".repeat(64);
        assert!(matches!(
            ConnectTarget::parse(&eid).unwrap(),
            ConnectTarget::EndpointId(_)
        ));
    }

    #[test]
    fn fingerprint_format() {
        let fp = safety_fingerprint_from_pubkey(&[1u8; 32]);
        assert_eq!(fp.len(), 7);
        assert_eq!(fp.as_bytes()[3], b'-');
    }

    #[test]
    fn recovery_key_generation_and_normalization() {
        let k1 = generate_recovery_key_64().unwrap();
        let k2 = generate_recovery_key_64().unwrap();
        assert_eq!(k1.len(), 64);
        assert_eq!(k2.len(), 64);
        assert_ne!(k1, k2);
        let formatted = format_recovery_key(&k1);
        assert_eq!(normalize_recovery_key(&formatted), k1);
        assert_eq!(formatted.split('-').count(), 4);
    }

    #[test]
    fn email_validation_mask_and_otp() {
        assert_eq!(
            validate_email("  Murat@Example.COM ").unwrap(),
            "murat@example.com"
        );
        assert!(validate_email("not-an-email").is_err());
        assert!(validate_email("a@b").is_err());
        assert!(validate_email("a@b..com").is_err());
        assert_eq!(mask_email("murat@example.com"), "m***t@example.com");
        assert_eq!(mask_email("ab@example.com"), "a***@example.com");
        let otp = generate_otp_6().unwrap();
        assert_eq!(otp.len(), 6);
        assert!(otp.bytes().all(|b| b.is_ascii_digit()));
    }
}

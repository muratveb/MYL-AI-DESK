use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit},
};
use argon2::{Algorithm, Argon2, Params, Version};
use desk_core::VaultData;
use thiserror::Error;
use zeroize::Zeroizing;

pub const VAULT_MAGIC: &[u8; 8] = b"MYLDESK1";
pub const SALT_LEN: usize = 16;
pub const NONCE_LEN: usize = 12;
pub const HEADER_LEN: usize = 8 + 1 + SALT_LEN + NONCE_LEN;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultMode {
    /// Encrypted using a local device-specific keyfile (zero-friction default).
    DeviceKey = 0,
    /// Encrypted using the user's Argon2id master password.
    MasterPassword = 1,
}

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("Kasa dosyası bozuk veya tanınmayan biçimde.")]
    InvalidFormat,
    #[error("Kasa şifresi yanlış veya dosya değiştirilmiş.")]
    DecryptionFailed,
    #[error("Kasa verisi serileştirilemedi: {0}")]
    Serialization(String),
    #[error("Kriptografi hatası: {0}")]
    Crypto(String),
}

fn derive_key(secret: &[u8], salt: &[u8; SALT_LEN]) -> Result<Zeroizing<[u8; 32]>, VaultError> {
    // Balanced Argon2id parameters (fast enough for desktop UX, strong against GPU brute-force).
    let params = Params::new(19 * 1024, 2, 1, Some(32))
        .map_err(|e| VaultError::Crypto(e.to_string()))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new([0u8; 32]);
    argon2
        .hash_password_into(secret, salt, key.as_mut())
        .map_err(|e| VaultError::Crypto(e.to_string()))?;
    Ok(key)
}

pub fn inspect_vault_mode(bytes: &[u8]) -> Result<VaultMode, VaultError> {
    if bytes.len() < HEADER_LEN || &bytes[0..8] != VAULT_MAGIC {
        return Err(VaultError::InvalidFormat);
    }
    match bytes[8] {
        0 => Ok(VaultMode::DeviceKey),
        1 => Ok(VaultMode::MasterPassword),
        _ => Err(VaultError::InvalidFormat),
    }
}

pub fn encrypt_vault(
    data: &VaultData,
    secret: &[u8],
    mode: VaultMode,
) -> Result<Vec<u8>, VaultError> {
    let plaintext =
        Zeroizing::new(serde_json::to_vec(data).map_err(|e| VaultError::Serialization(e.to_string()))?);

    let mut salt = [0u8; SALT_LEN];
    let mut nonce_bytes = [0u8; NONCE_LEN];
    getrandom::fill(&mut salt).map_err(|e| VaultError::Crypto(e.to_string()))?;
    getrandom::fill(&mut nonce_bytes).map_err(|e| VaultError::Crypto(e.to_string()))?;

    let key = derive_key(secret, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(key.as_ref())
        .map_err(|e| VaultError::Crypto(e.to_string()))?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext.as_ref())
        .map_err(|e| VaultError::Crypto(e.to_string()))?;

    let mut out = Vec::with_capacity(HEADER_LEN + ciphertext.len());
    out.extend_from_slice(VAULT_MAGIC);
    out.push(mode as u8);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

pub fn decrypt_vault(bytes: &[u8], secret: &[u8]) -> Result<(VaultMode, VaultData), VaultError> {
    let mode = inspect_vault_mode(bytes)?;
    let salt: [u8; SALT_LEN] = bytes[9..9 + SALT_LEN]
        .try_into()
        .map_err(|_| VaultError::InvalidFormat)?;
    let nonce_bytes = &bytes[9 + SALT_LEN..HEADER_LEN];
    let ciphertext = &bytes[HEADER_LEN..];

    let key = derive_key(secret, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(key.as_ref())
        .map_err(|e| VaultError::Crypto(e.to_string()))?;
    let nonce = Nonce::from_slice(nonce_bytes);
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(nonce, ciphertext)
            .map_err(|_| VaultError::DecryptionFailed)?,
    );

    let data: VaultData = serde_json::from_slice(plaintext.as_ref())
        .map_err(|e| VaultError::Serialization(e.to_string()))?;
    Ok((mode, data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use desk_core::SavedDevice;

    #[test]
    fn vault_roundtrip_and_tamper_detection() {
        let mut data = VaultData::default();
        data.devices.push(SavedDevice {
            id: "dev-1".into(),
            folder_id: data.folders.first().map(|f| f.id.clone()),
            name: "Ofis Bilgisayarım".into(),
            target: "murat@myldesk".into(),
            tags: vec!["ofis".into()],
            notes: "Ana workstation".into(),
            saved_password: Some("gizli-parola".into()),
            preferred_quality: desk_core::QualityPreset::Balanced,
            last_connected_ms: None,
            favorite: true,
        });

        let blob = encrypt_vault(&data, b"master-pass-123", VaultMode::MasterPassword).unwrap();
        assert_eq!(inspect_vault_mode(&blob).unwrap(), VaultMode::MasterPassword);

        let (mode, decrypted) = decrypt_vault(&blob, b"master-pass-123").unwrap();
        assert_eq!(mode, VaultMode::MasterPassword);
        assert_eq!(decrypted.devices.len(), 1);
        assert_eq!(decrypted.devices[0].name, "Ofis Bilgisayarım");
        assert_eq!(
            decrypted.devices[0].saved_password.as_deref(),
            Some("gizli-parola")
        );

        // Wrong password must fail
        assert!(matches!(
            decrypt_vault(&blob, b"wrong-pass"),
            Err(VaultError::DecryptionFailed)
        ));

        // Tampered ciphertext must fail
        let mut tampered = blob.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xFF;
        assert!(matches!(
            decrypt_vault(&tampered, b"master-pass-123"),
            Err(VaultError::DecryptionFailed)
        ));
    }
}

use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use crate::vault::VaultError;

/// Hashes an unattended access password using Argon2id into a PHC string.
pub fn hash_unattended_password(password: &str) -> Result<String, VaultError> {
    let mut salt_bytes = [0u8; 16];
    getrandom::fill(&mut salt_bytes).map_err(|e| VaultError::Crypto(e.to_string()))?;
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|e| VaultError::Crypto(e.to_string()))?;
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| VaultError::Crypto(e.to_string()))?;
    Ok(hash.to_string())
}

/// Verifies an unattended access password against an Argon2id PHC string.
pub fn verify_unattended_password(password: &str, phc_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unattended_password_hash_and_verify() {
        let hash = hash_unattended_password("SüperGüçlü!42").unwrap();
        assert!(verify_unattended_password("SüperGüçlü!42", &hash));
        assert!(!verify_unattended_password("yanlış", &hash));
        assert!(!verify_unattended_password("SüperGüçlü!42", "not-a-hash"));
    }
}

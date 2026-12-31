pub mod password;
pub mod vault;

pub use password::{hash_unattended_password, verify_unattended_password};
pub use vault::{
    VaultError, VaultMode, decrypt_vault, encrypt_vault, inspect_vault_mode,
};

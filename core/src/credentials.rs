//! Secure token storage.
//!
//! Only the refresh token is persisted; MSA and Minecraft tokens stay in memory.

use thiserror::Error;

pub const SERVICE: &str = "CationLauncher";
pub const ACCOUNT: &str = "msa-refresh-token";

#[derive(Debug, Error)]
pub enum CredentialError {
    #[error("keyring error: {0}")]
    Keyring(#[from] keyring::Error),
}

/// Reads the stored refresh token, or `None` when absent.
pub fn load_refresh_token() -> Result<Option<String>, CredentialError> {
    let entry = keyring::Entry::new(SERVICE, ACCOUNT)?;
    match entry.get_password() {
        Ok(value) => Ok(Some(value)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

/// Stores the refresh token.
pub fn save_refresh_token(token: &str) -> Result<(), CredentialError> {
    let entry = keyring::Entry::new(SERVICE, ACCOUNT)?;
    entry.set_password(token)?;
    Ok(())
}

/// Deletes the stored credential on logout.
pub fn delete_refresh_token() -> Result<(), CredentialError> {
    let entry = keyring::Entry::new(SERVICE, ACCOUNT)?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

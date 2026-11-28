//! Application configuration.
//!
//! Credentials are baked in at build time from `CATION_*` environment variables so
//! release binaries work out of the box; environment variables at runtime override
//! them for development.

/// Environment variable names.
pub const ENV_MICROSOFT_CLIENT_ID: &str = "CATION_MICROSOFT_CLIENT_ID";
pub const ENV_CURSEFORGE_API_KEY: &str = "CATION_CURSEFORGE_API_KEY";

/// Azure application client id captured at build time; empty when not provided.
const BUILD_MICROSOFT_CLIENT_ID: &str = match option_env!("CATION_MICROSOFT_CLIENT_ID") {
    Some(value) => value,
    None => "",
};
/// CurseForge API key captured at build time; empty when not provided.
const BUILD_CURSEFORGE_API_KEY: &str = match option_env!("CATION_CURSEFORGE_API_KEY") {
    Some(value) => value,
    None => "",
};

/// CurseForge game id for Minecraft.
pub const CURSEFORGE_GAME_ID: u32 = 432;

/// Launcher name and version used in launch arguments.
pub const LAUNCHER_NAME: &str = "Cation";
pub const LAUNCHER_VERSION: &str = "1.0";

#[derive(Debug, Clone)]
pub struct AppConfig {
    /// Azure application client id. Microsoft login is unavailable when empty.
    pub microsoft_client_id: String,
    /// CurseForge `x-api-key`. CurseForge features are unavailable when empty.
    pub curseforge_api_key: String,
    /// Override for the default .minecraft path.
    pub minecraft_path: Option<std::path::PathBuf>,
    /// Maximum JVM heap size in MB.
    pub max_memory_mb: u32,
}

impl AppConfig {
    /// Build-time values overridden by environment variables.
    pub fn load() -> Self {
        let mut config = Self::default();
        if let Some(value) = non_empty_env(ENV_MICROSOFT_CLIENT_ID) {
            config.microsoft_client_id = value;
        }
        if let Some(value) = non_empty_env(ENV_CURSEFORGE_API_KEY) {
            config.curseforge_api_key = value;
        }
        config
    }

    pub fn has_microsoft_client_id(&self) -> bool {
        !self.microsoft_client_id.trim().is_empty()
    }

    pub fn has_curseforge_api_key(&self) -> bool {
        !self.curseforge_api_key.trim().is_empty()
    }
}

/// Reads an environment variable, treating an empty value as unset.
fn non_empty_env(name: &str) -> Option<String> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => Some(value),
        _ => None,
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            microsoft_client_id: BUILD_MICROSOFT_CLIENT_ID.to_owned(),
            curseforge_api_key: BUILD_CURSEFORGE_API_KEY.to_owned(),
            minecraft_path: None,
            max_memory_mb: 2048,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_use_two_gigabytes_of_heap() {
        assert_eq!(AppConfig::default().max_memory_mb, 2048);
    }

    #[test]
    fn missing_variable_yields_none() {
        assert!(non_empty_env("CATION_TEST_VARIABLE_THAT_IS_NOT_SET").is_none());
    }

    #[test]
    fn default_minecraft_path_is_derived() {
        assert!(AppConfig::default().minecraft_path.is_none());
    }
}

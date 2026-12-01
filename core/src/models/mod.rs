//! Serde data models for external APIs.
//!
//! Naming conventions:
//! - Mojang / CurseForge → `camelCase`
//! - Minecraft Services → `snake_case` (`identityToken` overridden)
//! - Xbox Live → `PascalCase` (`xui` / `uhs` overridden)

pub mod curseforge;
pub mod java_runtime;
pub mod minecraft;

use serde::{Deserialize, Serialize};

/// Authenticated Minecraft profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinecraftProfile {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing)]
    pub access_token: String,
}

/// Account type.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UserType {
    #[default]
    Msa,
    Legacy,
}

impl UserType {
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::Msa => "msa",
            Self::Legacy => "legacy",
        }
    }

    pub fn display(self) -> &'static str {
        match self {
            Self::Msa => "Microsoft",
            Self::Legacy => "Offline",
        }
    }
}

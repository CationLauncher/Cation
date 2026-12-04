//! Java runtime sources the download page installs from.
//!
//! The page only sees an [`Offer`], so adding a publisher means adding one
//! module here.

mod mojang;
mod zulu;

use std::path::Path;

use crate::launcher::HostInfo;
use crate::net::Result;
use crate::net::jobs::OnProgress;

pub use mojang::MojangProvider;
pub use zulu::ZuluProvider;

/// One downloadable build, whichever provider published it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// Install identity, e.g. `java-runtime-delta` or `zulu-21`.
    pub id: String,
    pub major: u32,
    /// Runtime version, e.g. `21.0.13.1+2`.
    pub version: String,
    pub size: u64,
    /// Whether the build matches this machine's architecture.
    pub native: bool,
    pub installed: bool,
    /// Provider handle the install resolves into a download.
    pub reference: String,
}

/// What a provider offers this machine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OfferList {
    /// Offers, newest major first.
    pub offers: Vec<Offer>,
    /// Whether the listing itself failed.
    pub failed: bool,
}

impl OfferList {
    pub fn is_unavailable(&self) -> bool {
        self.offers.is_empty() && self.failed
    }
}

/// A source of installable runtimes.
pub trait Provider: Send + Sync {
    /// Identifier stored in the picker, e.g. `mojang`.
    fn id(&self) -> &'static str;

    /// Name shown in the picker, e.g. `Mojang`.
    fn name(&self) -> &'static str;

    /// Lists what this provider publishes for `host`.
    fn available<'a>(
        &'a self,
        clients: &'a crate::net::client::Clients,
        game_dir: &'a Path,
        host: &'a HostInfo,
    ) -> BoxFuture<'a, OfferList>;

    /// Installs one offer, reporting bytes as they land.
    ///
    /// `host` is the same one the listing ran for, so a build is unpacked for
    /// the platform it was offered for.
    fn install<'a>(
        &'a self,
        clients: &'a crate::net::client::Clients,
        game_dir: &'a Path,
        offer: &'a Offer,
        host: &'a HostInfo,
        on_progress: Option<OnProgress>,
    ) -> BoxFuture<'a, Result<Installed>>;
}

/// What an install did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Installed {
    /// Files this install fetched. A build that is unpacked from one archive
    /// reports what came out of it, since nothing is reused.
    pub files: usize,
    /// Bytes fetched.
    pub bytes: u64,
}

/// A boxed future, so [`Provider`] stays object safe.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Every provider the download page offers, in display order.
pub fn all() -> Vec<Box<dyn Provider>> {
    vec![Box::new(MojangProvider), Box::new(ZuluProvider)]
}

/// Looks a provider up by its picker id.
pub fn find(id: &str) -> Option<Box<dyn Provider>> {
    all().into_iter().find(|provider| provider.id() == id)
}

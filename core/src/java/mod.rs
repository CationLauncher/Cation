//! Java runtime discovery and installation.
//!
//! `finder` and `managed` find runtimes already on this machine, `provider`
//! lists what the download page can install, and `archive` unpacks one.

pub(crate) mod archive;
pub mod finder;
pub(crate) mod fs;
pub(crate) mod install;
pub mod managed;
pub mod manager;
pub mod provider;
pub mod version;

pub use finder::{JavaFinder, find_java_paths};
pub use managed::{ManagedRuntime, runtime_root};
pub use manager::{
    JAVA_EXECUTABLE, JavaError, JavaInstallation, JavaScan, java_list, java_list_blocking,
    parse_properties,
};
pub use version::{JavaArch, JavaVendor, JavaVersion, Version, major_of};

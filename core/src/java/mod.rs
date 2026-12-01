//! Java runtime discovery.

pub mod finder;
pub mod install;
pub mod manager;
pub mod version;

pub use finder::{JavaFinder, find_java_paths};
pub use install::{JavaInstallError, JavaOutcome, install, install_component};
pub use manager::{JavaError, java_list, java_list_blocking, parse_properties};
pub use version::{JavaArch, JavaVendor, JavaVersion, Version};

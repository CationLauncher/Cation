//! Java runtime discovery.

pub mod catalog;
pub mod finder;
pub mod install;
pub mod managed;
pub mod manager;
pub mod version;

pub use catalog::{JavaCatalog, JavaComponent, available, major_of};
pub use finder::{JavaFinder, find_java_paths};
pub use install::{
    JavaInstallError, JavaOutcome, install, install_component, install_with_progress,
};
pub use managed::{ManagedRuntime, runtime_root};
pub use manager::{
    JAVA_EXECUTABLE, JavaError, JavaInstallation, JavaScan, java_list, java_list_blocking,
    parse_properties,
};
pub use version::{JavaArch, JavaVendor, JavaVersion, Version};

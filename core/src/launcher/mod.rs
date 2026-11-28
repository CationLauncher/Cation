//! Game instance discovery, launch arguments, classpath, and JVM startup.
//!
//! This domain layer does not depend on GPUI.

pub mod game;
pub mod instance;

pub use game::{
    HostInfo, LaunchError, LaunchRequest, build_arguments, generate_classpath, launch,
    launch_variables, match_rules, prepare_natives, read_client, replace_variables,
    split_command_line,
};
pub use instance::{discover_instances, minecraft_path};

//! Game instance discovery, launch arguments, classpath, and JVM startup.
//!
//! This domain layer does not depend on GPUI.

pub mod game;
pub mod install;
pub mod instance;
pub mod instance_ops;

pub use game::{
    HostInfo, LaunchError, LaunchRequest, build_arguments, generate_classpath, launch,
    launch_variables, match_rules, prepare_natives, read_client, replace_variables,
    split_command_line,
};
pub use install::{InstallError, InstallOutcome, InstallProgress, InstallStage, install_remote};
pub use instance::{
    InstanceHealth, InstanceInfo, discover_instances, ensure_work_dirs, instance_size,
    is_installed, list_instances, minecraft_path,
};
pub use instance_ops::{
    DeleteError, DeleteTarget, RenameError, RenameOutcome, delete_instance, rename_instance,
    validate_name,
};

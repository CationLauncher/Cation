//! State shared by the launch and download views.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::*;
use smol::process::Child;

/// Async load state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LoadState {
    #[default]
    Idle,
    Loading,
    Loaded,
    Failed(String),
}

/// Launched game processes, keyed by instance directory.
#[derive(Clone, Default)]
pub struct RunRegistry(Arc<Mutex<HashMap<PathBuf, Child>>>);

impl Global for RunRegistry {}

impl RunRegistry {
    pub fn register(&self, instance: PathBuf, child: Child) {
        self.lock().insert(instance, child);
    }

    pub fn is_running(&self, instance: &PathBuf) -> bool {
        let mut running = self.lock();
        running.retain(|_, child| child.try_status().ok().flatten().is_none());
        running.contains_key(instance)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, Child>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Select item with a display label separate from its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectItem {
    pub value: String,
    pub display: String,
}

impl SelectItem {
    pub fn new(value: impl Into<String>, display: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            display: display.into(),
        }
    }
}

impl SearchableListItem for SelectItem {
    type Value = String;

    fn title(&self) -> SharedString {
        self.display.clone().into()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

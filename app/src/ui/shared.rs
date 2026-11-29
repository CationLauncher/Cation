//! State shared by the launch and download views.

use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::*;

/// Async load state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LoadState {
    #[default]
    Idle,
    Loading,
    Loaded,
    Failed(String),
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

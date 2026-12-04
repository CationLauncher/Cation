//! Instances tab: lists every installed instance and manages rename / delete.

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariant};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::list::{List, ListDelegate, ListItem, ListState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use cation_core::launcher::{
    DeleteTarget, InstanceHealth, InstanceInfo, delete_instance, list_instances, rename_instance,
    validate_name,
};

use super::shared::{LoadState, RunRegistry, SelectItem, tag, working};
use super::version::kind_of;

pub struct InstancesView {
    game_dir: PathBuf,
    list: Entity<ListState<InstanceList>>,
    load: LoadState,
    /// The row operation in flight, named for the status line.
    operation: Option<Operation>,
    rename_input: Entity<InputState>,
    delete_target: Entity<SelectState<Vec<SelectItem>>>,
    task: Task<()>,
}

#[derive(Debug, Clone)]
enum Operation {
    Rename { name: String },
    Delete { name: String },
}

impl Operation {
    fn label(&self) -> String {
        match self {
            Self::Rename { name } => format!("Renaming {name}..."),
            Self::Delete { name } => format!("Deleting {name}..."),
        }
    }
}

/// The line beside the buttons: work in flight, or what is wrong with a row.
#[derive(Debug, Clone)]
enum Status {
    /// Work is running.
    Busy(String),
    /// Why the selected instance cannot be launched.
    Warn(String),
}

impl Status {
    fn into_element(self, cx: &App) -> AnyElement {
        match self {
            Self::Busy(text) => working(text, cx).into_any_element(),
            // A long name must not push the buttons aside.
            Self::Warn(text) => Label::new(text)
                .text_xs()
                .truncate()
                .text_color(cx.theme().warning)
                .into_any_element(),
        }
    }
}

struct InstanceList {
    all: Vec<InstanceInfo>,
    visible: Vec<InstanceInfo>,
    selected: Option<usize>,
    query: String,
    /// Whether the list is being read, as opposed to a row operation.
    loading: bool,
}

/// Whether a row answers to a search: its name, or the kind it is tagged with.
///
/// The query is compared as given: both are lowered here, so callers owe it
/// nothing.
fn matches(row: &InstanceInfo, query: &str) -> bool {
    let query = query.to_lowercase();
    row.name.to_lowercase().contains(&query)
        || kind_of(&row.name, &row.kind, row.released.as_ref())
            .is_some_and(|kind| kind.label().to_lowercase().contains(&query))
}

/// Why an instance cannot be launched, in the words of the status line.
fn problem(row: &InstanceInfo) -> Option<String> {
    match row.health {
        InstanceHealth::Ok => None,
        InstanceHealth::MissingFiles => Some(missing_files(row)),
        InstanceHealth::Unreadable => Some(format!(
            "Cannot read {}.json as a version document",
            row.name
        )),
    }
}

/// The files an incomplete instance is missing, by name.
fn missing_files(row: &InstanceInfo) -> String {
    let json = format!("{}.json", row.name);
    let jar = format!("{}.jar", row.name);
    match (row.has_json, row.has_jar) {
        (false, false) => format!("Missing {json} and {jar}"),
        (false, true) => format!("Missing {json}"),
        (true, false) => format!("Missing {jar}"),
        (true, true) => {
            // An incomplete instance always misses one of the two files.
            debug_assert!(false, "a complete instance is not MissingFiles");
            "Missing files".to_owned()
        }
    }
}

impl InstanceList {
    fn new() -> Self {
        Self {
            all: Vec::new(),
            visible: Vec::new(),
            selected: None,
            query: String::new(),
            loading: false,
        }
    }

    fn set_rows(&mut self, rows: Vec<InstanceInfo>) {
        self.all = rows;
        self.loading = false;
        self.apply();
    }

    fn apply(&mut self) {
        let previous = self.selected_row().map(|row| row.name.clone());
        let query = self.query.clone();
        self.visible = self
            .all
            .iter()
            .filter(|row| query.is_empty() || matches(row, &query))
            .cloned()
            .collect();
        self.selected = previous
            .and_then(|name| self.visible.iter().position(|row| row.name == name))
            .or((!self.visible.is_empty()).then_some(0));
    }

    fn selected_row(&self) -> Option<&InstanceInfo> {
        self.selected.and_then(|ix| self.visible.get(ix))
    }
}

impl ListDelegate for InstanceList {
    type Item = ListItem;

    fn perform_search(
        &mut self,
        query: &str,
        _window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        query.trim().clone_into(&mut self.query);
        self.apply();
        cx.notify();
        Task::ready(())
    }

    fn items_count(&self, _section: usize, _cx: &App) -> usize {
        self.visible.len()
    }

    fn loading(&self, _cx: &App) -> bool {
        self.loading
    }

    fn set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        _window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        self.selected = ix.map(|ix| ix.row);
        cx.notify();
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let row = self.visible.get(ix.row)?.clone();
        let selected = self.selected == Some(ix.row);
        let problem = problem(&row);
        // The date is what the list is ordered by, so a row shows it.
        let released = row
            .released
            .map(|released| released.strftime("%Y-%m-%d").to_string());
        let warning = cx.theme().warning;
        Some(
            ListItem::new(row.name.clone())
                .selected(selected)
                // An icon is not text, so the row says what is wrong in words
                // for assistive technology.
                .accessibility_label(match &problem {
                    Some(problem) => format!("{}, {problem}", row.name),
                    None => row.name.clone(),
                })
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .gap_2()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    Label::new(row.name.clone())
                                        .font_medium()
                                        .truncate()
                                        .min_w_0(),
                                )
                                .when(problem.is_some(), |this| {
                                    this.child(
                                        Icon::new(IconName::TriangleAlert)
                                            .xsmall()
                                            .flex_shrink_0()
                                            .text_color(warning),
                                    )
                                }),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .gap_2()
                                .when_some(
                                    kind_of(&row.name, &row.kind, row.released.as_ref()),
                                    |this, kind| this.child(tag(kind.label(), kind.color(), cx)),
                                )
                                .when_some(released, |this, released| {
                                    this.child(
                                        Label::new(released)
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground),
                                    )
                                }),
                        ),
                ),
        )
    }

    fn render_empty(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        h_flex()
            .size_full()
            .justify_center()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(Label::new("No instances found"))
    }
}

impl InstancesView {
    pub fn new(game_dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| ListState::new(InstanceList::new(), window, cx).searchable(true));
        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("Instance name"));
        let delete_target = cx.new(|cx| {
            SelectState::new(
                vec![
                    SelectItem::new("trash", "Move to Recycle Bin"),
                    SelectItem::new("permanent", "Delete permanently"),
                ],
                Some(IndexPath::default()),
                window,
                cx,
            )
        });
        let mut view = Self {
            game_dir,
            list,
            load: LoadState::Idle,
            operation: None,
            rename_input,
            delete_target,
            task: Task::ready(()),
        };
        view.reload(window, cx);
        view
    }

    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.load = LoadState::Loading;
        self.list.update(cx, |state, cx| {
            state.delegate_mut().loading = true;
            cx.notify();
        });
        cx.notify();
        let game_dir = self.game_dir.clone();
        self.task = cx.spawn_in(window, async move |this, cx| {
            let rows = cx
                .background_spawn(async move { list_instances(&game_dir) })
                .await;
            let _ = cx.update(|window, app| {
                let _ = this.update(app, |this, cx| this.set_rows(rows, window, cx));
            });
        });
    }

    fn set_rows(&mut self, rows: Vec<InstanceInfo>, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |state, cx| {
            state.delegate_mut().set_rows(rows);
            let selected = state.delegate().selected.map(IndexPath::new);
            state.set_selected_index(selected, window, cx);
        });
        self.load = LoadState::Loaded;
        cx.notify();
    }

    fn selected(&self, cx: &App) -> Option<InstanceInfo> {
        self.list.read(cx).delegate().selected_row().cloned()
    }

    fn busy(&self) -> bool {
        self.operation.is_some()
    }

    fn running(&self, cx: &App, name: &str) -> bool {
        cx.global::<RunRegistry>()
            .is_running(&self.game_dir.join("versions").join(name))
    }

    fn notify(window: &mut Window, cx: &mut App, message: impl Into<SharedString>, error: bool) {
        let note = if error {
            Notification::error(message)
        } else {
            Notification::success(message)
        };
        window.push_notification(note, cx);
    }

    fn open_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected(cx) else {
            return;
        };
        if self.busy() {
            return;
        }
        if self.running(cx, &row.name) {
            InstancesView::notify(window, cx, "This instance is running", true);
            return;
        }
        let input = self.rename_input.clone();
        input.update(cx, |state, cx| {
            state.set_value(row.name.clone(), window, cx);
        });
        let entity = cx.entity();
        let game_dir = self.game_dir.clone();
        let from = row.name.clone();
        let ok_input = input.clone();
        let content_input = input.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let ok_input = ok_input.clone();
            let entity = entity.clone();
            let game_dir = game_dir.clone();
            let from = from.clone();
            alert
                .confirm()
                .ok_text("Rename")
                .on_ok(move |_, window, app| {
                    let name = ok_input.read(app).value().trim().to_string();
                    if let Err(err) = validate_name(&game_dir, &from, &name) {
                        InstancesView::notify(window, app, err.to_string(), true);
                        return false;
                    }
                    if name == from {
                        return true;
                    }
                    entity.update(app, |view, cx| {
                        view.start_rename(game_dir.clone(), from.clone(), name, window, cx);
                    });
                    true
                })
                .content({
                    let input = content_input.clone();
                    move |content, _, _| {
                        content
                            .child(Label::new("Rename instance").font_semibold())
                            .child(Input::new(&input))
                    }
                })
        });
    }

    fn start_rename(
        &mut self,
        game_dir: PathBuf,
        from: String,
        to: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The row still carries the old name, so the status names that.
        self.operation = Some(Operation::Rename { name: from.clone() });
        cx.notify();
        let label = to.clone();
        self.task = cx.spawn_in(window, async move |this, cx| {
            let result: Result<Vec<InstanceInfo>, String> = cx
                .background_spawn(async move {
                    rename_instance(&game_dir, &from, &to).map_err(|err| err.to_string())?;
                    Ok(list_instances(&game_dir))
                })
                .await;
            let _ = cx.update(|window, app| {
                let _ = this.update(app, |this, cx| {
                    this.operation = None;
                    if let Ok(rows) = &result {
                        this.set_rows(rows.clone(), window, cx);
                    }
                });
                match result {
                    Ok(_) => {
                        InstancesView::notify(window, app, format!("Renamed to {label}"), false);
                    }
                    Err(err) => InstancesView::notify(window, app, err, true),
                }
            });
        });
    }

    fn open_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected(cx) else {
            return;
        };
        if self.busy() {
            return;
        }
        if self.running(cx, &row.name) {
            InstancesView::notify(window, cx, "This instance is running", true);
            return;
        }
        let target = self.delete_target.clone();
        let entity = cx.entity();
        let game_dir = self.game_dir.clone();
        let name = row.name.clone();
        let ok_target = target.clone();
        let content_target = target.clone();
        let content_name = name.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let ok_target = ok_target.clone();
            let entity = entity.clone();
            let game_dir = game_dir.clone();
            let name = name.clone();
            alert
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, app| {
                    let delete_target =
                        match ok_target.read(app).selected_value().map(String::as_str) {
                            Some("permanent") => DeleteTarget::Permanent,
                            _ => DeleteTarget::RecycleBin,
                        };
                    entity.update(app, |view, cx| {
                        view.start_delete(
                            game_dir.clone(),
                            name.clone(),
                            delete_target,
                            window,
                            cx,
                        );
                    });
                    true
                })
                .content({
                    let target = content_target.clone();
                    let name = content_name.clone();
                    move |content, _, _| {
                        content
                            .child(Label::new(format!("Delete instance {name}?")).font_semibold())
                            .child(Label::new(
                                "Saves and mods in this instance are deleted too.",
                            ))
                            .child(Select::new(&target))
                    }
                })
        });
    }

    fn start_delete(
        &mut self,
        game_dir: PathBuf,
        name: String,
        target: DeleteTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.operation = Some(Operation::Delete { name: name.clone() });
        cx.notify();
        let label = name.clone();
        self.task = cx.spawn_in(window, async move |this, cx| {
            let result: Result<Vec<InstanceInfo>, String> = cx
                .background_spawn(async move {
                    delete_instance(&game_dir, &name, target).map_err(|err| err.to_string())?;
                    Ok(list_instances(&game_dir))
                })
                .await;
            let _ = cx.update(|window, app| {
                let _ = this.update(app, |this, cx| {
                    this.operation = None;
                    if let Ok(rows) = &result {
                        this.set_rows(rows.clone(), window, cx);
                    }
                });
                match result {
                    Ok(_) => InstancesView::notify(window, app, format!("Deleted {label}"), false),
                    Err(err) => InstancesView::notify(window, app, err, true),
                }
            });
        });
    }
}

impl Render for InstancesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected(cx);
        let has_selection = selected.is_some();
        // A row operation outranks a list read, and both outrank a remark about
        // the selection: the first two are work, the last is a fact.
        let status = match &self.operation {
            Some(operation) => Some(Status::Busy(operation.label())),
            None => match &self.load {
                LoadState::Loading => Some(Status::Busy("Loading instances...".to_owned())),
                // Reading has no failure of its own: a versions directory it
                // cannot open is an empty list, so only the selection has
                // anything left to report.
                _ => selected.as_ref().and_then(problem).map(Status::Warn),
            },
        };
        let renaming = matches!(self.operation, Some(Operation::Rename { .. }));
        let deleting = matches!(self.operation, Some(Operation::Delete { .. }));
        let reading = matches!(self.load, LoadState::Loading);
        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius)
                    .child(List::new(&self.list).search_placeholder("Search instances")),
            )
            // The buttons set the row's height, so the status cannot resize the list.
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(match status {
                                Some(status) => status.into_element(cx),
                                None => div().into_any_element(),
                            }),
                    )
                    .child(
                        Button::new("open-folder")
                            .icon(IconName::FolderOpen)
                            .tooltip("Open the selected instance's folder")
                            // A rename or a delete is moving that very folder.
                            .disabled(self.busy() || !has_selection)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(row) = this.selected(cx) {
                                    cx.reveal_path(&row.path);
                                }
                            })),
                    )
                    .child(
                        // The bundled icon set has no pencil.
                        Button::new("rename")
                            .label("Rename")
                            .loading(renaming)
                            .disabled(deleting || !has_selection)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_rename(window, cx);
                            })),
                    )
                    .child(
                        Button::new("delete")
                            .icon(IconName::Delete)
                            .label("Delete")
                            .loading(deleting)
                            .disabled(renaming || !has_selection)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_delete(window, cx);
                            })),
                    )
                    .child(
                        Button::new("refresh")
                            .icon(IconName::RefreshCw)
                            .tooltip("Reload instances")
                            .loading(reading)
                            .disabled(self.busy())
                            .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    // `gpui::test` shadows the std attribute through the glob imports above.
    use std::path::PathBuf;

    use cation_core::launcher::{InstanceHealth, InstanceInfo};

    use super::{Operation, matches, problem};

    fn instance(name: &str, kind: &str, released: Option<&str>) -> InstanceInfo {
        InstanceInfo {
            path: PathBuf::from("/game/versions").join(name),
            name: name.to_owned(),
            health: InstanceHealth::Ok,
            has_json: true,
            has_jar: true,
            released: released.map(|date| date.parse().unwrap()),
            kind: kind.to_owned(),
        }
    }

    #[test]
    fn a_healthy_instance_has_nothing_to_report() {
        assert_eq!(problem(&instance("1.21", "release", None)), None);
    }

    #[test]
    fn a_broken_instance_names_what_is_missing_or_unreadable() {
        let mut no_jar = instance("1.21", "release", None);
        no_jar.health = InstanceHealth::MissingFiles;
        no_jar.has_jar = false;
        assert_eq!(problem(&no_jar), Some("Missing 1.21.jar".to_owned()));

        let mut neither = instance("1.21", "release", None);
        neither.health = InstanceHealth::MissingFiles;
        neither.has_json = false;
        neither.has_jar = false;
        assert_eq!(
            problem(&neither),
            Some("Missing 1.21.json and 1.21.jar".to_owned())
        );

        let mut unreadable = instance("1.21", "release", None);
        unreadable.health = InstanceHealth::Unreadable;
        assert_eq!(
            problem(&unreadable),
            Some("Cannot read 1.21.json as a version document".to_owned())
        );
    }

    #[test]
    fn a_row_is_found_by_its_name_or_its_tag() {
        let release = instance("1.21", "release", Some("2024-06-13T10:00:00Z"));
        assert!(matches(&release, "1.2"));
        assert!(matches(&release, "rele"), "what a row shows is searchable");
        assert!(
            matches(&release, "Rele"),
            "the query case is the query's own"
        );
        let custom = instance("custom", "", None);
        assert!(matches(&custom, "cust"));
        assert!(!matches(&custom, "rele"), "an untagged row has no kind");
    }

    #[test]
    fn an_operation_says_what_it_is_doing() {
        assert_eq!(
            Operation::Rename {
                name: "1.21".to_owned()
            }
            .label(),
            "Renaming 1.21..."
        );
        assert_eq!(
            Operation::Delete {
                name: "1.21".to_owned()
            }
            .label(),
            "Deleting 1.21..."
        );
    }
}

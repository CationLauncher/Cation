//! Java tab: every JVM on this machine, and removal of the managed ones.

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariant};
use gpui_kit::component::description_list::DescriptionList;
use gpui_kit::component::label::Label;
use gpui_kit::component::list::{List, ListDelegate, ListItem, ListState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use cation_core::java::{JavaArch, JavaInstallation, java_list, managed, runtime_root};

use super::shared::{JavaRevision, LoadState, format_size, tag, working};

/// Architecture as the JVM reports it.
///
/// `JavaArch` only names the architectures a Mojang runtime is published for,
/// so an unrecognised one keeps the raw string instead of reading "Unknown".
fn arch_label(row: &JavaInstallation) -> &str {
    match row.version.arch {
        JavaArch::Unknown => &row.version.arch_raw,
        known => known.display(),
    }
}

/// The runtime's own directory, the same one its `bin` sits in.
fn runtime_home(row: &JavaInstallation) -> Option<&std::path::Path> {
    row.java_bin().parent()
}

/// The licence Oracle puts on Java 8u211 and later, as a row value.
fn oracle_license(cx: &Context<JavaView>) -> AnyElement {
    Label::new(
        "Free to use in development and testing only. Production use needs a \
         commercial licence from Oracle.",
    )
    .text_xs()
    .text_color(cx.theme().warning)
    .into_any_element()
}

/// A failed detection shown in place of the list.
fn error_panel(err: &str, cx: &mut Context<JavaView>) -> AnyElement {
    v_flex()
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .gap_2()
        .child(
            Label::new("Cannot detect Java runtimes")
                .text_sm()
                .text_color(cx.theme().foreground),
        )
        .child(
            Label::new(err.to_owned())
                .text_xs()
                .text_color(cx.theme().muted_foreground),
        )
        .into_any_element()
}

/// Title line: the Java the runtime provides, its kind being a tag.
fn title(row: &JavaInstallation) -> &str {
    &row.version.version_raw
}

/// The runtime named in full, where no tags render: the delete prompt and a
/// row's accessible name.
fn full_name(row: &JavaInstallation) -> String {
    format!("{} {}", row.kind(), title(row))
}

/// Everything a row stands for, for the search box.
///
/// The path is searchable even though the row does not show it.
fn search_text(row: &JavaInstallation) -> String {
    format!(
        "{} {} {} {} {} {}",
        row.kind(),
        title(row),
        row.version.vendor_raw,
        arch_label(row),
        if row.is_managed() { "managed" } else { "" },
        row.java_bin().display()
    )
    .to_lowercase()
}

/// The hue of each Java tag, so a fact keeps its colour on every row.
const KIND_COLOR: ColorName = ColorName::Blue;
const VENDOR_COLOR: ColorName = ColorName::Purple;
const ARCH_COLOR: ColorName = ColorName::Cyan;
const MANAGED_COLOR: ColorName = ColorName::Green;
const LICENSED_COLOR: ColorName = ColorName::Amber;

/// Kind, vendor, architecture and ownership, as tags under the title.
///
/// Kept on one clipped row: the list measures a row at its narrowest, and a
/// wrapping row would report the height of its fully wrapped self.
fn tags(row: &JavaInstallation, cx: &App) -> impl IntoElement {
    h_flex()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .gap_1p5()
        .child(tag(row.kind(), KIND_COLOR, cx))
        .child(tag(row.version.vendor_raw.clone(), VENDOR_COLOR, cx))
        .child(tag(arch_label(row).to_owned(), ARCH_COLOR, cx))
        .when(row.is_managed(), |this| {
            this.child(tag("Managed", MANAGED_COLOR, cx))
        })
        .when(row.version.is_commercial_oracle(), |this| {
            this.child(tag("Licensed", LICENSED_COLOR, cx))
        })
}

pub struct JavaView {
    game_dir: PathBuf,
    list: Entity<ListState<JavaList>>,
    load: LoadState,
    /// The runtime being removed, named for the status line.
    deleting: Option<String>,
    /// Revision the rows were detected at.
    revision: u32,
    /// Bumped per detection, so an overtaken one cannot write back its rows.
    generation: u32,
    /// Kept apart from the delete task: replacing one must not cancel the
    /// other, or a reload would never clear its loading flag.
    reload_task: Task<()>,
    delete_task: Task<()>,
}

/// Detected runtimes, filtered by the search box.
struct JavaList {
    all: Vec<JavaInstallation>,
    visible: Vec<JavaInstallation>,
    selected: Option<usize>,
    query: String,
    /// Whether detection is running, as opposed to a delete.
    loading: bool,
}

impl JavaList {
    fn new() -> Self {
        Self {
            all: Vec::new(),
            visible: Vec::new(),
            selected: None,
            query: String::new(),
            loading: false,
        }
    }

    fn set_rows(&mut self, rows: Vec<JavaInstallation>) {
        self.all = rows;
        self.loading = false;
        self.apply();
    }

    /// Keeps the selected runtime when it is still listed.
    fn apply(&mut self) {
        let previous = self.selected_row().map(|row| row.java_bin().to_path_buf());
        let query = self.query.to_lowercase();
        self.visible = self
            .all
            .iter()
            .filter(|row| query.is_empty() || search_text(row).contains(&query))
            .cloned()
            .collect();
        self.selected = previous
            .and_then(|path| self.visible.iter().position(|row| row.java_bin() == path))
            .or((!self.visible.is_empty()).then_some(0));
    }

    fn selected_row(&self) -> Option<&JavaInstallation> {
        self.selected.and_then(|ix| self.visible.get(ix))
    }
}

impl ListDelegate for JavaList {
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
        Some(
            ListItem::new(row.java_bin().display().to_string())
                .selected(selected)
                .accessibility_label(format!(
                    "{} {} {}",
                    full_name(&row),
                    row.version.vendor_raw,
                    arch_label(&row)
                ))
                .child(
                    v_flex()
                        .w_full()
                        .gap_1()
                        .child(Label::new(title(&row)).font_medium().truncate())
                        .child(tags(&row, cx)),
                ),
        )
    }

    fn render_empty(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        let message = if self.all.is_empty() {
            "No Java runtime found"
        } else {
            "No runtime matches this search"
        };
        h_flex()
            .size_full()
            .justify_center()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(Label::new(message))
    }
}

impl JavaView {
    pub fn new(game_dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| ListState::new(JavaList::new(), window, cx).searchable(true));
        let view = Self {
            game_dir,
            list,
            load: LoadState::Idle,
            deleting: None,
            revision: cx.global::<JavaRevision>().get(),
            generation: 0,
            reload_task: Task::ready(()),
            delete_task: Task::ready(()),
        };
        // Nothing is probed until the tab is first opened: a run of `java`
        // processes is not worth paying for a session that never looks.
        view
    }

    /// Detects every runtime again, off the UI thread.
    ///
    /// A detection in flight is cancelled, and the generation check drops its
    /// rows.
    pub fn reload(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.load = LoadState::Loading;
        self.list.update(cx, |state, cx| {
            state.delegate_mut().loading = true;
            cx.notify();
        });
        cx.notify();
        let game_dir = self.game_dir.clone();
        self.reload_task = cx.spawn_in(window, async move |this, cx| {
            let scan = cx
                .background_spawn(async move { java_list(&game_dir).await })
                .await;
            let _ = cx.update(|window, app| {
                let _ = this.update(app, |this, cx| {
                    if this.generation != generation {
                        // A newer detection owns the view state now.
                        return;
                    }
                    let unavailable = scan.is_unavailable();
                    this.set_rows(scan.installations, window, cx);
                    // Only a finished detection proves the rows are current.
                    this.revision = cx.global::<JavaRevision>().get();
                    this.load = if unavailable {
                        LoadState::Failed(format!(
                            "no Java runtime could be probed ({} failed)",
                            scan.failed
                        ))
                    } else {
                        LoadState::Loaded
                    };
                    cx.notify();
                });
            });
        });
    }

    /// Reprobes when a runtime was installed or removed elsewhere.
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.load, LoadState::Loaded | LoadState::Loading)
            || self.revision != cx.global::<JavaRevision>().get()
        {
            self.reload(window, cx);
        }
    }

    fn set_rows(
        &mut self,
        rows: Vec<JavaInstallation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.list.update(cx, |state, cx| {
            state.delegate_mut().set_rows(rows);
            let selected = state.delegate().selected.map(IndexPath::new);
            state.set_selected_index(selected, window, cx);
        });
        cx.notify();
    }

    fn selected(&self, cx: &App) -> Option<JavaInstallation> {
        self.list.read(cx).delegate().selected_row().cloned()
    }

    fn busy(&self) -> bool {
        self.deleting.is_some()
    }

    fn notify(window: &mut Window, cx: &mut App, message: impl Into<SharedString>, error: bool) {
        let note = if error {
            Notification::error(message)
        } else {
            Notification::success(message)
        };
        window.push_notification(note, cx);
    }

    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected(cx) else {
            return;
        };
        let Some(runtime) = row.managed.clone() else {
            JavaView::notify(window, cx, "Only managed runtimes can be deleted", true);
            return;
        };
        if self.busy() {
            return;
        }
        let label = full_name(&row);
        let entity = cx.entity();
        let game_dir = self.game_dir.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let game_dir = game_dir.clone();
            let runtime = runtime.clone();
            let label = label.clone();
            alert
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .title("Delete Java runtime")
                .description(Label::new(format!("Delete {label}?")))
                .on_ok(move |_, window, app| {
                    entity.update(app, |view, cx| {
                        view.start_delete(
                            game_dir.clone(),
                            runtime.clone(),
                            label.clone(),
                            window,
                            cx,
                        );
                    });
                    true
                })
        });
    }

    fn start_delete(
        &mut self,
        game_dir: PathBuf,
        runtime: managed::ManagedRuntime,
        label: String,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.deleting = Some(label.clone());
        cx.notify();
        self.delete_task = cx.spawn_in(window, async move |this, cx| {
            let root = runtime_root(&game_dir);
            let component = runtime.component.clone();
            let platform = runtime.platform.clone();
            let result = cx
                .background_spawn(async move {
                    managed::delete(&root, &component, &platform).map_err(|err| err.to_string())
                })
                .await;
            let _ = cx.update(|window, app| {
                match result {
                    Ok(()) => {
                        app.global_mut::<JavaRevision>().bump();
                        JavaView::notify(window, app, format!("Deleted {label}"), false);
                    }
                    Err(err) => {
                        JavaView::notify(window, app, format!("Delete failed: {err}"), true);
                    }
                }
                // The rows are stale either way: a failed delete may still have
                // removed part of the tree.
                let _ = this.update(app, |this, cx| {
                    this.deleting = None;
                    this.reload(window, cx);
                });
            });
        });
    }

    /// Details of the selected runtime, shown beside the list.
    fn render_details(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected(cx);
        // A vertical list gives long paths the whole panel width.
        let mut list = DescriptionList::vertical().columns(1);
        let Some(row) = selected else {
            return v_flex()
                .w_full()
                .child(
                    Label::new("Select a runtime to see its details")
                        .text_sm()
                        .text_color(cx.theme().muted_foreground),
                )
                .into_any_element();
        };
        let arch = arch_label(&row).to_owned();
        list = list
            .item("Vendor", row.version.vendor_raw.clone(), 1)
            .item("Architecture", arch, 1)
            .item("Type", row.kind_name(), 1);
        if let Some(runtime) = &row.managed {
            list = list
                .item("Component", runtime.component.clone(), 1)
                .item("Platform", runtime.platform.clone(), 1)
                .item("Installed size", format_size(row.size), 1);
        }
        if row.version.is_commercial_oracle() {
            list = list.item("License", oracle_license(cx), 1);
        }
        list = list.item("Path", row.java_bin().display().to_string(), 1);

        v_flex()
            .w_full()
            .gap_2()
            .child(Label::new(title(&row)).font_semibold().text_sm())
            .child(list)
            .into_any_element()
    }
}

impl Render for JavaView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected(cx);
        let managed = selected.as_ref().is_some_and(JavaInstallation::is_managed);
        // A delete outranks detection: detection runs again once it lands.
        let status = match &self.deleting {
            Some(label) => Some((format!("Deleting {label}..."), true)),
            None => match &self.load {
                LoadState::Loading => Some(("Detecting Java runtimes...".to_owned(), true)),
                // The failure is shown in place of the list.
                LoadState::Failed(_) => None,
                _ => {
                    let count = self.list.read(cx).delegate().visible.len();
                    Some((format!("{count} runtimes"), false))
                }
            },
        };
        let detecting = matches!(self.load, LoadState::Loading);
        let status_line = match status {
            Some((text, true)) => working(text, cx).into_any_element(),
            Some((text, false)) => Label::new(text)
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .into_any_element(),
            None => div().into_any_element(),
        };
        // A failed detection is not an empty result, so it must not be rendered
        // as one.
        let body = match &self.load {
            LoadState::Failed(err) => error_panel(err, cx),
            _ => h_flex()
                .w_full()
                .flex_1()
                .min_h_0()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(240.))
                        .h_full()
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded(cx.theme().radius)
                        .child(List::new(&self.list).search_placeholder("Search Java runtimes")),
                )
                .child(
                    // Both sides keep a floor, so a narrow window shrinks the
                    // pane instead of squeezing the rows into one character per
                    // line.
                    div()
                        .id("java-details")
                        .w(px(340.))
                        .min_w(px(240.))
                        .h_full()
                        .pr_1()
                        .overflow_y_scrollbar()
                        .child(self.render_details(cx)),
                )
                .into_any_element(),
        };

        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(body)
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(div().flex_1().child(status_line))
                    .child(
                        Button::new("open-runtime")
                            .icon(IconName::FolderOpen)
                            .tooltip("Open the selected runtime's folder")
                            .disabled(selected.is_none())
                            .on_click(cx.listener(|this, _, _, cx| {
                                let selected = this.selected(cx);
                                let home = selected.as_ref().and_then(runtime_home);
                                if let Some(home) = home {
                                    cx.reveal_path(home);
                                }
                            })),
                    )
                    .child(
                        Button::new("delete-java")
                            .icon(IconName::Delete)
                            .label("Delete")
                            .loading(self.busy())
                            .disabled(!managed)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm_delete(window, cx);
                            })),
                    )
                    .child(
                        Button::new("refresh-java")
                            .icon(IconName::RefreshCw)
                            .tooltip("Detect again")
                            .loading(detecting)
                            .disabled(self.busy())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.reload(window, cx);
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    // `gpui::test` shadows the std attribute through the glob imports above.
    use super::{
        ARCH_COLOR, JavaInstallation, JavaList, KIND_COLOR, LICENSED_COLOR, MANAGED_COLOR, PathBuf,
        VENDOR_COLOR, arch_label, full_name, search_text, title,
    };
    use cation_core::java::JavaVersion;

    fn runtime(path: &str, version: &str, vendor: &str) -> JavaInstallation {
        JavaInstallation {
            version: JavaVersion::new(version, PathBuf::from(path), vendor, "aarch64").unwrap(),
            managed: None,
            size: 0,
            jdk: false,
        }
    }

    fn rows() -> Vec<JavaInstallation> {
        let mut jdk = runtime("/jdk-21/bin", "21.0.1", "Microsoft");
        jdk.jdk = true;
        vec![
            jdk,
            runtime("/jre-8/bin", "1.8.0_202", "Oracle Corporation"),
        ]
    }

    fn paths(list: &JavaList) -> Vec<String> {
        list.visible
            .iter()
            .map(|row| row.java_bin().display().to_string())
            .collect()
    }

    #[test]
    fn search_matches_everything_a_row_shows() {
        let mut list = JavaList::new();
        list.set_rows(rows());
        assert_eq!(list.visible.len(), 2);

        list.query = "microsoft".to_owned();
        list.apply();
        assert_eq!(paths(&list), ["/jdk-21/bin"]);

        list.query = "jre-8".to_owned();
        list.apply();
        assert_eq!(paths(&list), ["/jre-8/bin"]);

        // The version and the architecture are on screen, so they are
        // searchable too.
        list.query = "21.0".to_owned();
        list.apply();
        assert_eq!(paths(&list), ["/jdk-21/bin"]);

        list.query = "arm64".to_owned();
        list.apply();
        assert_eq!(list.visible.len(), 2);
    }

    #[test]
    fn an_unknown_architecture_keeps_the_raw_name() {
        let row = JavaInstallation {
            version: JavaVersion::new("21.0.1", PathBuf::from("/a/bin"), "Microsoft", "ppc64le")
                .unwrap(),
            managed: None,
            size: 0,
            jdk: false,
        };
        assert_eq!(
            arch_label(&row),
            "ppc64le",
            "the tag keeps the name the JVM reported"
        );
        assert!(search_text(&row).contains("ppc64le"));

        let known = runtime("/b/bin", "21.0.1", "Microsoft");
        assert_eq!(arch_label(&known), "ARM64");
    }

    #[test]
    fn a_filtered_selection_falls_back_to_the_first_row() {
        let mut list = JavaList::new();
        list.set_rows(rows());
        list.selected = Some(1);
        assert_eq!(
            list.selected_row().map(|row| row.java_bin().to_path_buf()),
            Some(PathBuf::from("/jre-8/bin"))
        );

        list.query = "microsoft".to_owned();
        list.apply();
        assert_eq!(
            list.selected_row().map(|row| row.java_bin().to_path_buf()),
            Some(PathBuf::from("/jdk-21/bin"))
        );
    }

    #[test]
    fn an_empty_search_clears_the_selection() {
        let mut list = JavaList::new();
        list.set_rows(rows());
        list.query = "nothing".to_owned();
        list.apply();
        assert_eq!(list.visible.len(), 0);
        assert_eq!(list.selected, None);
    }

    #[test]
    fn each_field_wears_its_own_hue() {
        let hues = [
            KIND_COLOR,
            VENDOR_COLOR,
            ARCH_COLOR,
            MANAGED_COLOR,
            LICENSED_COLOR,
        ];
        for (index, hue) in hues.iter().enumerate() {
            assert!(!hues[index + 1..].contains(hue), "{hue:?} labels two facts");
        }
    }

    #[test]
    fn the_title_is_the_java_version_and_the_kind_is_a_tag() {
        let row = runtime("/a/bin", "21.0.1", "Microsoft");
        assert_eq!(title(&row), "21.0.1");
        // The kind still names the runtime where no tag can sit.
        assert_eq!(full_name(&row), "JRE 21.0.1");

        let mut jdk = runtime("/b/bin", "1.8.0_202", "Oracle Corporation");
        jdk.jdk = true;
        assert_eq!(title(&jdk), "1.8.0_202");
        assert_eq!(full_name(&jdk), "JDK 1.8.0_202");
    }

    #[test]
    fn search_finds_what_the_tags_show() {
        let mut list = JavaList::new();
        list.set_rows(rows());

        // Vendor, kind and architecture are tags; every one of them is
        // searchable.
        for query in ["oracle", "jre 1.8", "8.0_202"] {
            list.query = query.to_owned();
            list.apply();
            assert_eq!(
                paths(&list),
                ["/jre-8/bin"],
                "{query} should find the Java 8 runtime"
            );
        }

        // The kind tag narrows the list to one side or the other.
        for (query, expected) in [("jdk", "/jdk-21/bin"), ("jre", "/jre-8/bin")] {
            list.query = query.to_owned();
            list.apply();
            assert_eq!(paths(&list), [expected], "{query} should find that kind");
        }

        // Both runtimes are aarch64, so the architecture tag matches both.
        list.query = "arm64".to_owned();
        list.apply();
        assert_eq!(list.visible.len(), 2);

        // The path is no longer on screen, but pasting one still works.
        list.query = "jre-8/bin".to_owned();
        list.apply();
        assert_eq!(paths(&list), ["/jre-8/bin"]);
    }
}

//! Java download tab: Mojang runtimes for this host, installed under the game
//! directory's `runtime` folder.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::list::{List, ListDelegate, ListItem, ListState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::tag::{Tag, TagVariant};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use cation_core::java::{JavaComponent, available, install_with_progress, runtime_root};
use cation_core::launcher::{HostInfo, InstallProgress};

use super::shared::{
    JavaRevision, LoadState, Rate, format_remaining, format_size, format_speed, remaining,
};

pub struct JavaDownloadView {
    game_dir: PathBuf,
    list: Entity<ListState<JavaDownloadList>>,
    load: LoadState,
    status: Status,
    /// Revision the rows were loaded at.
    revision: u32,
    reload_task: Task<()>,
    install_task: Task<()>,
}

/// One downloadable runtime with the label this view shows.
#[derive(Debug, Clone)]
struct JavaRow {
    component: JavaComponent,
    label: String,
}

/// A component made readable from the version it actually carries.
fn label(component: &JavaComponent) -> String {
    let Some(major) = component.major else {
        return component.id.clone();
    };
    format!("Java {major}")
}

/// A snapshot channel publishes the same build as the release under a second
/// name, so offering both would ask the user to pick between identical bytes.
fn is_snapshot(component: &JavaComponent) -> bool {
    component.id.ends_with("-snapshot")
}

struct JavaDownloadList {
    all: Vec<JavaRow>,
    visible: Vec<JavaRow>,
    selected: Option<usize>,
    query: String,
}

impl JavaDownloadList {
    fn new() -> Self {
        Self {
            all: Vec::new(),
            visible: Vec::new(),
            selected: None,
            query: String::new(),
        }
    }

    fn set_rows(&mut self, rows: Vec<JavaRow>) {
        self.all = rows;
        self.apply();
    }

    /// Replaces one component's installed flag after an install.
    fn set_installed(&mut self, id: &str) {
        for row in &mut self.all {
            if row.component.id == id {
                row.component.installed = true;
            }
        }
        self.apply();
    }

    fn apply(&mut self) {
        let previous = self.selected_row().map(|row| row.component.id.clone());
        let query = self.query.to_lowercase();
        self.visible = self
            .all
            .iter()
            .filter(|row| {
                query.is_empty()
                    || row.component.id.to_lowercase().contains(&query)
                    || row.label.to_lowercase().contains(&query)
                    || row.component.version.to_lowercase().contains(&query)
            })
            .cloned()
            .collect();
        self.selected = previous
            .and_then(|id| self.visible.iter().position(|row| row.component.id == id))
            .or((!self.visible.is_empty()).then_some(0));
    }

    fn selected_row(&self) -> Option<&JavaRow> {
        self.selected.and_then(|ix| self.visible.get(ix))
    }
}

impl ListDelegate for JavaDownloadList {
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
        let component = &row.component;
        Some(
            ListItem::new(component.id.clone())
                .selected(selected)
                .accessibility_label(row.label.clone())
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(Label::new(row.label.clone()).font_medium())
                                .child(
                                    Label::new(format!("{} · {}", component.id, component.version))
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Label::new(format_size(component.size))
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .when(component.installed, |this| {
                                    this.child(
                                        Tag::new()
                                            .with_variant(TagVariant::Success)
                                            .child(Label::new("Installed").text_xs()),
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
        let message = if self.all.is_empty() {
            "No Java runtime is published for this system"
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

/// Install status shown under the list.
enum Status {
    Idle,
    Working {
        percent: f32,
        speed: f64,
        eta: Option<Duration>,
    },
    Done {
        id: String,
        label: String,
        downgraded: bool,
    },
    Failed(String),
}

impl Status {
    fn busy(&self) -> bool {
        matches!(self, Self::Working { .. })
    }
}

impl JavaDownloadView {
    pub fn new(game_dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list =
            cx.new(|cx| ListState::new(JavaDownloadList::new(), window, cx).searchable(true));
        let view = Self {
            game_dir,
            list,
            load: LoadState::Idle,
            status: Status::Idle,
            revision: cx.global::<JavaRevision>().get(),
            reload_task: Task::ready(()),
            install_task: Task::ready(()),
        };
        // The catalogue costs one request per component, so it is fetched when
        // the tab is first opened rather than at startup.
        view
    }

    /// Loads the component list published for this host.
    pub fn reload(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.load = LoadState::Loading;
        cx.notify();
        let game_dir = self.game_dir.clone();
        self.reload_task = cx.spawn_in(window, async move |this, cx| {
            let result = available(&game_dir, &HostInfo::detect()).await;
            let _ = cx.update(|window, app| {
                let _ = this.update(app, |this, cx| {
                    match result {
                        Ok(catalog) if catalog.is_unavailable() => {
                            this.load = LoadState::Failed(format!(
                                "no runtime could be loaded ({} failed)",
                                catalog.failed
                            ));
                        }
                        Ok(catalog) => {
                            let rows = catalog
                                .components
                                .into_iter()
                                .filter(|component| !is_snapshot(component))
                                .map(|component| JavaRow {
                                    label: label(&component),
                                    component,
                                })
                                .collect();
                            this.list.update(cx, |state, cx| {
                                state.delegate_mut().set_rows(rows);
                                let selected = state.delegate().selected.map(IndexPath::new);
                                state.set_selected_index(selected, window, cx);
                                state.scroll_to_selected_item(window, cx);
                            });
                            this.load = LoadState::Loaded;
                        }
                        Err(err) => this.load = LoadState::Failed(err.to_string()),
                    }
                    // A runtime removed elsewhere leaves no install to report.
                    if let Status::Done { id, .. } = &this.status
                        && !this
                            .list
                            .read(cx)
                            .delegate()
                            .all
                            .iter()
                            .any(|row| &row.component.id == id && row.component.installed)
                    {
                        this.status = Status::Idle;
                    }
                    this.revision = cx.global::<JavaRevision>().get();
                    cx.notify();
                });
            });
        });
    }

    /// Reloads when the list is not ready, or when the installed flags are
    /// stale.
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.load, LoadState::Loaded)
            || self.revision != cx.global::<JavaRevision>().get()
        {
            self.reload(window, cx);
        }
    }

    fn install(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.status.busy() {
            return;
        }
        let Some(row) = self.list.read(cx).delegate().selected_row().cloned() else {
            self.status = Status::Failed("Select a runtime first".to_owned());
            cx.notify();
            return;
        };
        let game_dir = self.game_dir.clone();
        let id = row.component.id.clone();
        let name = row.label.clone();
        // Without a native build the x64 one is offered, which the system may
        // only run through an emulation layer.
        let downgraded = !row.component.native;
        self.status = Status::Working {
            percent: 0.,
            speed: 0.,
            eta: None,
        };
        cx.notify();

        self.install_task = cx.spawn_in(window, async move |this, cx| {
            let (sender, receiver) = smol::channel::unbounded::<InstallProgress>();
            let host = HostInfo::detect();
            let install = install_with_progress(&game_dir, &id, &host, Some(sender));
            let progress = async {
                let mut rate = Rate::default();
                rate.begin(Instant::now());
                while let Ok(progress) = receiver.recv().await {
                    let now = Instant::now();
                    let speed = rate.record(progress.done, now);
                    let eta = remaining(progress.total, progress.done, speed);
                    let percent = progress.percent();
                    let _ = cx.update(|_, app| {
                        let _ = this.update(app, |this, cx| {
                            this.status = Status::Working {
                                percent,
                                speed,
                                eta,
                            };
                            cx.notify();
                        });
                    });
                }
            };
            let (result, ()) = smol::future::zip(install, progress).await;
            let message = match &result {
                Ok(_) => (format!("{name} installed"), false),
                Err(err) => (format!("Install failed: {err}"), true),
            };
            let _ = cx.update(|window, app| {
                let _ = this.update(app, |this, cx| {
                    if result.is_ok() {
                        cx.global_mut::<JavaRevision>().bump();
                    }
                    match result {
                        Ok(_) => {
                            this.status = Status::Done {
                                id: id.clone(),
                                label: name.clone(),
                                downgraded,
                            };
                            this.list.update(cx, |state, cx| {
                                state.delegate_mut().set_installed(&id);
                                let selected = state.delegate().selected.map(IndexPath::new);
                                state.set_selected_index(selected, window, cx);
                                cx.notify();
                            });
                        }
                        Err(err) => this.status = Status::Failed(err.to_string()),
                    }
                    cx.notify();
                });
                JavaDownloadView::notify(window, app, message.0, message.1);
            });
        });
    }

    fn notify(window: &mut Window, cx: &mut App, message: impl Into<SharedString>, error: bool) {
        let note = if error {
            Notification::error(message)
        } else {
            Notification::success(message)
        };
        window.push_notification(note, cx);
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .justify_between()
            .gap_2()
            .child(
                v_flex()
                    .gap_0p5()
                    .child(Label::new("Java runtimes").font_semibold())
                    .child(
                        Label::new("Downloaded into the game directory's runtime folder")
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("open-runtime-folder")
                            .icon(IconName::FolderOpen)
                            .tooltip("Open runtimes folder")
                            .on_click(cx.listener(|this, _, _, cx| {
                                // The folder only exists once a runtime is installed.
                                let root = runtime_root(&this.game_dir);
                                if root.is_dir() {
                                    cx.reveal_path(&root);
                                } else {
                                    cx.reveal_path(&this.game_dir);
                                }
                            })),
                    )
                    .child(
                        Button::new("reload-java-list")
                            .icon(IconName::RefreshCw)
                            .tooltip("Reload the list")
                            .disabled(matches!(self.load, LoadState::Loading))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.reload(window, cx);
                            })),
                    ),
            )
    }

    fn render_footer(
        &self,
        selected: Option<&JavaRow>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = self.status.busy();
        let percent = match &self.status {
            Status::Working { percent, .. } => *percent,
            _ => 0.,
        };
        let status_line = match &self.status {
            Status::Idle => match &self.load {
                LoadState::Loading => "Loading runtimes...".to_owned(),
                // The failure is shown in place of the list.
                LoadState::Failed(_) => String::new(),
                _ => match selected {
                    Some(row) => {
                        format!("{} {}", row.label, format_size(row.component.size))
                    }
                    None => String::new(),
                },
            },
            Status::Working {
                percent,
                speed,
                eta,
                ..
            } => {
                let mut line = format!("Downloading — {percent:.0}%");
                if *speed > 0. {
                    let _ = write!(line, " · {}", format_speed(*speed));
                }
                if let Some(eta) = eta {
                    let _ = write!(line, " · {}", format_remaining(*eta));
                }
                line
            }
            Status::Done {
                label, downgraded, ..
            } => {
                if *downgraded {
                    format!(
                        "{label} installed · this system has no native build, so the x64 one was used"
                    )
                } else {
                    format!("{label} installed")
                }
            }
            Status::Failed(err) => format!("Install failed: {err}"),
        };

        h_flex()
            .w_full()
            .gap_3()
            .child(
                v_flex()
                    .flex_1()
                    .gap_1()
                    .when(busy, |this| {
                        this.child(
                            Progress::new("java-install-progress")
                                .value(percent)
                                .w_full(),
                        )
                    })
                    .when(!status_line.is_empty(), |this| {
                        this.child(
                            Label::new(status_line)
                                .text_xs()
                                .text_color(cx.theme().muted_foreground),
                        )
                    }),
            )
            .child(
                Button::new("install-java")
                    .primary()
                    .icon(IconName::HardDrive)
                    .label(if selected.is_some_and(|row| row.component.installed) {
                        "Reinstall"
                    } else {
                        "Install"
                    })
                    .loading(busy)
                    .disabled(selected.is_none())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.install(window, cx);
                    })),
            )
    }
}

impl Render for JavaDownloadView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.list.read(cx).delegate().selected_row().cloned();
        // A failed load is not an empty catalogue, so it must not be rendered
        // as one.
        let body = match &self.load {
            LoadState::Failed(err) => v_flex()
                .w_full()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .gap_2()
                .child(Label::new("Cannot load Java runtimes").text_sm())
                .child(
                    Label::new(err.clone())
                        .text_xs()
                        .text_color(cx.theme().muted_foreground),
                )
                .into_any_element(),
            _ => div()
                .w_full()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .border_1()
                .border_color(cx.theme().border)
                .rounded(cx.theme().radius)
                .child(List::new(&self.list).search_placeholder("Search runtimes"))
                .into_any_element(),
        };

        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_header(cx))
            .child(body)
            .child(self.render_footer(selected.as_ref(), cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{JavaComponent, JavaDownloadList, JavaRow, is_snapshot, label};
    use cation_core::java::major_of;

    fn component(id: &str, version: &str) -> JavaComponent {
        JavaComponent {
            major: major_of(version),
            id: id.to_owned(),
            platform: "mac-os-arm64".to_owned(),
            version: version.to_owned(),
            released: None,
            size: 0,
            installed: false,
            native: true,
        }
    }

    fn rows() -> Vec<JavaRow> {
        vec![
            JavaRow {
                label: "Java 21".to_owned(),
                component: component("java-runtime-delta", "21.0.13.1-1"),
            },
            JavaRow {
                label: "Java 8".to_owned(),
                component: component("jre-legacy", "8u202"),
            },
        ]
    }

    fn ids(list: &JavaDownloadList) -> Vec<String> {
        list.visible
            .iter()
            .map(|row| row.component.id.clone())
            .collect()
    }

    #[test]
    fn labels_come_from_the_version_the_component_carries() {
        assert_eq!(
            label(&component("java-runtime-delta", "21.0.13.1-1")),
            "Java 21"
        );
        assert_eq!(label(&component("jre-legacy", "8u202")), "Java 8");
        assert_eq!(
            label(&component("java-runtime-gamma-snapshot", "17.0.21.1-1")),
            "Java 17"
        );
        // A component renamed to a newer Java keeps reporting the truth.
        assert_eq!(
            label(&component("java-runtime-delta", "22.0.1-1")),
            "Java 22"
        );
        // Without a readable version the id is all there is to show.
        assert_eq!(
            label(&component("java-runtime-something", "not a version")),
            "java-runtime-something"
        );
    }

    #[test]
    fn a_snapshot_channel_is_not_offered_alongside_its_release() {
        assert!(is_snapshot(&component(
            "java-runtime-gamma-snapshot",
            "17.0.21.1-1"
        )));
        assert!(!is_snapshot(&component(
            "java-runtime-gamma",
            "17.0.21.1-1"
        )));
        assert!(!is_snapshot(&component("jre-legacy", "8u202")));
    }

    #[test]
    fn search_matches_id_label_and_version() {
        let mut list = JavaDownloadList::new();
        list.set_rows(rows());

        list.query = "21".to_owned();
        list.apply();
        assert_eq!(ids(&list), ["java-runtime-delta"]);

        list.query = "legacy".to_owned();
        list.apply();
        assert_eq!(ids(&list), ["jre-legacy"]);

        list.query = "8u202".to_owned();
        list.apply();
        assert_eq!(ids(&list), ["jre-legacy"]);
    }

    #[test]
    fn an_install_marks_the_component() {
        let mut list = JavaDownloadList::new();
        list.set_rows(rows());
        list.set_installed("java-runtime-delta");
        let row = list
            .all
            .iter()
            .find(|row| row.component.id == "java-runtime-delta")
            .unwrap();
        assert!(row.component.installed);
        assert!(!list.all[1].component.installed);
    }
}

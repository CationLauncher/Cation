//! Download tab: vanilla versions from the Mojang manifest, installed into the
//! game directory with a progress line.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::list::{List, ListDelegate, ListItem, ListState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use cation_core::config::AppConfig;
use cation_core::launcher::{
    HostInfo, InstallProgress, InstallStage, install_remote, minecraft_path,
};
use cation_core::net::minecraft::version_manifest;
use cation_core::net::runtime;

use super::shared::{LoadState, Rate, format_remaining, format_speed, remaining, tag, working};
use super::version::VersionKind;

/// One row of the version list.
#[derive(Debug, Clone)]
pub struct VersionRow {
    pub id: String,
    pub kind: VersionKind,
    pub released: String,
}

/// Version channel shown as a filter chip.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Channel {
    #[default]
    All,
    Release,
    Snapshot,
    Prerelease,
    AprilFools,
    OldBeta,
    OldAlpha,
}

impl Channel {
    const ALL: [Self; 7] = [
        Self::All,
        Self::Release,
        Self::Prerelease,
        Self::Snapshot,
        Self::AprilFools,
        Self::OldBeta,
        Self::OldAlpha,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Release => "Release",
            Self::Snapshot => "Snapshot",
            Self::Prerelease => "Pre-release",
            Self::AprilFools => "April Fools",
            Self::OldBeta => "Old Beta",
            Self::OldAlpha => "Old Alpha",
        }
    }

    fn matches(self, kind: VersionKind) -> bool {
        match self {
            Self::All => true,
            Self::Release => kind == VersionKind::Release,
            Self::Snapshot => kind == VersionKind::Snapshot,
            Self::Prerelease => kind == VersionKind::Prerelease,
            Self::AprilFools => kind == VersionKind::AprilFools,
            Self::OldBeta => kind == VersionKind::OldBeta,
            Self::OldAlpha => kind == VersionKind::OldAlpha,
        }
    }
}

/// Active list filters. The search box is a separate query.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub channel: Channel,
}

/// Filtered version list.
pub struct VersionList {
    all: Vec<VersionRow>,
    visible: Vec<VersionRow>,
    selected: Option<usize>,
    query: String,
    filter: Filter,
    /// Whether the manifest is being read, as opposed to an install.
    loading: bool,
}

impl VersionList {
    fn new() -> Self {
        Self {
            all: Vec::new(),
            visible: Vec::new(),
            selected: None,
            query: String::new(),
            filter: Filter::default(),
            loading: false,
        }
    }

    fn set_rows(&mut self, rows: Vec<VersionRow>) {
        self.all = rows;
        self.loading = false;
        self.apply();
    }

    fn set_filter(&mut self, filter: Filter) {
        self.filter = filter;
        self.apply();
    }

    /// Rebuilds the visible rows from the query and filters, keeping the
    /// selected version when it survives them and the first row otherwise.
    fn apply(&mut self) {
        let previous = self.selected_row().map(|row| row.id.clone());
        let query = self.query.to_lowercase();
        self.visible = self
            .all
            .iter()
            .filter(|row| self.filter.channel.matches(row.kind))
            .filter(|row| query.is_empty() || row.id.to_lowercase().contains(&query))
            .cloned()
            .collect();
        self.selected = previous
            .and_then(|id| self.visible.iter().position(|row| row.id == id))
            .or((!self.visible.is_empty()).then_some(0));
    }

    fn selected_row(&self) -> Option<&VersionRow> {
        self.selected.and_then(|ix| self.visible.get(ix))
    }
}

impl ListDelegate for VersionList {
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
            ListItem::new(row.id.clone())
                .selected(selected)
                .accessibility_label(row.id.clone())
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .gap_2()
                        .child(Label::new(row.id.clone()).font_medium())
                        .child(
                            h_flex()
                                .gap_2()
                                .child(tag(row.kind.label(), row.kind.color(), cx))
                                .child(
                                    Label::new(row.released.clone())
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground),
                                ),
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
            "No versions found"
        } else {
            "No versions match these filters"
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
#[derive(Debug, Clone)]
enum Status {
    Idle,
    Working {
        stage: InstallStage,
        percent: f32,
        speed: f64,
        eta: Option<Duration>,
    },
    Done {
        id: String,
    },
    Failed(String),
}

pub struct DownloadView {
    game_dir: PathBuf,
    list: Entity<ListState<VersionList>>,
    load: LoadState,
    filter: Filter,
    status: Status,
    reload_task: Task<()>,
    install_task: Task<()>,
}

impl DownloadView {
    pub fn new(config: &AppConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let game_dir = config.minecraft_path.clone().unwrap_or_else(minecraft_path);
        let list = cx.new(|cx| ListState::new(VersionList::new(), window, cx).searchable(true));
        let mut view = Self {
            game_dir,
            list,
            load: LoadState::Idle,
            // Most players want a stable release, not the newest snapshot.
            filter: Filter {
                channel: Channel::Release,
            },
            status: Status::Idle,
            reload_task: Task::ready(()),
            install_task: Task::ready(()),
        };
        view.reload(window, cx);
        view
    }

    /// Loads the version manifest.
    pub fn reload(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.load = LoadState::Loading;
        self.list.update(cx, |state, cx| {
            state.delegate_mut().loading = true;
            cx.notify();
        });
        cx.notify();
        self.reload_task = cx.spawn_in(window, async move |this, cx| {
            let result = runtime::run(async move {
                let manifest = version_manifest(cation_core::net::client::get()).await?;
                Ok(manifest
                    .versions
                    .iter()
                    .map(|info| VersionRow {
                        id: info.id.clone(),
                        kind: VersionKind::classify(&info.id, &info.kind, Some(&info.release_time)),
                        released: info.release_time.strftime("%Y-%m-%d").to_string(),
                    })
                    .collect::<Vec<_>>())
            })
            .await;
            let _ = cx.update(|window, app| {
                let _ = this.update(app, |this, cx| {
                    match result {
                        Ok(rows) => {
                            let filter = this.filter.clone();
                            this.list.update(cx, |state, cx| {
                                state.delegate_mut().set_rows(rows);
                                state.delegate_mut().set_filter(filter);
                                let selected = state.delegate().selected.map(IndexPath::new);
                                state.set_selected_index(selected, window, cx);
                                state.scroll_to_selected_item(window, cx);
                            });
                            this.load = LoadState::Loaded;
                        }
                        Err(err) => {
                            this.list
                                .update(cx, |state, _| state.delegate_mut().loading = false);
                            this.load = LoadState::Failed(err.to_string());
                        }
                    }
                    cx.notify();
                });
            });
        });
    }

    /// Reloads the manifest when the list is not ready yet.
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let loaded = self.list.read(cx).delegate().all.is_empty();
        if !matches!(self.load, LoadState::Loaded) || loaded {
            self.reload(window, cx);
        }
    }

    fn install(&mut self, window: &Window, cx: &mut Context<Self>) {
        if matches!(self.status, Status::Working { .. }) {
            return;
        }
        let Some(row) = self.list.read(cx).delegate().selected_row().cloned() else {
            self.status = Status::Failed("Select a version first".to_owned());
            cx.notify();
            return;
        };
        let game_dir = self.game_dir.clone();
        let id = row.id.clone();
        self.status = Status::Working {
            stage: InstallStage::Version,
            percent: 0.,
            speed: 0.,
            eta: None,
        };
        cx.notify();

        self.install_task = cx.spawn_in(window, async move |this, cx| {
            let (sender, receiver) = smol::channel::unbounded::<InstallProgress>();
            let install = install_remote(
                cation_core::net::client::get(),
                game_dir,
                id.clone(),
                HostInfo::detect(),
                Some(sender),
            );
            let progress = async {
                let mut rate = Rate::default();
                let mut stage = InstallStage::Version;
                while let Ok(progress) = receiver.recv().await {
                    let now = Instant::now();
                    // Bytes reset per stage, so the window restarts with them.
                    if progress.stage != stage {
                        stage = progress.stage;
                        rate.begin(now);
                    }
                    let speed = rate.record(progress.done, now);
                    let eta = remaining(progress.total, progress.done, speed);
                    let percent = progress.percent();
                    let _ = cx.update(|_, app| {
                        let _ = this.update(app, |this, cx| {
                            this.status = Status::Working {
                                stage,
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
            let _ = cx.update(|window, app| {
                let _ = this.update(app, |this, cx| {
                    match result {
                        Ok(_) => {
                            this.status = Status::Done { id: id.clone() };
                            this.list.update(cx, |state, cx| {
                                let selected = state.delegate().selected.map(IndexPath::new);
                                state.set_selected_index(selected, window, cx);
                                cx.notify();
                            });
                        }
                        Err(err) => this.status = Status::Failed(err.to_string()),
                    }
                    cx.notify();
                });
            });
        });
    }

    fn detail(&self, cx: &App) -> Option<VersionRow> {
        self.list.read(cx).delegate().selected_row().cloned()
    }

    /// Applies a new filter to the list, keeping the current search query.
    fn set_filter(&mut self, filter: Filter, window: &mut Window, cx: &mut Context<Self>) {
        self.filter = filter;
        let filter = self.filter.clone();
        self.list.update(cx, |state, cx| {
            state.delegate_mut().set_filter(filter);
            let selected = state.delegate().selected.map(IndexPath::new);
            state.set_selected_index(selected, window, cx);
            state.scroll_to_selected_item(window, cx);
        });
        cx.notify();
    }

    fn render_filters(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let chan_cx = cx.entity();
        let channels = Channel::ALL.map(|channel| {
            let entity = chan_cx.clone();
            let selected_channel = self.filter.channel;
            Button::new(format!("channel-{channel:?}"))
                .ghost()
                .small()
                .label(channel.label())
                .selected(selected_channel == channel)
                .on_click(move |_, window, cx| {
                    entity.update(cx, |view, cx| {
                        let mut filter = view.filter.clone();
                        filter.channel = channel;
                        view.set_filter(filter, window, cx);
                    });
                })
        });

        h_flex().w_full().gap_1().children(channels)
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .justify_between()
            .gap_2()
            .child(
                v_flex()
                    .gap_0p5()
                    .child(Label::new("Game directory").font_semibold())
                    .child(
                        Label::new(self.game_dir.display().to_string())
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("open-game-dir")
                            .icon(IconName::FolderOpen)
                            .tooltip("Open game directory")
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.reveal_path(&this.game_dir);
                            })),
                    )
                    .child(
                        Button::new("reload-versions")
                            .icon(IconName::RefreshCw)
                            .tooltip("Reload versions")
                            .loading(matches!(self.load, LoadState::Loading))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.reload(window, cx);
                            })),
                    ),
            )
    }

    fn render_footer(
        &self,
        selected: Option<&VersionRow>,
        count: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = matches!(self.status, Status::Working { .. });
        let percent = match &self.status {
            Status::Working { percent, .. } => *percent,
            _ => 0.,
        };
        let (status_line, in_progress) = match &self.status {
            Status::Idle => match &self.load {
                LoadState::Loading => ("Loading versions...".to_owned(), true),
                LoadState::Failed(err) => (format!("Cannot load versions: {err}"), false),
                _ => (
                    match selected {
                        Some(row) => format!("{} ({})", row.id, row.released),
                        None => format!("{count} versions"),
                    },
                    false,
                ),
            },
            Status::Working {
                stage,
                percent,
                speed,
                eta,
            } => {
                let mut line = format!("{} — {percent:.0}%", stage.label());
                if *speed > 0. {
                    let _ = write!(line, " · {}", format_speed(*speed));
                }
                if let Some(eta) = eta {
                    let _ = write!(line, " · {}", format_remaining(*eta));
                }
                (line, false)
            }
            Status::Done { id } => (format!("{id} installed"), false),
            Status::Failed(err) => (format!("Install failed: {err}"), false),
        };

        h_flex()
            .w_full()
            .gap_3()
            .child(
                v_flex()
                    .flex_1()
                    .gap_1()
                    .when(busy, |this| {
                        this.child(Progress::new("install-progress").value(percent).w_full())
                    })
                    .when(!status_line.is_empty(), |this| {
                        this.child(if in_progress {
                            working(status_line.clone(), cx).into_any_element()
                        } else {
                            Label::new(status_line.clone())
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .into_any_element()
                        })
                    }),
            )
            .child(
                Button::new("install")
                    .primary()
                    .icon(IconName::HardDrive)
                    .label(match &self.status {
                        Status::Done { .. } => "Reinstall",
                        _ => "Install",
                    })
                    .loading(busy)
                    .disabled(selected.is_none())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.install(window, cx);
                    })),
            )
    }
}

impl Render for DownloadView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.detail(cx);
        let count = self.list.read(cx).delegate().visible.len();

        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_header(cx))
            .child(self.render_filters(cx))
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius)
                    .child(List::new(&self.list).search_placeholder("Search versions")),
            )
            .child(self.render_footer(selected.as_ref(), count, cx))
    }
}

#[cfg(test)]
mod tests {
    // `gpui::test` shadows the std attribute through the glob imports above.
    use super::{Channel, Filter, VersionList, VersionRow};
    use crate::ui::version::VersionKind;

    fn version(id: &str, kind: VersionKind) -> VersionRow {
        VersionRow {
            id: id.to_owned(),
            kind,
            released: "2024-01-01".to_owned(),
        }
    }

    fn sample() -> Vec<VersionRow> {
        vec![
            version("1.21.4", VersionKind::Release),
            version("24w44a", VersionKind::Snapshot),
            version("b1.7.3", VersionKind::OldBeta),
            version("a1.2.6", VersionKind::OldAlpha),
        ]
    }

    fn ids(list: &VersionList) -> Vec<String> {
        list.visible.iter().map(|row| row.id.clone()).collect()
    }

    #[test]
    fn a_channel_keeps_only_its_own_versions() {
        let mut list = VersionList::new();
        list.set_rows(sample());
        list.set_filter(Filter {
            channel: Channel::Snapshot,
        });
        assert_eq!(ids(&list), ["24w44a"]);

        list.set_filter(Filter {
            channel: Channel::OldBeta,
        });
        assert_eq!(ids(&list), ["b1.7.3"]);

        list.set_filter(Filter::default());
        assert_eq!(list.visible.len(), 4, "All keeps every version");
    }

    #[test]
    fn search_and_channel_apply_together() {
        let mut list = VersionList::new();
        list.set_rows(sample());
        list.query = "1.2".to_owned();
        list.set_filter(Filter {
            channel: Channel::Release,
        });
        assert_eq!(ids(&list), ["1.21.4"]);
        list.query = "w44".to_owned();
        list.apply();
        assert!(
            list.visible.is_empty(),
            "a release filter excludes snapshots"
        );
    }

    #[test]
    fn a_filtered_selection_falls_back_to_the_first_row() {
        let mut list = VersionList::new();
        list.set_rows(sample());
        list.selected = Some(2);
        assert_eq!(
            list.selected_row().map(|row| row.id.as_str()),
            Some("b1.7.3")
        );
        // Narrowing to releases drops the selection and falls back to the top.
        list.set_filter(Filter {
            channel: Channel::Release,
        });
        assert_eq!(
            list.selected_row().map(|row| row.id.as_str()),
            Some("1.21.4")
        );
    }
}

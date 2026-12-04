//! Java download tab: installable runtimes from the picked provider,
//! installed under the game directory's `runtime` folder.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::list::{List, ListDelegate, ListItem, ListState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use cation_core::java::provider::{self, Offer, OfferList};
use cation_core::java::runtime_root;
use cation_core::launcher::{HostInfo, InstallProgress, InstallStage};
use cation_core::net::jobs::OnProgress;

use super::shared::{
    JavaRevision, LoadState, Rate, SelectItem, format_remaining, format_size, format_speed,
    remaining, tag, working,
};

pub struct JavaDownloadView {
    game_dir: PathBuf,
    list: Entity<ListState<JavaDownloadList>>,
    /// Providers, in display order.
    provider_state: Entity<SelectState<Vec<SelectItem>>>,
    provider: String,
    load: LoadState,
    status: Status,
    /// Revision the rows were loaded at.
    revision: u32,
    /// Bumped per reload, so a slow listing cannot replace a newer one.
    generation: u64,
    reload_task: Task<()>,
    install_task: Task<()>,
    subscriptions: Vec<Subscription>,
}

/// One offer with the label this view shows.
#[derive(Debug, Clone)]
struct JavaRow {
    offer: Offer,
    label: String,
}

/// An offer made readable from the version it carries.
fn label(offer: &Offer) -> String {
    if offer.major == 0 {
        return offer.id.clone();
    }
    format!("Java {}", offer.major)
}

struct JavaDownloadList {
    all: Vec<JavaRow>,
    visible: Vec<JavaRow>,
    selected: Option<usize>,
    query: String,
    /// Whether the catalogue is being read, as opposed to an install.
    loading: bool,
}

impl JavaDownloadList {
    fn new() -> Self {
        Self {
            all: Vec::new(),
            visible: Vec::new(),
            selected: None,
            query: String::new(),
            loading: false,
        }
    }

    fn set_rows(&mut self, rows: Vec<JavaRow>) {
        self.all = rows;
        self.loading = false;
        self.apply();
    }

    /// Marks an offer installed after an install.
    fn set_installed(&mut self, id: &str) {
        for row in &mut self.all {
            if row.offer.id == id {
                row.offer.installed = true;
            }
        }
        self.apply();
    }

    fn apply(&mut self) {
        let previous = self.selected_row().map(|row| row.offer.id.clone());
        let query = self.query.to_lowercase();
        self.visible = self
            .all
            .iter()
            .filter(|row| {
                query.is_empty()
                    || row.offer.id.to_lowercase().contains(&query)
                    || row.label.to_lowercase().contains(&query)
                    || row.offer.version.to_lowercase().contains(&query)
            })
            .cloned()
            .collect();
        self.selected = previous
            .and_then(|id| self.visible.iter().position(|row| row.offer.id == id))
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
        let offer = &row.offer;
        Some(
            ListItem::new(offer.id.clone())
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
                                    Label::new(format!("{} · {}", offer.id, offer.version))
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .when(offer.installed, |this| {
                                    this.child(tag("Installed", ColorName::Green, cx))
                                })
                                .child(
                                    Label::new(format_size(offer.size))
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
        let items: Vec<SelectItem> = provider::all()
            .iter()
            .map(|provider| SelectItem::new(provider.id(), provider.name()))
            .collect();
        let provider = provider::all()
            .first()
            .map(|provider| provider.id().to_owned())
            .unwrap_or_default();
        let provider_state =
            cx.new(|cx| SelectState::new(items, Some(IndexPath::default()), window, cx));
        let mut view = Self {
            game_dir,
            list,
            provider_state,
            provider,
            load: LoadState::Idle,
            status: Status::Idle,
            revision: cx.global::<JavaRevision>().get(),
            generation: 0,
            reload_task: Task::ready(()),
            install_task: Task::ready(()),
            subscriptions: Vec::new(),
        };
        // The list follows the picker, so this is the only reload trigger.
        view.subscriptions.push(cx.subscribe_in(
            &view.provider_state,
            window,
            |this, state, _event: &SelectEvent<Vec<SelectItem>>, window, cx| {
                let picked = state.read(cx).selected_value().cloned();
                let Some(picked) = picked else {
                    return;
                };
                if this.provider == picked {
                    return;
                }
                this.provider = picked;
                this.status = Status::Idle;
                // The rows belong to the provider just left, so drop them.
                this.list.update(cx, |state, cx| {
                    state.delegate_mut().set_rows(Vec::new());
                    state.set_selected_index(None, window, cx);
                    cx.notify();
                });
                this.reload(window, cx);
            },
        ));
        // The catalogue costs one request per component, so it loads when the
        // tab first opens.
        view
    }

    /// Loads the runtimes the picked provider publishes for this host.
    pub fn reload(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.load = LoadState::Loading;
        self.generation += 1;
        let generation = self.generation;
        self.list.update(cx, |state, cx| {
            state.delegate_mut().loading = true;
            cx.notify();
        });
        cx.notify();
        let game_dir = self.game_dir.clone();
        let provider_id = self.provider.clone();
        self.reload_task = cx.spawn_in(window, async move |this, cx| {
            let listed = match provider::find(&provider_id) {
                Some(provider) => {
                    provider
                        .available(
                            cation_core::net::client::get(),
                            &game_dir,
                            &HostInfo::detect(),
                        )
                        .await
                }
                None => OfferList {
                    offers: Vec::new(),
                    failed: true,
                },
            };
            let _ = cx.update(|window, app| {
                let _ = this.update(app, |this, cx| {
                    // Switching twice leaves the first request in flight;
                    // only the newest answer may replace the list.
                    if this.generation != generation {
                        return;
                    }
                    if listed.is_unavailable() {
                        // A failed load replaces the list, so clear the flag.
                        this.list
                            .update(cx, |state, _| state.delegate_mut().loading = false);
                        this.load = LoadState::Failed("cannot load runtimes".to_owned());
                    } else {
                        let rows = listed
                            .offers
                            .into_iter()
                            .map(|offer| JavaRow {
                                label: label(&offer),
                                offer,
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
                    // A runtime removed elsewhere leaves no install to report.
                    if let Status::Done { id, .. } = &this.status
                        && !this
                            .list
                            .read(cx)
                            .delegate()
                            .all
                            .iter()
                            .any(|row| &row.offer.id == id && row.offer.installed)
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
        let provider_id = self.provider.clone();
        let id = row.offer.id.clone();
        let name = row.label.clone();
        // A build for another architecture runs through an emulation layer.
        let downgraded = !row.offer.native;
        self.status = Status::Working {
            percent: 0.,
            speed: 0.,
            eta: None,
        };
        cx.notify();

        let host = HostInfo::detect();
        self.install_task = cx.spawn_in(window, async move |this, cx| {
            let (sender, receiver) = smol::channel::unbounded::<InstallProgress>();
            let sender = std::sync::Arc::new(sender);
            let progress_sink: OnProgress = std::sync::Arc::new(move |done, total| {
                let _ = sender.try_send(InstallProgress {
                    stage: InstallStage::Runtime,
                    done,
                    total,
                });
            });
            let install = async move {
                match provider::find(&provider_id) {
                    Some(provider) => {
                        provider
                            .install(
                                cation_core::net::client::get(),
                                &game_dir,
                                &row.offer,
                                &host,
                                Some(progress_sink),
                            )
                            .await
                    }
                    None => Err(cation_core::net::ApiError::Other(
                        "unknown provider".to_owned(),
                    )),
                }
            };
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
                        div()
                            .w(px(160.))
                            .h_8()
                            .child(Select::new(&self.provider_state).placeholder("Provider")),
                    )
                    .child(
                        Button::new("open-runtime-folder")
                            .icon(IconName::FolderOpen)
                            .tooltip("Open runtimes folder")
                            .on_click(cx.listener(|this, _, _, cx| {
                                // The folder exists only after an install.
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
                            .loading(matches!(self.load, LoadState::Loading))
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
        // A known total gets the bar above; an unknown wait gets the spinner.
        let (status_line, in_progress) = match &self.status {
            Status::Idle => match &self.load {
                LoadState::Loading => ("Loading runtimes...".to_owned(), true),
                // The failure is shown in place of the list.
                LoadState::Failed(_) => (String::new(), false),
                _ => (
                    match selected {
                        Some(row) => format!("{} {}", row.label, format_size(row.offer.size)),
                        None => String::new(),
                    },
                    false,
                ),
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
                (line, false)
            }
            Status::Done {
                label, downgraded, ..
            } => {
                if *downgraded {
                    (
                        format!(
                            "{label} installed · this system has no native build, so the x64 one was used"
                        ),
                        false,
                    )
                } else {
                    (format!("{label} installed"), false)
                }
            }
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
                        this.child(
                            Progress::new("java-install-progress")
                                .value(percent)
                                .w_full(),
                        )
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
                Button::new("install-java")
                    .primary()
                    .icon(IconName::HardDrive)
                    .label(if selected.is_some_and(|row| row.offer.installed) {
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
    use super::{JavaDownloadList, JavaRow, label};
    use cation_core::java::major_of;
    use cation_core::java::provider::Offer;

    fn offer(id: &str, version: &str) -> Offer {
        Offer {
            id: id.to_owned(),
            major: major_of(version).unwrap_or(0),
            version: version.to_owned(),
            size: 0,
            native: true,
            installed: false,
            reference: id.to_owned(),
        }
    }

    fn rows() -> Vec<JavaRow> {
        vec![
            JavaRow {
                label: "Java 21".to_owned(),
                offer: offer("java-runtime-delta", "21.0.13.1-1"),
            },
            JavaRow {
                label: "Java 8".to_owned(),
                offer: offer("jre-legacy", "8u202"),
            },
        ]
    }

    fn ids(list: &JavaDownloadList) -> Vec<String> {
        list.visible
            .iter()
            .map(|row| row.offer.id.clone())
            .collect()
    }

    #[test]
    fn labels_come_from_the_version_the_offer_carries() {
        assert_eq!(
            label(&offer("java-runtime-delta", "21.0.13.1-1")),
            "Java 21"
        );
        assert_eq!(label(&offer("jre-legacy", "8u202")), "Java 8");
        // A component renamed to a newer Java keeps reporting the truth.
        assert_eq!(label(&offer("java-runtime-delta", "22.0.1-1")), "Java 22");
    }

    #[test]
    fn a_version_without_a_release_falls_back_to_the_id() {
        assert_eq!(label(&offer("weird-build", "not a version")), "weird-build");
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
    fn an_install_marks_the_offer() {
        let mut list = JavaDownloadList::new();
        list.set_rows(rows());
        list.set_installed("java-runtime-delta");
        let row = list
            .all
            .iter()
            .find(|row| row.offer.id == "java-runtime-delta")
            .unwrap();
        assert!(row.offer.installed);
        assert!(!list.all[1].offer.installed);
    }
}

//! Download tab: vanilla versions from the Mojang manifest, installed into the
//! game directory with a progress line.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::list::{List, ListDelegate, ListItem, ListState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use cation_core::config::AppConfig;
use cation_core::launcher::{
    HostInfo, InstallProgress, InstallStage, install_remote, is_installed, minecraft_path,
};
use cation_core::net::minecraft::version_manifest;
use cation_core::net::runtime;

use super::shared::LoadState;

/// One row of the version list.
#[derive(Debug, Clone)]
pub struct VersionRow {
    pub id: String,
    pub kind: VersionKind,
    pub released: String,
    /// Whether the version is already fully installed.
    pub installed: bool,
}

/// Version kind, refined from the manifest `type` where that is too coarse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionKind {
    Release,
    Snapshot,
    /// Pre-release or release candidate; the manifest calls these snapshots.
    Prerelease,
    /// Joke update; the manifest calls these snapshots too.
    AprilFools,
    OldBeta,
    OldAlpha,
}

impl VersionKind {
    /// Classifies a manifest entry.
    ///
    /// The manifest labels every pre-release and joke update `snapshot`, so the
    /// id and release date are what separate them.
    fn classify(id: &str, kind: &str, released: &jiff::Timestamp) -> Self {
        match kind {
            "release" => Self::Release,
            "old_beta" => Self::OldBeta,
            "old_alpha" => Self::OldAlpha,
            _ if is_april_fools(id, released) => Self::AprilFools,
            _ if is_prerelease(id) || is_bare_version(id) => Self::Prerelease,
            _ => Self::Snapshot,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Release => "Release",
            Self::Snapshot => "Snapshot",
            Self::Prerelease => "Pre-release",
            Self::AprilFools => "April Fools",
            Self::OldBeta => "Old Beta",
            Self::OldAlpha => "Old Alpha",
        }
    }
}

/// Joke updates the date rule misses. `1.RV-Pre1` is the only one: Mojang
/// released it on March 31, 2016, a day early.
const APRIL_FOOLS_IDS: &[&str] = &["1.rv-pre1"];

/// Time zone the joke updates are dated in, that of Mojang's Stockholm studio.
const PUBLISHER_TZ: &str = "Europe/Stockholm";

/// Whether a version is a joke update: published on April 1 in the publisher's
/// time zone, or listed above. Only snapshots qualify, since a real release can
/// share the date.
fn is_april_fools(id: &str, released: &jiff::Timestamp) -> bool {
    if APRIL_FOOLS_IDS.contains(&id.to_lowercase().as_str()) {
        return true;
    }
    // Unreadable zone data is not worth failing a version classification over:
    // every joke update is well clear of the date boundary in UTC.
    match released.in_tz(PUBLISHER_TZ) {
        Ok(local) => local.month() == 4 && local.day() == 1,
        Err(_) => released.strftime("%m-%d").to_string() == "04-01",
    }
}

/// Whether an id is a bare `x.y[.z]` number with no suffix.
///
/// A snapshot-shaped entry that spells nothing but a version number is a build
/// of that release: `1.6` came three days before `1.6.1`. Real snapshots carry
/// a week or a `-snapshot-N` suffix, so they never look like this.
fn is_bare_version(id: &str) -> bool {
    id.split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && id.contains('.')
}

/// Whether an id names a pre-release or release candidate.
///
/// Three shapes exist: `1.21.11-rc3`, `26.4-pre-2`, and the space-separated
/// `1.14.2 Pre-Release 4`. Each is a `pre`/`rc` marker carrying one number,
/// either attached or as the next token once the id is split on punctuation.
fn is_prerelease(id: &str) -> bool {
    let lowered = id.to_lowercase();
    let tokens: Vec<&str> = lowered
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    tokens.iter().enumerate().any(|(ix, token)| {
        // `rc3` and `pre4` carry the number directly.
        for marker in ["pre", "rc"] {
            if let Some(digits) = token.strip_prefix(marker)
                && !digits.is_empty()
            {
                return digits.chars().all(|c| c.is_ascii_digit());
            }
        }
        let rest = match *token {
            // `Pre-Release` spells the suffix out.
            "pre" => match tokens.get(ix + 1) {
                Some(&"release") => &tokens[ix + 2..],
                _ => &tokens[ix + 1..],
            },
            "rc" => &tokens[ix + 1..],
            _ => return false,
        };
        rest.len() == 1 && rest[0].chars().all(|c| c.is_ascii_digit())
    })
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
}

impl VersionList {
    fn new() -> Self {
        Self {
            all: Vec::new(),
            visible: Vec::new(),
            selected: None,
            query: String::new(),
            filter: Filter::default(),
        }
    }

    fn set_rows(&mut self, rows: Vec<VersionRow>) {
        self.all = rows;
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

    /// Re-reads which versions are on disk, rebuilding the visible rows.
    ///
    /// Only `all` is probed; `apply` then derives `visible` from it, so each
    /// version costs one stat rather than two.
    fn refresh_installed(&mut self, game_dir: &std::path::Path) {
        for row in &mut self.all {
            row.installed = is_installed(game_dir, &row.id);
        }
        self.apply();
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
                                .when(row.installed, |this| {
                                    this.child(
                                        Label::new("Installed")
                                            .text_xs()
                                            .text_color(cx.theme().success),
                                    )
                                })
                                .child(Tag::new().child(Label::new(row.kind.label()).text_xs()))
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

/// Download rate over a sliding window. Bytes restart at zero per stage, so the
/// window does too.
#[derive(Debug, Clone, Default)]
struct Rate {
    samples: VecDeque<(Instant, u64)>,
}

impl Rate {
    const WINDOW: Duration = Duration::from_secs(3);

    fn begin(&mut self, now: Instant) {
        self.samples.clear();
        self.samples.push_back((now, 0));
    }

    /// Bytes per second since the oldest sample still inside the window.
    fn record(&mut self, done: u64, now: Instant) -> f64 {
        self.samples.push_back((now, done));
        while self.samples.len() > 2 {
            let Some(&(oldest, _)) = self.samples.front() else {
                break;
            };
            if now.duration_since(oldest) > Self::WINDOW {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        let Some(&(oldest, start)) = self.samples.front() else {
            return 0.;
        };
        let elapsed = now.duration_since(oldest).as_secs_f64();
        if elapsed <= 0. {
            return 0.;
        }
        #[allow(clippy::cast_precision_loss)] // byte counts stay below 2^52
        let bytes = done.saturating_sub(start) as f64;
        bytes / elapsed
    }
}

/// Time still needed at this rate, or `None` when the rate is unusable.
fn remaining(total: u64, done: u64, speed: f64) -> Option<Duration> {
    if speed <= 0. || done >= total {
        return None;
    }
    #[allow(clippy::cast_precision_loss)] // byte counts stay below 2^52
    let pending = (total - done) as f64;
    Some(Duration::from_secs_f64(pending / speed))
}

/// A speed in binary units.
fn format_speed(bytes_per_second: f64) -> String {
    const UNITS: [&str; 4] = ["B/s", "KB/s", "MB/s", "GB/s"];
    let mut value = bytes_per_second.max(0.);
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// A remaining time as a short label.
fn format_remaining(remaining: Duration) -> String {
    let secs = remaining.as_secs();
    if secs >= 3600 {
        format!("{}h {}m left", secs / 3600, secs % 3600 / 60)
    } else if secs >= 60 {
        format!("{}m {}s left", secs / 60, secs % 60)
    } else {
        format!("{secs}s left")
    }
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

    /// Loads the manifest and marks what is already installed.
    pub fn reload(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.load = LoadState::Loading;
        cx.notify();
        let game_dir = self.game_dir.clone();
        self.reload_task = cx.spawn_in(window, async move |this, cx| {
            let result = runtime::run(async move {
                let manifest = version_manifest().await?;
                Ok(manifest
                    .versions
                    .iter()
                    .map(|info| VersionRow {
                        installed: is_installed(&game_dir, &info.id),
                        id: info.id.clone(),
                        kind: VersionKind::classify(&info.id, &info.kind, &info.release_time),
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
                        Err(err) => this.load = LoadState::Failed(err.to_string()),
                    }
                    cx.notify();
                });
            });
        });
    }

    /// Re-checks which versions are on disk, keeping the list and filter.
    ///
    /// Falls back to a full load while the manifest is unavailable.
    pub fn refresh_installed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let loaded = self.list.read(cx).delegate().all.is_empty();
        if !matches!(self.load, LoadState::Loaded) || loaded {
            self.reload(window, cx);
            return;
        }
        let game_dir = self.game_dir.clone();
        self.list.update(cx, |state, cx| {
            state.delegate_mut().refresh_installed(&game_dir);
            let selected = state.delegate().selected.map(IndexPath::new);
            state.set_selected_index(selected, window, cx);
            cx.notify();
        });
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
                game_dir.clone(),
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
                                state.delegate_mut().refresh_installed(&game_dir);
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
                            .disabled(matches!(self.load, LoadState::Loading))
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
        let status_line = match &self.status {
            Status::Idle => match &self.load {
                LoadState::Loading => "Loading versions...".to_owned(),
                LoadState::Failed(err) => format!("Cannot load versions: {err}"),
                _ => match selected {
                    Some(row) => format!("{} ({})", row.id, row.released),
                    None => format!("{count} versions"),
                },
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
                line
            }
            Status::Done { id } => format!("{id} installed"),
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
                        this.child(Progress::new("install-progress").value(percent).w_full())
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
    use super::{
        Channel, Filter, Rate, VersionKind, VersionList, VersionRow, format_remaining,
        format_speed, remaining,
    };

    fn version(id: &str, kind: VersionKind, installed: bool) -> VersionRow {
        VersionRow {
            id: id.to_owned(),
            kind,
            released: "2024-01-01".to_owned(),
            installed,
        }
    }

    fn sample() -> Vec<VersionRow> {
        vec![
            version("1.21.4", VersionKind::Release, false),
            version("24w44a", VersionKind::Snapshot, false),
            version("b1.7.3", VersionKind::OldBeta, false),
            version("a1.2.6", VersionKind::OldAlpha, false),
        ]
    }

    fn ids(list: &VersionList) -> Vec<String> {
        list.visible.iter().map(|row| row.id.clone()).collect()
    }

    fn at(date: &str) -> jiff::Timestamp {
        date.parse().unwrap()
    }

    fn kind_of(id: &str, released: &str) -> VersionKind {
        VersionKind::classify(id, "snapshot", &at(released))
    }

    #[test]
    fn a_bare_version_number_counts_as_a_pre_release() {
        // Shipped three days before 1.6.1, under a plain id.
        assert_eq!(
            kind_of("1.6", "2013-06-25T13:08:56Z"),
            VersionKind::Prerelease
        );
        assert_eq!(
            kind_of("1.7.1", "2013-10-23T00:00:00Z"),
            VersionKind::Prerelease
        );
    }

    #[test]
    fn snapshots_never_look_like_a_bare_version() {
        assert_eq!(
            kind_of("20w14a", "2020-04-02T14:28:06Z"),
            VersionKind::Snapshot
        );
        assert_eq!(
            kind_of("26.4-snapshot-10", "2026-11-17T00:00:00Z"),
            VersionKind::Snapshot
        );
        assert_eq!(
            kind_of("13w12~", "2013-03-19T00:00:00Z"),
            VersionKind::Snapshot
        );
    }

    #[test]
    fn a_real_release_keeps_its_type() {
        // The type check runs first, so a bare id never overrides it.
        assert_eq!(
            VersionKind::classify("1.21", "release", &at("2024-06-13T00:00:00Z")),
            VersionKind::Release
        );
    }

    #[test]
    fn pre_releases_are_told_apart_from_snapshots() {
        assert_eq!(
            kind_of("1.21.11-rc3", "2025-12-02T00:00:00Z"),
            VersionKind::Prerelease
        );
        assert_eq!(
            kind_of("26.4-pre-2", "2026-11-27T00:00:00Z"),
            VersionKind::Prerelease
        );
        assert_eq!(
            kind_of("1.14.2 Pre-Release 4", "2019-05-22T00:00:00Z"),
            VersionKind::Prerelease
        );
        assert_eq!(
            kind_of("25w14a", "2025-04-02T00:00:00Z"),
            VersionKind::Snapshot
        );
        assert_eq!(
            kind_of("26.4-snapshot-10", "2026-11-17T00:00:00Z"),
            VersionKind::Snapshot
        );
    }

    #[test]
    fn april_fools_are_recognised_by_date_and_by_id() {
        // Released on April 1 UTC.
        assert_eq!(
            kind_of("24w14potato", "2024-04-01T12:00:00Z"),
            VersionKind::AprilFools
        );
        // Released a day early, so the id has to carry it.
        assert_eq!(
            kind_of("1.RV-Pre1", "2016-03-31T16:18:53Z"),
            VersionKind::AprilFools
        );
        // A nearby snapshot is not a joke update.
        assert_eq!(
            kind_of("20w14a", "2020-04-02T14:28:06Z"),
            VersionKind::Snapshot
        );
        assert_eq!(
            kind_of("21w13a", "2021-03-31T16:17:46Z"),
            VersionKind::Snapshot
        );
    }

    #[test]
    fn april_first_is_read_in_stockholm_time() {
        // 22:30 UTC on March 31 is already April 1 in Stockholm (CEST).
        assert_eq!(
            kind_of("26w99z", "2026-03-31T22:30:00Z"),
            VersionKind::AprilFools
        );
        // 22:30 UTC on April 1 is already April 2 there.
        assert_eq!(
            kind_of("26w99y", "2026-04-01T22:30:00Z"),
            VersionKind::Snapshot
        );
    }

    #[test]
    fn a_real_release_on_april_first_stays_a_release() {
        assert_eq!(
            VersionKind::classify("26.1.1", "release", &at("2026-04-01T09:06:36Z")),
            VersionKind::Release
        );
    }

    #[test]
    fn old_versions_keep_their_manifest_type() {
        assert_eq!(
            VersionKind::classify("b1.7.3", "old_beta", &at("2011-07-08T00:00:00Z")),
            VersionKind::OldBeta
        );
        assert_eq!(
            VersionKind::classify("a1.2.6", "old_alpha", &at("2010-12-03T00:00:00Z")),
            VersionKind::OldAlpha
        );
        // The type wins over the id shape.
        assert_eq!(
            VersionKind::classify("b1.2", "old_beta", &at("2011-07-08T00:00:00Z")),
            VersionKind::OldBeta
        );
    }

    #[test]
    fn the_rate_averages_over_the_window() {
        let mut rate = Rate::default();
        let start = std::time::Instant::now();
        rate.begin(start);
        // 1 MB over one second.
        let speed = rate.record(1024 * 1024, start + std::time::Duration::from_secs(1));
        assert!((speed - 1024. * 1024.).abs() < 1., "got {speed}");
    }

    #[test]
    fn the_rate_starts_at_zero_and_ignores_a_stalled_clock() {
        let mut rate = Rate::default();
        let start = std::time::Instant::now();
        rate.begin(start);
        assert!(rate.record(0, start) < 1.);
    }

    #[test]
    fn remaining_needs_a_known_rate() {
        assert!(remaining(100, 0, 0.).is_none());
        assert!(remaining(100, 100, 10.).is_none(), "already finished");
        let eta = remaining(100, 40, 10.).expect("a rate gives an estimate");
        assert_eq!(eta.as_secs(), 6);
    }

    #[test]
    fn speeds_and_times_read_as_short_labels() {
        assert_eq!(format_speed(512.), "512 B/s");
        assert_eq!(format_speed(1536.), "1.5 KB/s");
        assert_eq!(format_speed(5. * 1024. * 1024.), "5.0 MB/s");
        assert_eq!(
            format_remaining(std::time::Duration::from_secs(45)),
            "45s left"
        );
        assert_eq!(
            format_remaining(std::time::Duration::from_secs(125)),
            "2m 5s left"
        );
        assert_eq!(
            format_remaining(std::time::Duration::from_secs(3730)),
            "1h 2m left"
        );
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
    fn installed_versions_stay_listed() {
        let mut list = VersionList::new();
        list.set_rows(sample());
        list.refresh_installed(std::path::Path::new("/nonexistent"));
        assert_eq!(list.visible.len(), 4, "the flag does not filter rows");
        assert!(list.visible.iter().all(|row| !row.installed));
    }

    #[test]
    fn refreshing_installed_keeps_the_filter_and_selection() {
        let mut list = VersionList::new();
        list.set_rows(sample());
        list.set_filter(Filter {
            channel: Channel::Snapshot,
        });
        list.selected = Some(0);
        list.refresh_installed(std::path::Path::new("/nonexistent"));
        assert_eq!(ids(&list), ["24w44a"], "the channel still applies");
        assert_eq!(
            list.selected_row().map(|row| row.id.as_str()),
            Some("24w44a"),
            "the selection survives the rebuild"
        );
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
    fn the_selection_survives_a_filter_change() {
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

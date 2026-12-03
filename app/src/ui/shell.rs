//! Main window: a tab bar switching between the Home, Java and Download views.

use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::*;
use gpui_kit::*;

use cation_core::config::AppConfig;
use cation_core::launcher::minecraft_path;

use super::download::DownloadView;
use super::home::HomeView;
use super::instances::InstancesView;
use super::java::JavaView;
use super::java_download::JavaDownloadView;
use super::shared::{JavaRevision, RunRegistry};

/// Opens the centered 960x540 main window.
pub fn open_home_window(cx: &mut App) {
    cx.set_global(RunRegistry::default());
    cx.set_global(JavaRevision::default());
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(960.), px(540.)), cx)),
        // The Java tab needs room for a list beside its details pane.
        window_min_size: Some(size(px(720.), px(420.))),
        titlebar: Some(TitlebarOptions {
            title: Some("Cation Launcher".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| ShellView::new(window, cx))
    })
    .expect("failed to open window");
    cx.activate(true);
}

/// Tabs, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TabKind {
    Home,
    Instances,
    Download,
    Java,
    JavaDownload,
}

const TABS: &[(TabKind, &str)] = &[
    (TabKind::Home, "Home"),
    (TabKind::Instances, "Instances"),
    (TabKind::Download, "Download"),
    (TabKind::Java, "Java"),
    (TabKind::JavaDownload, "Java Download"),
];

pub struct ShellView {
    active: TabKind,
    home: Entity<HomeView>,
    instances: Entity<InstancesView>,
    java: Entity<JavaView>,
    java_download: Entity<JavaDownloadView>,
    download: Entity<DownloadView>,
    _subscriptions: Vec<Subscription>,
}

impl ShellView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = AppConfig::load();
        let game_dir = config.minecraft_path.clone().unwrap_or_else(minecraft_path);
        let home = cx.new(|cx| HomeView::new(config.clone(), window, cx));
        let instances = cx.new(|cx| InstancesView::new(game_dir.clone(), window, cx));
        let java = cx.new(|cx| JavaView::new(game_dir.clone(), window, cx));
        let java_download = cx.new(|cx| JavaDownloadView::new(game_dir, window, cx));
        let download = cx.new(|cx| DownloadView::new(&config, window, cx));

        let mut subscriptions = Vec::new();
        // Follow the system light/dark appearance, including runtime changes.
        Theme::change(ThemeMode::from(window.appearance()), None, cx);
        subscriptions.push(window.observe_window_appearance(|window, cx| {
            Theme::change(ThemeMode::from(window.appearance()), None, cx);
        }));

        Self {
            active: TabKind::Home,
            home,
            instances,
            java,
            java_download,
            download,
            _subscriptions: subscriptions,
        }
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((kind, _)) = TABS.get(index) else {
            return;
        };
        self.active = *kind;
        // Refresh on entry: the game directory may have changed while the other
        // tab was showing, in particular after an install.
        match kind {
            TabKind::Home => self.home.update(cx, |view, cx| {
                view.reload_instances(window, cx);
                view.refresh_java(window, cx);
            }),
            TabKind::Instances => self
                .instances
                .update(cx, |view, cx| view.reload(window, cx)),
            TabKind::Java => self.java.update(cx, |view, cx| view.refresh(window, cx)),
            TabKind::JavaDownload => self
                .java_download
                .update(cx, |view, cx| view.refresh(window, cx)),
            TabKind::Download => self
                .download
                .update(cx, |view, cx| view.refresh(window, cx)),
        }
        cx.notify();
    }
}

impl Render for ShellView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = TABS
            .iter()
            .position(|(kind, _)| *kind == self.active)
            .unwrap_or(0);
        let tabs: Vec<Tab> = TABS
            .iter()
            .map(|(_, label)| Tab::new().label(*label))
            .collect();

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .w_full()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .px_4()
                    .pt_2()
                    .child(
                        TabBar::new("shell-tabs")
                            .underline()
                            .selected_index(selected)
                            .children(tabs)
                            .on_click(cx.listener(|this, index, window, cx| {
                                this.select(*index, window, cx);
                            })),
                    ),
            )
            .child(div().flex_1().min_h_0().w_full().child(match self.active {
                TabKind::Home => self.home.clone().into_any_element(),
                TabKind::Instances => self.instances.clone().into_any_element(),
                TabKind::Java => self.java.clone().into_any_element(),
                TabKind::JavaDownload => self.java_download.clone().into_any_element(),
                TabKind::Download => self.download.clone().into_any_element(),
            }))
    }
}

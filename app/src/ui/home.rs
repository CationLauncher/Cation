//! Home tab.
//!
//! Provides Java / instance / account selection, offline username input, login and
//! launch controls, and the device code and profile display.

use cation_core::config::AppConfig;
use cation_core::models::{MinecraftProfile, UserType};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use cation_core::java::JavaInstallation;
use cation_core::launcher::{
    HostInfo, InstanceInfo, LaunchRequest, discover_instances, launch as launch_game,
    minecraft_path,
};
use cation_core::net::auth::{self, LoginState};

use super::shared::{JavaRevision, LoadState, RunRegistry, SelectItem, tag, working};
use super::version::{VersionKind, kind_of};

/// Home view state. Async results call `cx.notify()` after updating.
pub struct HomeView {
    config: AppConfig,

    java_state: Entity<SelectState<Vec<SelectItem>>>,
    instance_state: Entity<SelectState<Vec<InstanceItem>>>,
    user_type_state: Entity<SelectState<Vec<SelectItem>>>,
    username_state: Entity<InputState>,

    java_versions: Vec<JavaInstallation>,
    game_instances: Vec<InstanceInfo>,
    user_type: UserType,
    username: String,

    login_state: LoginState,
    java_load: LoadState,
    launch_state: LoadState,
    /// Whether an instance scan is in flight. A scan has no failure to report:
    /// an unreadable game directory is an empty list.
    instances_loading: bool,
    /// Device-code verification URL already opened in the browser.
    opened_device_uri: Option<String>,
    /// Revision the Java list was detected at.
    java_revision: u32,

    _subscriptions: Vec<Subscription>,
    instance_task: Task<()>,
    java_task: Task<()>,
    login_task: Task<()>,
    launch_task: Task<()>,
}

impl HomeView {
    pub fn new(config: AppConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let java_state = cx.new(|cx| SelectState::new(Vec::<SelectItem>::new(), None, window, cx));
        let instance_state =
            cx.new(|cx| SelectState::new(Vec::<InstanceItem>::new(), None, window, cx));
        let user_type_state = cx.new(|cx| {
            SelectState::new(
                vec![
                    SelectItem::new(UserType::Msa.as_arg(), UserType::Msa.display()),
                    SelectItem::new(UserType::Legacy.as_arg(), UserType::Legacy.display()),
                ],
                Some(IndexPath::default()),
                window,
                cx,
            )
        });
        let username_state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Username")
                .default_value("shatyuka")
        });

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &username_state,
            window,
            |this, state, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.username = state.read(cx).value().to_string();
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &user_type_state,
            window,
            |this, state, _event: &SelectEvent<Vec<SelectItem>>, _, cx| {
                let selected = state.read(cx).selected_value().cloned();
                this.user_type = match selected.as_deref() {
                    Some("msa") => UserType::Msa,
                    _ => UserType::Legacy,
                };
                cx.notify();
            },
        ));

        let mut view = Self {
            config,
            java_state,
            instance_state,
            user_type_state,
            username_state,
            java_versions: Vec::new(),
            game_instances: Vec::new(),
            user_type: UserType::Msa,
            username: "shatyuka".to_owned(),
            login_state: LoginState::Idle,
            java_load: LoadState::Loading,
            launch_state: LoadState::Idle,
            instances_loading: true,
            opened_device_uri: None,
            java_revision: cx.global::<JavaRevision>().get(),
            _subscriptions: subscriptions,
            instance_task: Task::ready(()),
            java_task: Task::ready(()),
            login_task: Task::ready(()),
            launch_task: Task::ready(()),
        };
        view.reload_instances(window, cx);
        view.start_java_probe(window, cx);
        view
    }

    /// Re-scans the game directory, keeping the current selection when it still
    /// exists. Called when the download tab may have installed a version.
    ///
    /// The scan reads a version JSON per instance, so it runs off the UI thread.
    pub fn reload_instances(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self
            .config
            .minecraft_path
            .clone()
            .unwrap_or_else(minecraft_path);
        self.instances_loading = true;
        cx.notify();
        self.instance_task = cx.spawn_in(window, async move |this, cx| {
            let instances = cx
                .background_spawn(async move { discover_instances(&root) })
                .await;
            let _ = cx.update(|window, app| {
                let _ = this.update(app, |this, cx| this.set_instances(instances, window, cx));
            });
        });
    }

    fn set_instances(
        &mut self,
        instances: Vec<InstanceInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.instances_loading = false;
        cx.notify();
        // An unchanged scan leaves the picker, and its selection, alone.
        if instances == self.game_instances {
            return;
        }
        let items = instances.iter().map(InstanceItem::new).collect();
        let has_instances = !instances.is_empty();
        self.game_instances = instances;
        self.instance_state.update(cx, |state, cx| {
            // `set_items` keeps a selection the new list still holds.
            state.set_items(items, window, cx);
            // The newest instance is the one nobody has to scroll to find.
            if has_instances && state.selected_index(cx).is_none() {
                state.set_selected_index(Some(IndexPath::default()), window, cx);
            }
        });
    }

    /// Probes again when a runtime was installed or removed elsewhere.
    pub fn refresh_java(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.java_revision == cx.global::<JavaRevision>().get() {
            return;
        }
        self.start_java_probe(window, cx);
    }

    /// Java detection runs off the UI thread.
    fn start_java_probe(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.java_revision = cx.global::<JavaRevision>().get();
        let root = self
            .config
            .minecraft_path
            .clone()
            .unwrap_or_else(minecraft_path);
        self.java_task = cx.spawn_in(window, async move |this, cx| {
            let scan = cation_core::java::java_list(&root).await;
            let unavailable = scan.is_unavailable();
            let failed = scan.failed;
            let versions = scan.installations;
            let items: Vec<SelectItem> = versions
                .iter()
                .map(|java| {
                    SelectItem::new(
                        java.java_bin().display().to_string(),
                        format!("{} · {}", java.version, java.kind()),
                    )
                })
                .collect();
            let has_versions = !versions.is_empty();
            let _ = cx.update(|window, app| {
                let _ = this.update(app, |this, cx| {
                    this.java_state.update(cx, |state, cx| {
                        state.set_items(items, window, cx);
                        // A runtime that vanished took its selection with it,
                        // so the fallback belongs after `set_items`.
                        if has_versions && state.selected_index(cx).is_none() {
                            state.set_selected_index(Some(IndexPath::default()), window, cx);
                        }
                    });
                    this.java_versions = versions;
                    this.java_load = if unavailable {
                        LoadState::Failed(format!("{failed} probes failed"))
                    } else {
                        LoadState::Loaded
                    };
                    cx.notify();
                });
            });
        });
    }

    fn selected_java(&self, cx: &App) -> Option<&JavaInstallation> {
        let path = self.java_state.read(cx).selected_value()?.clone();
        self.java_versions
            .iter()
            .find(|java| java.java_bin().display().to_string() == path)
    }

    fn selected_instance(&self, cx: &App) -> Option<&InstanceInfo> {
        let path = self.instance_state.read(cx).selected_value()?.clone();
        self.game_instances
            .iter()
            .find(|instance| instance.path.display().to_string() == path)
    }

    fn login(&mut self, window: &Window, cx: &mut Context<Self>) {
        // A second click would start a second device-code flow.
        if matches!(
            self.login_state,
            LoginState::Polling | LoginState::WaitingForUser { .. }
        ) {
            return;
        }
        if !self.config.has_microsoft_client_id() {
            self.login_state = LoginState::Failed(format!(
                "{} is not configured",
                cation_core::config::ENV_MICROSOFT_CLIENT_ID
            ));
            cx.notify();
            return;
        }
        let client_id = self.config.microsoft_client_id.clone();
        let (sender, mut receiver) = tokio::sync::watch::channel(LoginState::Idle);
        self.login_state = LoginState::Polling;
        self.opened_device_uri = None;
        cx.notify();

        self.login_task = cx.spawn_in(window, async move |this, cx| {
            // Login and state pushing run concurrently.
            let refresh = smol::unblock(cation_core::credentials::load_refresh_token).await;
            let refresh_token = match refresh {
                Ok(token) => token,
                Err(err) => {
                    tracing::warn!("cannot read token cache: {err}");
                    None
                }
            };
            let login = auth::authenticate(
                cation_core::net::client::get(),
                &client_id,
                refresh_token.as_deref(),
                sender,
            );
            let push = async move {
                while receiver.changed().await.is_ok() {
                    let state = receiver.borrow().clone();
                    let device_uri = match &state {
                        auth::LoginState::WaitingForUser {
                            verification_uri, ..
                        } => Some(verification_uri.clone()),
                        _ => None,
                    };
                    let _ = cx.update(|_, app| {
                        if let Some(uri) = device_uri {
                            let should_open = this
                                .read_with(app, |view, _| {
                                    view.opened_device_uri.as_deref() != Some(uri.as_str())
                                })
                                .unwrap_or(false);
                            if should_open {
                                app.open_url(&uri);
                                let _ = this.update(app, |this, _| {
                                    this.opened_device_uri = Some(uri);
                                });
                            }
                        }
                        let _ = this.update(app, |this, cx| {
                            this.login_state = state;
                            cx.notify();
                        });
                    });
                }
            };
            let (login_result, ()) = smol::future::zip(login, push).await;
            match login_result {
                Ok(outcome) => {
                    if let Some(token) = outcome.refresh_token
                        && let Err(err) = smol::unblock(move || {
                            cation_core::credentials::save_refresh_token(&token)
                        })
                        .await
                    {
                        tracing::warn!("cannot save token cache: {err}");
                    }
                }
                Err(err) => tracing::warn!("login failed: {err}"),
            }
        });
    }

    fn start_game(&mut self, window: &Window, cx: &mut Context<Self>) {
        if matches!(self.launch_state, LoadState::Loading) {
            return;
        }
        let Some(java) = self.selected_java(cx).cloned() else {
            self.launch_state = LoadState::Failed("No Java version selected".to_owned());
            cx.notify();
            return;
        };
        let Some(instance) = self
            .selected_instance(cx)
            .map(|instance| instance.path.clone())
        else {
            self.launch_state = LoadState::Failed("No game instance selected".to_owned());
            cx.notify();
            return;
        };
        let run_registry = cx.global::<RunRegistry>().clone();
        if run_registry.is_running(&instance) {
            self.launch_state = LoadState::Failed("This instance is already running".to_owned());
            cx.notify();
            return;
        }
        let profile = match &self.login_state {
            LoginState::Succeeded { profile } => Some(profile.clone()),
            _ => None,
        };
        if self.user_type == UserType::Msa && profile.is_none() {
            self.launch_state = LoadState::Failed("Please log in first".to_owned());
            cx.notify();
            return;
        }
        let (username, user_id, access_token) = match profile {
            Some(MinecraftProfile {
                name,
                id,
                access_token,
            }) => (name, id, access_token),
            None => (self.username.clone(), String::new(), String::new()),
        };
        let user_type = self.user_type;
        let max_memory_mb = self.config.max_memory_mb;
        let game_dir = self.config.minecraft_path.clone();

        self.launch_state = LoadState::Loading;
        cx.notify();
        self.launch_task = cx.spawn_in(window, async move |this, cx| {
            let result: Result<(), String> = cx
                .background_spawn(async move {
                    let request = LaunchRequest {
                        instance: &instance,
                        java_bin: java.java_bin(),
                        game_dir: game_dir.as_deref(),
                        username: &username,
                        user_type,
                        user_id: &user_id,
                        access_token: &access_token,
                        max_memory_mb,
                    };
                    let child = launch_game(&request, &HostInfo::detect())
                        .map_err(|err| err.to_string())?;
                    run_registry.register(instance, child);
                    Ok(())
                })
                .await;
            let _ = cx.update(|_, app| {
                let _ = this.update(app, |this, cx| {
                    this.launch_state = match result {
                        Ok(()) => LoadState::Loaded,
                        Err(err) => LoadState::Failed(err),
                    };
                    cx.notify();
                });
            });
        });
    }

    fn status(&self) -> (String, bool) {
        status_line(&self.java_load, &self.launch_state)
    }

    /// The account row: login, the device code and its fallback link.
    fn render_login(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = matches!(
            self.login_state,
            LoginState::Polling | LoginState::WaitingForUser { .. }
        );
        let mut row = h_flex().gap_2().child(
            Button::new("login")
                .label("Login")
                .loading(busy)
                .on_click(cx.listener(|this, _, window, cx| this.login(window, cx))),
        );
        match &self.login_state {
            // The button is already spinning.
            LoginState::Polling => {
                row = row.child(
                    Label::new("Waiting for Microsoft login...")
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .into_any_element(),
                );
            }
            LoginState::WaitingForUser { user_code, .. } => {
                row = row.child(Label::new(format!("Code: {user_code}")).into_any_element());
            }
            LoginState::Failed(err) => {
                row = row.child(Label::new(format!("Login failed: {err}")).into_any_element());
            }
            LoginState::Idle | LoginState::Succeeded { .. } => {}
        }
        // Manual fallback if the browser did not open.
        if let LoginState::WaitingForUser {
            verification_uri, ..
        } = &self.login_state
        {
            let uri = verification_uri.clone();
            row = row.child(
                Button::new("open-link")
                    .label("Open link")
                    .on_click(move |_, _, cx| cx.open_url(&uri)),
            );
        }
        div().h_8().child(row)
    }
}

/// The line under the controls: work in flight, or what failed.
///
/// Detection outranks a launch: nothing can be launched before it ends.
fn status_line(java_load: &LoadState, launch_state: &LoadState) -> (String, bool) {
    match java_load {
        LoadState::Loading => ("Detecting Java...".to_owned(), true),
        LoadState::Failed(err) => (format!("Java detection failed: {err}"), false),
        _ => match launch_state {
            LoadState::Loading => ("Starting game...".to_owned(), true),
            LoadState::Loaded => ("Game started".to_owned(), false),
            LoadState::Failed(err) => (err.clone(), false),
            LoadState::Idle => (String::new(), false),
        },
    }
}

/// A game instance in the picker: the directory name, with the kind of version
/// it holds as a tag.
#[derive(Debug, Clone, PartialEq, Eq)]
struct InstanceItem {
    value: String,
    name: String,
    kind: Option<VersionKind>,
}

impl InstanceItem {
    fn new(instance: &InstanceInfo) -> Self {
        Self {
            value: instance.path.display().to_string(),
            name: instance.name.clone(),
            kind: kind_of(&instance.name, &instance.kind, instance.released.as_ref()),
        }
    }

    fn kind_label(&self) -> &'static str {
        self.kind.map_or("", VersionKind::label)
    }
}

impl SearchableListItem for InstanceItem {
    type Value = String;

    fn title(&self) -> SharedString {
        self.name.clone().into()
    }

    /// The row: the name, with its kind beside it as a tag.
    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        h_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            // The name gives way first: the tag is short and has to stay whole.
            .child(
                Label::new(self.name.clone())
                    .font_medium()
                    .truncate()
                    .flex_1()
                    .min_w_0(),
            )
            .when_some(self.kind, |this, kind| {
                this.child(tag(kind.label(), kind.color(), cx))
            })
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }

    /// The name to type, or the kind: a row is also its tag.
    fn matches(&self, query: &str) -> bool {
        self.name.to_lowercase().contains(&query.to_lowercase())
            || self
                .kind_label()
                .to_lowercase()
                .contains(&query.to_lowercase())
    }
}

impl Render for HomeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let profile_name = match &self.login_state {
            LoginState::Succeeded { profile } => profile.name.clone(),
            _ => String::new(),
        };
        let is_offline = self.user_type == UserType::Legacy;
        let is_msa = self.user_type == UserType::Msa;
        let (status, status_busy) = self.status();
        let java_loading = matches!(self.java_load, LoadState::Loading);
        let launch_busy = matches!(self.launch_state, LoadState::Loading);
        // An empty picker with no hint reads as "no instances here".
        let instance_placeholder = if self.instances_loading {
            "Loading instances..."
        } else {
            "Game instance"
        };

        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .items_start()
            .text_color(cx.theme().foreground)
            // Select / Input render a `size_full()` outer element; wrapping each
            // in a fixed-height div keeps them from sharing the column height.
            .child(
                div()
                    .h_8()
                    .w_full()
                    // An empty picker with no hint reads as "no Java here".
                    .child(Select::new(&self.java_state).placeholder(if java_loading {
                        "Detecting Java..."
                    } else {
                        "Java"
                    })),
            )
            .child(
                div()
                    .h_8()
                    .w_full()
                    .child(Select::new(&self.instance_state).placeholder(instance_placeholder)),
            )
            .child(
                div()
                    .h_8()
                    .w_full()
                    .child(Select::new(&self.user_type_state).placeholder("Account type")),
            )
            .when(is_offline, |this| {
                this.child(
                    div()
                        .h_8()
                        .w_full()
                        .child(Input::new(&self.username_state).w_full()),
                )
            })
            .when(is_msa, |this| this.child(self.render_login(cx)))
            .child(
                div().h_8().child(
                    Button::new("start")
                        .primary()
                        .label("Start")
                        .loading(launch_busy)
                        // Nothing to start with until a runtime is found.
                        .disabled(java_loading)
                        .on_click(cx.listener(|this, _, window, cx| this.start_game(window, cx))),
                ),
            )
            .when(!status.is_empty(), |this| {
                this.child(if status_busy {
                    working(status.clone(), cx).into_any_element()
                } else {
                    Label::new(status.clone()).into_any_element()
                })
            })
            .when(!profile_name.is_empty(), |this| {
                this.child(Label::new(format!("Logged in as {profile_name}")))
            })
    }
}

#[cfg(test)]
mod tests {
    // `gpui::test` shadows the std attribute through the glob imports above.
    use std::path::PathBuf;

    use gpui_kit::component::searchable_list::SearchableListItem;

    use cation_core::launcher::InstanceHealth;

    use super::{InstanceInfo, InstanceItem, LoadState, status_line};

    fn instance(name: &str, kind: &str, released: Option<&str>) -> InstanceInfo {
        InstanceInfo {
            path: PathBuf::from("/game/versions").join(name),
            name: name.to_owned(),
            // Everything the picker can offer is launched from a healthy row.
            health: InstanceHealth::Ok,
            has_json: true,
            has_jar: true,
            kind: kind.to_owned(),
            released: released.map(|date| date.parse().unwrap()),
        }
    }

    #[test]
    fn an_instance_is_tagged_with_the_kind_its_document_names() {
        let release = InstanceItem::new(&instance("1.21", "release", Some("2024-06-13T10:00:00Z")));
        assert_eq!(release.kind_label(), "Release");
        let candidate = InstanceItem::new(&instance(
            "1.21.11-rc3",
            "snapshot",
            Some("2025-12-02T00:00:00Z"),
        ));
        assert_eq!(candidate.kind_label(), "Pre-release");
        // Nothing in the document says what kind this is, so the picker does not
        // guess on the user's behalf.
        let custom = InstanceItem::new(&instance("custom", "", None));
        assert_eq!(custom.kind, None);
        assert_eq!(custom.kind_label(), "");
    }

    #[test]
    fn an_instance_is_found_by_its_name_or_its_tag() {
        let release = InstanceItem::new(&instance("1.21", "release", Some("2024-06-13T10:00:00Z")));
        assert!(release.matches("1.2"));
        assert!(release.matches("rele"), "what a row shows is searchable");
        let custom = InstanceItem::new(&instance("custom", "", None));
        assert!(custom.matches("cust"));
        assert!(!custom.matches("rele"), "an untagged row has no kind");
    }

    #[test]
    fn detection_outranks_a_launch_while_both_run() {
        let (text, busy) = status_line(&LoadState::Loading, &LoadState::Loading);
        assert!(busy);
        assert_eq!(text, "Detecting Java...");
    }

    #[test]
    fn a_finished_launch_is_not_busy() {
        let (text, busy) = status_line(&LoadState::Loaded, &LoadState::Loaded);
        assert!(!busy, "a done launch must not keep a spinner turning");
        assert_eq!(text, "Game started");
    }

    #[test]
    fn a_failure_never_reads_as_work_in_flight() {
        let (text, busy) = status_line(&LoadState::Failed("boom".to_owned()), &LoadState::Idle);
        assert!(!busy);
        assert_eq!(text, "Java detection failed: boom");
    }
}

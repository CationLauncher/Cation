//! Cation application entry point.
//!
//! Initializes the app, calls `init(cx)`, then `open_window(...)`, which wraps the
//! view in a `Root` for dialogs, notifications, and menus.

mod ui;

use gpui_kit::*;

actions!(cation, [Quit]);

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let config = cation_core::config::AppConfig::load();
    if !config.has_microsoft_client_id() {
        tracing::warn!(
            "{} is not set; Microsoft login will be unavailable",
            cation_core::config::ENV_MICROSOFT_CLIENT_ID
        );
    }
    if !config.has_curseforge_api_key() {
        tracing::warn!(
            "{} is not set; CurseForge features will be unavailable",
            cation_core::config::ENV_CURSEFORGE_API_KEY
        );
    }

    // Initialize the client pool before any request so the API key takes effect.
    cation_core::net::client::init(&config.curseforge_api_key)?;

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        // macOS defaults to Explicit (closing the window leaves the app running).
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            gpui_kit::init(cx);
            set_app_menus(cx);
            ui::open_home_window(cx);
        });
    Ok(())
}

/// The application menu, and the shortcuts its items carry.
///
/// macOS routes Cmd+Q through this menu, and gpui freezes each accelerator into
/// the item as the menus are set — so the bindings have to come first.
fn set_app_menus(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    cx.on_action(|_: &Quit, cx: &mut App| cx.quit());
    cx.set_menus([Menu::new("Cation").items([MenuItem::action("Quit Cation", Quit)])]);
}

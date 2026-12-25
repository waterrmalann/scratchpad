//! The Scratchpad desktop application: GPUI window, views, theme and commands.
//!
//! All app code lives in this library so integration tests can drive the real views in a
//! headless GPUI test window; `main.rs` only calls [`run`].

/// The keys of a binding that uses the platform's command modifier: Ctrl on Windows and Linux,
/// Cmd on macOS. `secondary!("shift-s")` is `"ctrl-shift-s"` here. GPUI's `secondary-` prefix
/// needs the running app to resolve, and `KeyBinding::new` (no app at hand) rejects it.
macro_rules! secondary {
    ($keys:literal) => {{
        #[cfg(target_os = "macos")]
        let keys = concat!("cmd-", $keys);
        #[cfg(not(target_os = "macos"))]
        let keys = concat!("ctrl-", $keys);
        keys
    }};
}

pub mod a11y;
pub mod actions;
mod app;
pub mod app_window;
pub mod editor_pane;
pub mod editor_view;
pub mod file_dialogs;
pub mod find_bar;
pub mod go_to_line;
mod logging;
mod menu;
pub mod menu_bar;
pub mod middle_scroll;
pub mod notes;
mod scrollbar;
pub mod session;
pub mod settings;
pub mod settings_panel;
pub mod sidebar;
pub mod spelling;
pub mod status_bar;
pub mod text_input;
pub mod theme;
pub mod toast;
mod web_images;

pub use app::{Storage, init, open_file_argument, open_main_window, run};
pub use app_window::AppWindow;

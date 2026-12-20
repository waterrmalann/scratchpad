//! End-to-end tests of images from the web (ADR 0200): the per-document image mode, the status
//! bar's Images item and its menu, Settings > Images, and fetching, caching and revalidating
//! images from a small HTTP server on 127.0.0.1 that counts what it is asked. Nothing leaves the
//! machine.
//!
//! Fetching uses WinHTTP, so these tests run on Windows only.
#![cfg(windows)]

mod common;

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use common::{click, days_ago, write_note};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use scratchpad::AppWindow;
use scratchpad::actions::editor::ToggleSourceMode;
use scratchpad::actions::view::{ImagesDefault, ImagesNetworked, ImagesNone, ReloadImages};
use scratchpad::editor_view::EditorView;
use scratchpad::status_bar::Status;
use scratchpad_core::{Config, ImageMode};
use tempfile::TempDir;

// --- A local HTTP server ---

/// A tiny HTTP/1.1 server on 127.0.0.1: serves fixed files with an `ETag`, answers
/// `If-None-Match` with `304 Not Modified`, and counts what it was asked.
#[derive(Clone)]
struct Server {
    port: u16,
    state: Arc<Mutex<ServerState>>,
}

#[derive(Default)]
struct ServerState {
    /// Path -> (body, content type, ETag).
    files: HashMap<String, (Vec<u8>, &'static str, String)>,
    /// Path and status of every request answered, in order.
    log: Vec<(String, u16)>,
    changes: usize,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(ServerState::default()));
        let shared = state.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = shared.clone();
                thread::spawn(move || serve(stream, &state));
            }
        });
        Self { port, state }
    }

    /// Serves `body` at `path` with a new ETag.
    fn put(&self, path: &str, body: Vec<u8>, content_type: &'static str) {
        let mut state = self.state.lock().unwrap();
        state.changes += 1;
        let etag = format!("\"v{}\"", state.changes);
        state
            .files
            .insert(path.to_owned(), (body, content_type, etag));
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    /// The statuses of the requests for `path`, in order.
    fn answers(&self, path: &str) -> Vec<u16> {
        let state = self.state.lock().unwrap();
        state
            .log
            .iter()
            .filter(|(asked, _)| asked == path)
            .map(|(_, status)| *status)
            .collect()
    }

    fn requests(&self) -> usize {
        self.state.lock().unwrap().log.len()
    }
}

fn serve(mut stream: TcpStream, state: &Mutex<ServerState>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) => head.push(byte[0]),
            _ => return,
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut lines = head.split("\r\n");
    let path = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .unwrap_or("/")
        .to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let header = |name: &str| {
        headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    };
    // What the app must never send.
    assert!(header("cookie").is_none() && header("authorization").is_none());
    assert_eq!(header("user-agent"), Some("Scratchpad"));
    let mut state = state.lock().unwrap();
    let (status, response) = match state.files.get(&path) {
        Some((_, _, etag)) if header("if-none-match") == Some(etag.as_str()) => (
            304,
            format!("HTTP/1.1 304 Not Modified\r\nETag: {etag}\r\nConnection: close\r\n\r\n")
                .into_bytes(),
        ),
        Some((body, content_type, etag)) => {
            let mut response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
                 ETag: {etag}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            response.extend_from_slice(body);
            (200, response)
        }
        None => (
            404,
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        ),
    };
    state.log.push((path, status));
    drop(state);
    let _ = stream.write_all(&response);
    let _ = stream.flush();
}

// --- Helpers ---

/// The notes folder and the app's data folder, so that the app can be restarted on them.
struct Folders {
    notes: TempDir,
    data: TempDir,
}

impl Folders {
    fn new() -> Self {
        Self {
            notes: tempfile::tempdir().unwrap(),
            data: tempfile::tempdir().unwrap(),
        }
    }

    fn note(&self, title: &str, text: &str) -> PathBuf {
        write_note(self.notes.path(), title, text, days_ago(0, 9))
    }

    fn open<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (Entity<AppWindow>, &'a mut VisualTestContext) {
        let storage = common::storage(self.notes.path(), self.data.path());
        let (root, cx) = common::open_with(storage, cx);
        cx.simulate_resize(size(px(1100.), px(720.)));
        settle(cx);
        (root, cx)
    }

    fn config(&self) -> Config {
        Config::load(&self.data.path().join("config.json"))
    }

    fn cache(&self) -> PathBuf {
        self.data.path().join("image-cache")
    }
}

/// Lets the images asked for load, and the frames after them draw.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
    }
    cx.run_until_parked();
}

fn editor(root: &Entity<AppWindow>, cx: &mut VisualTestContext) -> Entity<EditorView> {
    common::editor(root, cx)
}

/// The URLs of the images from the web drawn in the last frame.
fn painted_web(root: &Entity<AppWindow>, cx: &mut VisualTestContext) -> Vec<String> {
    settle(cx);
    let editor = editor(root, cx);
    editor.read_with(cx, |editor, _| {
        editor
            .painted_web_images()
            .into_iter()
            .map(|(_, url)| url)
            .collect()
    })
}

fn status(root: &Entity<AppWindow>, cx: &mut VisualTestContext) -> Status {
    root.read_with(cx, |root, cx| {
        root.editor_pane()
            .read(cx)
            .status_bar()
            .read(cx)
            .status()
            .clone()
    })
}

fn images_item(root: &Entity<AppWindow>, cx: &mut VisualTestContext) -> Option<String> {
    status(root, cx).images
}

fn mode(root: &Entity<AppWindow>, cx: &mut VisualTestContext) -> ImageMode {
    let editor = editor(root, cx);
    editor.read_with(cx, |editor, _| editor.image_mode())
}

fn dispatch(action: impl gpui::Action, cx: &mut VisualTestContext) {
    cx.dispatch_action(action);
    settle(cx);
}

/// Saves the settings now, as quitting does.
fn save_settings(cx: &mut VisualTestContext) {
    cx.update(|_, cx| scratchpad::settings::save_now(cx));
}

/// Makes every copy in the cache due for revalidation, as if an hour had passed.
fn age_cache(dir: &Path) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            let mut meta: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            meta["checked"] = 0.into();
            fs::write(&path, serde_json::to_vec(&meta).unwrap()).unwrap();
        }
    }
}

/// A PNG of `width` × `height` pixels, encoded by hand (no compression).
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut raw = Vec::new();
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            raw.extend([(x * 255 / width) as u8, (y * 255 / height) as u8, 128, 255]);
        }
    }
    let mut zlib = vec![0x78, 0x01, 1];
    let len = raw.len() as u16;
    zlib.extend(len.to_le_bytes());
    zlib.extend((!len).to_le_bytes());
    zlib.extend(&raw);
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    zlib.extend(((b << 16) | a).to_be_bytes());
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 6, 0, 0, 0]);
    for (kind, data) in [(b"IHDR", header), (b"IDAT", zlib), (b"IEND", Vec::new())] {
        png.extend((data.len() as u32).to_be_bytes());
        let start = png.len();
        png.extend(kind);
        png.extend(&data);
        let mut crc = !0u32;
        for &byte in &png[start..] {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        png.extend((!crc).to_be_bytes());
    }
    png
}

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="teal"/></svg>"#;

/// A server with a PNG and an SVG, and a note showing both.
fn setup() -> (Server, Folders, PathBuf, String, String) {
    let server = Server::start();
    server.put("/pic.png", png(40, 20), "image/png");
    server.put("/logo.svg", SVG.as_bytes().to_vec(), "image/svg+xml");
    let (pic, logo) = (server.url("/pic.png"), server.url("/logo.svg"));
    let folders = Folders::new();
    let note = folders.note(
        "Trip",
        &format!("# Trip\n\n![pic]({pic})\n\n![logo]({logo})\n\nThe end."),
    );
    (server, folders, note, pic, logo)
}

// --- Tests ---

#[gpui::test]
fn nothing_is_fetched_unless_the_document_shows_networked_images(cx: &mut TestAppContext) {
    let (server, folders, _, _, _) = setup();
    let (root, cx) = folders.open(cx);

    // Local, the default: images from the web are links.
    assert_eq!(mode(&root, cx), ImageMode::Local);
    assert_eq!(
        images_item(&root, cx).as_deref(),
        Some("Images: Local (default)")
    );
    assert!(painted_web(&root, cx).is_empty());
    assert_eq!(server.requests(), 0);
    assert!(!status(&root, cx).reload_images);

    dispatch(ImagesNone, cx);
    assert_eq!(images_item(&root, cx).as_deref(), Some("Images: None"));
    assert!(painted_web(&root, cx).is_empty());
    assert_eq!(server.requests(), 0, "nothing is fetched with None either");
    // Reload images does nothing either.
    dispatch(ReloadImages, cx);
    assert_eq!(server.requests(), 0);
}

#[gpui::test]
fn networked_fetches_the_images_and_svgs_are_drawn(cx: &mut TestAppContext) {
    let (server, folders, _, pic, logo) = setup();
    let (root, cx) = folders.open(cx);

    dispatch(ImagesNetworked, cx);
    assert_eq!(images_item(&root, cx).as_deref(), Some("Images: Networked"));
    let mut painted = painted_web(&root, cx);
    painted.sort();
    let mut expected = vec![pic.clone(), logo.clone()];
    expected.sort();
    assert_eq!(painted, expected);
    assert_eq!(server.answers("/pic.png"), [200]);
    assert_eq!(server.answers("/logo.svg"), [200]);
    assert!(status(&root, cx).reload_images);

    // Back to Local: the images from the web go, and are not fetched again.
    dispatch(ImagesDefault, cx);
    assert!(painted_web(&root, cx).is_empty());
    assert_eq!(server.requests(), 2);
}

#[gpui::test]
fn networked_fetches_only_what_is_scrolled_near(cx: &mut TestAppContext) {
    let server = Server::start();
    server.put("/near.png", png(40, 20), "image/png");
    server.put("/far.png", png(40, 20), "image/png");
    let folders = Folders::new();
    let filler = "Some text.\n".repeat(400);
    folders.note(
        "Long",
        &format!(
            "# Long\n\n![near]({})\n\n{filler}\n![far]({})\n\nThe end.",
            server.url("/near.png"),
            server.url("/far.png")
        ),
    );
    let (root, cx) = folders.open(cx);
    dispatch(ImagesNetworked, cx);
    assert_eq!(painted_web(&root, cx), [server.url("/near.png")]);
    assert_eq!(
        server.answers("/far.png"),
        Vec::<u16>::new(),
        "not near yet"
    );

    cx.simulate_keystrokes("ctrl-end");
    assert_eq!(painted_web(&root, cx), [server.url("/far.png")]);
    assert_eq!(server.answers("/far.png"), [200]);
    assert_eq!(server.answers("/near.png"), [200]);
}

#[gpui::test]
fn the_cache_is_used_then_revalidated_and_reload_fetches_again(cx: &mut TestAppContext) {
    let (server, folders, _, pic, _) = setup();
    let (root, cx) = folders.open(cx);
    dispatch(ImagesNetworked, cx);
    assert_eq!(painted_web(&root, cx).len(), 2);
    assert_eq!(server.answers("/pic.png"), [200]);
    drop(root);
    common::close(cx);

    // Opened again: the choice was remembered and the copies are fresh, so nothing is asked.
    let (root, cx) = folders.open(cx);
    assert_eq!(mode(&root, cx), ImageMode::Networked);
    assert_eq!(painted_web(&root, cx).len(), 2);
    assert_eq!(server.answers("/pic.png"), [200]);
    drop(root);
    common::close(cx);

    // Once they are due, they are revalidated: unchanged, so not downloaded again.
    age_cache(&folders.cache());
    let (root, cx) = folders.open(cx);
    assert_eq!(painted_web(&root, cx).len(), 2);
    assert_eq!(server.answers("/pic.png"), [200, 304]);
    assert_eq!(server.answers("/logo.svg"), [200, 304]);

    // Reload images, from the button beside the Images item: downloaded again, as new.
    click("status-reload-images", cx);
    assert_eq!(painted_web(&root, cx).len(), 2);
    assert_eq!(server.answers("/pic.png"), [200, 304, 200]);

    // A changed image is downloaded when revalidated.
    server.put("/pic.png", png(80, 40), "image/png");
    drop(root);
    common::close(cx);
    age_cache(&folders.cache());
    let (root, cx) = folders.open(cx);
    assert!(painted_web(&root, cx).contains(&pic));
    assert_eq!(server.answers("/pic.png"), [200, 304, 200, 200]);
}

#[gpui::test]
fn the_choice_is_per_document_and_follows_a_renamed_note(cx: &mut TestAppContext) {
    let (server, folders, note, _, _) = setup();
    let other = folders.note(
        "Other",
        &format!("# Other\n\n![a]({})", server.url("/pic.png")),
    );
    let (root, cx) = folders.open(cx);
    let notes = common::notes(&root, cx);
    notes.update(cx, |notes, cx| notes.select(&note, cx));
    settle(cx);
    dispatch(ImagesNone, cx);
    save_settings(cx);
    assert_eq!(
        folders.config().document_images,
        [(note.clone(), ImageMode::None)].into()
    );

    // Another note follows the setting.
    notes.update(cx, |notes, cx| notes.select(&other, cx));
    settle(cx);
    assert_eq!(
        images_item(&root, cx).as_deref(),
        Some("Images: Local (default)")
    );
    notes.update(cx, |notes, cx| notes.select(&note, cx));
    settle(cx);
    assert_eq!(images_item(&root, cx).as_deref(), Some("Images: None"));

    // Renamed, the note keeps its choice.
    let renamed = notes.update(cx, |notes, cx| notes.rename(&note, "Journey", cx).unwrap());
    save_settings(cx);
    assert_eq!(
        folders.config().document_images,
        [(renamed.clone(), ImageMode::None)].into()
    );

    // Default removes the entry.
    dispatch(ImagesDefault, cx);
    save_settings(cx);
    assert!(folders.config().document_images.is_empty());
    assert_eq!(server.requests(), 0);
}

#[gpui::test]
fn the_setting_applies_to_documents_without_a_choice(cx: &mut TestAppContext) {
    let (server, folders, _, _, _) = setup();
    let (root, cx) = folders.open(cx);

    cx.simulate_keystrokes("ctrl-,");
    click("images:Networked", cx);
    settle(cx);
    assert_eq!(mode(&root, cx), ImageMode::Networked);
    assert_eq!(
        images_item(&root, cx).as_deref(),
        Some("Images: Networked (default)")
    );
    assert_eq!(painted_web(&root, cx).len(), 2);
    assert_eq!(server.answers("/pic.png"), [200]);

    // From the keyboard, opened afresh: Tab from the theme to the images, then the arrows.
    cx.simulate_keystrokes("escape ctrl-, tab left");
    settle(cx);
    assert_eq!(mode(&root, cx), ImageMode::Local);
    cx.simulate_keystrokes("left");
    settle(cx);
    assert_eq!(mode(&root, cx), ImageMode::None);
    cx.simulate_keystrokes("escape");
    save_settings(cx);
    assert_eq!(folders.config().images, Some(ImageMode::None));

    // The document's own choice wins over the setting.
    dispatch(ImagesNetworked, cx);
    assert_eq!(mode(&root, cx), ImageMode::Networked);
    cx.simulate_keystrokes("ctrl-,");
    click("images:Local", cx);
    settle(cx);
    assert_eq!(mode(&root, cx), ImageMode::Networked);
    save_settings(cx);
    assert_eq!(
        folders.config().images,
        None,
        "Local is the default, not stored"
    );
}

#[gpui::test]
fn the_status_bar_menu_works_with_the_mouse_keyboard_and_screen_readers(cx: &mut TestAppContext) {
    let (server, folders, _, _, _) = setup();
    let (root, cx) = folders.open(cx);
    common::connect_screen_reader(cx);

    let tree = common::a11y_tree(cx);
    let item = tree.find("Button", "Images: Local (default)");
    assert_eq!(item.expanded(), Some(false));
    assert!(!tree.has("Button", "Reload images"));

    click("status-images", cx);
    let tree = common::a11y_tree(cx);
    let menu = tree.find("Menu", "Images");
    let items: Vec<_> = menu
        .descendants("MenuItemCheckBox")
        .iter()
        .map(|item| (item.label().unwrap(), item.toggled().unwrap()))
        .collect();
    assert_eq!(
        items,
        [
            ("Default (Local)", "True"),
            ("None", "False"),
            ("Local", "False"),
            ("Networked", "False")
        ]
    );
    assert_eq!(
        tree.find("Button", "Images: Local (default)").expanded(),
        Some(true)
    );

    // The keyboard: down to Networked, Enter.
    cx.simulate_keystrokes("down down down enter");
    settle(cx);
    assert!(!is_menu_open(&root, cx));
    assert_eq!(mode(&root, cx), ImageMode::Networked);
    assert_eq!(server.answers("/pic.png"), [200]);
    let tree = common::a11y_tree(cx);
    assert!(tree.has("Button", "Images: Networked"));
    assert!(tree.has("Button", "Reload images"));

    // The mouse; Escape closes the menu without a change.
    click("status-images", cx);
    assert!(is_menu_open(&root, cx));
    cx.simulate_keystrokes("escape");
    assert!(!is_menu_open(&root, cx));
    click("status-images", cx);
    click("images-menu-item:None", cx);
    settle(cx);
    assert_eq!(images_item(&root, cx).as_deref(), Some("Images: None"));
    assert!(painted_web(&root, cx).is_empty());

    // Not shown for source mode, nor for a document without images.
    dispatch(ToggleSourceMode, cx);
    assert_eq!(images_item(&root, cx), None);
    dispatch(ToggleSourceMode, cx);
    let editor = editor(&root, cx);
    editor.update(cx, |editor, cx| editor.set_text("No images.", cx));
    settle(cx);
    assert_eq!(images_item(&root, cx), None);
}

fn is_menu_open(root: &Entity<AppWindow>, cx: &mut VisualTestContext) -> bool {
    root.read_with(cx, |root, cx| {
        root.editor_pane()
            .read(cx)
            .status_bar()
            .read(cx)
            .images_menu_open()
    })
}

#[gpui::test]
fn an_svg_that_reads_other_files_is_not_drawn(cx: &mut TestAppContext) {
    let server = Server::start();
    let local = tempfile::tempdir().unwrap();
    let secret = local.path().join("secret.png");
    fs::write(&secret, png(4, 4)).unwrap();
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><image href="{}" width="40" height="20"/></svg>"#,
        secret.display()
    );
    server.put("/sneaky.svg", svg.into_bytes(), "image/svg+xml");
    server.put("/missing.png", b"not an image".to_vec(), "image/png");
    let folders = Folders::new();
    folders.note(
        "Sneaky",
        &format!(
            "# Sneaky\n\n![s]({})\n\n![m]({})\n\n![gone]({})",
            server.url("/sneaky.svg"),
            server.url("/missing.png"),
            server.url("/gone.png")
        ),
    );
    let (root, cx) = folders.open(cx);
    dispatch(ImagesNetworked, cx);
    assert!(painted_web(&root, cx).is_empty());
    assert_eq!(server.answers("/sneaky.svg"), [200]);
    assert_eq!(server.answers("/missing.png"), [200]);
    assert_eq!(server.answers("/gone.png"), [404]);
}

#[gpui::test]
fn a_new_note_keeps_its_choice_when_saved(cx: &mut TestAppContext) {
    let server = Server::start();
    server.put("/pic.png", png(40, 20), "image/png");
    let folders = Folders::new();
    let (root, cx) = folders.open(cx);
    cx.simulate_keystrokes("ctrl-n");
    settle(cx);
    cx.simulate_input(&format!("Trip\n\n![a]({})", server.url("/pic.png")));
    dispatch(ImagesNetworked, cx);
    assert_eq!(painted_web(&root, cx).len(), 1);
    // Saved after a pause in typing: the note keeps the choice.
    common::wait(Duration::from_secs(10), cx);
    save_settings(cx);
    let choices = folders.config().document_images;
    assert_eq!(
        choices.into_iter().collect::<Vec<_>>(),
        [(folders.notes.path().join("Trip.md"), ImageMode::Networked)]
    );
    assert_eq!(server.answers("/pic.png"), [200]);
}

#[gpui::test]
fn ctrl_click_on_an_image_from_the_web_opens_it_in_the_browser(cx: &mut TestAppContext) {
    let (_server, folders, _, pic, _) = setup();
    let (root, cx) = folders.open(cx);
    dispatch(ImagesNetworked, cx);
    settle(cx);
    let editor = editor(&root, cx);
    let bounds = editor.read_with(cx, |editor, _| {
        let images = editor.painted_web_images();
        images.iter().find(|(_, url)| *url == pic).unwrap().0
    });
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    cx.simulate_click(bounds.center(), secondary);
    assert_eq!(cx.opened_url().as_deref(), Some(pic.as_str()));
}

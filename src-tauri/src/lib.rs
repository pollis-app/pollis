pub use pollis_core::accounts;
pub use pollis_core::config;
pub use pollis_core::error;
pub use pollis_core::keystore;
pub use pollis_core::state;
pub mod sink;
pub mod commands;
pub mod pathscope;
pub mod clipboard;
#[cfg(feature = "native-shell")]
pub mod tray;
#[cfg(feature = "native-shell")]
pub mod single_instance;
#[cfg(feature = "native-shell")]
#[cfg(feature = "native-shell")]
pub mod join_links;
#[cfg(all(feature = "native-shell", target_os = "windows"))]
mod webview_form_data;
#[cfg(feature = "native-shell")]
mod webview_health;
#[cfg(all(feature = "native-shell", target_os = "linux"))]
mod linux_corners;

#[cfg(feature = "test-harness")]
pub mod test_harness;

// #1850: the e2e-only voice E2EE hooks must never ship.
#[cfg(all(feature = "e2e-hooks", not(debug_assertions)))]
compile_error!("the `e2e-hooks` feature is test-only and must not be built without debug_assertions");

// Gated so the headless lib builds warning-free.
#[cfg(feature = "native-shell")]
use std::sync::Arc;
#[cfg(feature = "native-shell")]
use tauri::Manager;

#[cfg(feature = "native-shell")]
use config::Config;
#[cfg(feature = "native-shell")]
use state::AppState;

/// Tear down every live capture (screen share, camera, preview); idempotent.
#[cfg(feature = "native-shell")]
async fn stop_all_capture(state: &Arc<AppState>) {
    let _ = pollis_core::commands::screenshare::stop_screen_share(state).await;
    let _ = pollis_core::commands::camera::stop_camera(state).await;
    let _ = pollis_core::commands::camera::stop_camera_preview(state).await;
}

/// macOS: hide the window on close instead of destroying it.
#[cfg(all(feature = "native-shell", target_os = "macos"))]
fn hide_on_close(window: &tauri::Window, event: &tauri::WindowEvent) {
    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
        // Cmd+W only hides, so stop an active screen-share or it captures forever.
        if let Some(state) = window.app_handle().try_state::<Arc<AppState>>() {
            let state = state.inner().clone();
            tauri::async_runtime::spawn(async move {
                stop_all_capture(&state).await;
            });
        }
        api.prevent_close();
        let _ = window.hide();
        note_window_hidden(window.app_handle(), true);
    }
}

/// #2110: a hidden window is not in use, so peers see this user away until it shows again.
#[cfg(feature = "native-shell")]
pub(crate) fn note_window_hidden(app: &tauri::AppHandle, hidden: bool) {
    if let Some(state) = app.try_state::<Arc<AppState>>() {
        let state = state.inner().clone();
        tauri::async_runtime::spawn(async move {
            let _ = pollis_core::commands::livekit::set_window_hidden(hidden, &state).await;
        });
    }
}

/// Rounded corners via public AppKit APIs; re-adds the titled masks so the traffic lights exist despite `decorations: false`.
// `cocoa` is deprecated in favour of objc2.
#[cfg(all(feature = "native-shell", target_os = "macos"))]
#[allow(deprecated)]
fn apply_macos_rounded_corners(window: &tauri::WebviewWindow, radius: f64) {
    use cocoa::appkit::{NSWindow, NSWindowStyleMask, NSWindowTitleVisibility};
    use cocoa::base::{id, NO, YES};
    use objc::{class, msg_send, sel, sel_impl};

    let ns_window = match window.ns_window() {
        Ok(w) => w as id,
        Err(_) => return,
    };
    unsafe {
        let mut mask = ns_window.styleMask();
        mask |= NSWindowStyleMask::NSFullSizeContentViewWindowMask
            | NSWindowStyleMask::NSTitledWindowMask
            | NSWindowStyleMask::NSClosableWindowMask
            | NSWindowStyleMask::NSMiniaturizableWindowMask
            | NSWindowStyleMask::NSResizableWindowMask;
        ns_window.setStyleMask_(mask);
        ns_window.setTitlebarAppearsTransparent_(YES);
        ns_window.setTitleVisibility_(NSWindowTitleVisibility::NSWindowTitleHidden);
        let _: () = msg_send![ns_window, setOpaque: NO];
        let clear: id = msg_send![class!(NSColor), clearColor];
        let _: () = msg_send![ns_window, setBackgroundColor: clear];
        let _: () = msg_send![ns_window, setHasShadow: YES];

        let content_view: id = msg_send![ns_window, contentView];
        let _: () = msg_send![content_view, setWantsLayer: YES];
        let layer: id = msg_send![content_view, layer];
        if !layer.is_null() {
            let _: () = msg_send![layer, setCornerRadius: radius];
            let _: () = msg_send![layer, setMasksToBounds: YES];
        }
    }
}

#[cfg(all(feature = "native-shell", target_os = "windows"))]
fn apply_windows_rounded_corners(window: &tauri::WebviewWindow) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    if let Ok(hwnd) = window.hwnd() {
        let hwnd = hwnd.0 as HWND;
        let pref: u32 = DWMWCP_ROUND as u32;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                &pref as *const _ as *const _,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

/// Bounds on each clipboard command (#1794); the window never waits on any of them.
#[cfg(feature = "native-shell")]
const CLIPBOARD_FILES_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);
#[cfg(feature = "native-shell")]
const CLIPBOARD_IMAGE_LIMIT: std::time::Duration = std::time::Duration::from_secs(6);
#[cfg(feature = "native-shell")]
const CLIPBOARD_WRITE_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);
#[cfg(feature = "native-shell")]
const CLIPBOARD_TEXT_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// True when the renderer must take over Ctrl+V and read the clipboard through
/// `read_clipboard_text` (#1794). On X11, WebKitGTK's own paste asks the owner for
/// targets it never offered and waits ~30 s on each one left unanswered, which
/// Steam's "Copy to clipboard" does: the page is dead before any paste handler runs.
#[cfg(feature = "native-shell")]
#[tauri::command]
async fn app_handles_paste() -> bool {
    #[cfg(target_os = "linux")]
    {
        clipboard::is_x11_session()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Clipboard text for the renderer's own paste (see `app_handles_paste`); `None`
/// when the clipboard holds no text. Off the main thread and bounded (#1794).
#[cfg(feature = "native-shell")]
#[tauri::command]
async fn read_clipboard_text(app: tauri::AppHandle) -> Option<String> {
    clipboard::off_main(CLIPBOARD_TEXT_LIMIT, move || os_clipboard_text(&app)).await
}

/// Swap WebKit's Paste items for one that runs the renderer's paste
/// (`window.__pollisAppPaste`, installed when `app_handles_paste` is true).
#[cfg(all(feature = "native-shell", target_os = "linux"))]
fn reroute_context_menu_paste(view: &webkit2gtk::WebView, menu: &webkit2gtk::ContextMenu) {
    use webkit2gtk::{gio, ContextMenuAction, ContextMenuExt, ContextMenuItemExt, WebViewExt};

    let is_paste = |item: &webkit2gtk::ContextMenuItem| {
        matches!(item.stock_action(), ContextMenuAction::Paste | ContextMenuAction::PasteAsPlainText)
    };
    let items = menu.items();
    let Some(position) = items.iter().position(is_paste) else {
        return;
    };
    for item in items.iter().filter(|item| is_paste(item)) {
        menu.remove(item);
    }
    let action = gio::SimpleAction::new("pollis-paste", None);
    let view = view.clone();
    action.connect_activate(move |_, _| {
        view.evaluate_javascript(
            "window.__pollisAppPaste && window.__pollisAppPaste()",
            None,
            None,
            None::<&gio::Cancellable>,
            |_| {},
        );
    });
    // GTK's own translated "Paste", as its text fields show it.
    let label = webkit2gtk::glib::dgettext(Some("gtk30"), "_Paste");
    let item = webkit2gtk::ContextMenuItem::from_gaction(&action, &label, None);
    menu.insert(&item, position as i32);
}

#[cfg(feature = "native-shell")]
fn os_clipboard_text(app: &tauri::AppHandle) -> Option<String> {
    #[cfg(target_os = "linux")]
    if clipboard::is_x11_session() {
        return clipboard::x11::read_text(CLIPBOARD_TEXT_LIMIT);
    }
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().read_text().ok()
}

/// Files copied in a file manager (or by Steam), as paths the composer may attach.
/// `async` on purpose: a sync command runs on the main thread, which on Linux is
/// the GTK/WebKit thread, and an X11 clipboard owner can take seconds or forever
/// to answer (#1794). Pasted paths come from the OS clipboard, which only a copy
/// gesture fills, so they are admitted to `pathscope` like a drop.
#[cfg(feature = "native-shell")]
#[tauri::command]
async fn read_clipboard_files(app: tauri::AppHandle) -> Vec<String> {
    let reader = app.clone();
    let paths = clipboard::off_main(CLIPBOARD_FILES_LIMIT, move || {
        Some(clipboard::admissible_files(os_clipboard_paths(&reader)))
    })
    .await
    .unwrap_or_default();
    if let Some(scope) = app.try_state::<crate::pathscope::PathScope>() {
        crate::pathscope::remember_dropped(&scope, &paths);
    }
    // The fs plugin keeps its own allowlist; the preview reads through it.
    if let Some(fs) = tauri_plugin_fs::FsExt::try_fs_scope(&app) {
        for path in &paths {
            let _ = fs.allow_file(path);
        }
    }
    paths
        .into_iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

/// macOS Finder uses `public.file-url`, which `read_text()` can't see, hence `osascript`.
#[cfg(all(feature = "native-shell", target_os = "macos"))]
fn os_clipboard_paths(_app: &tauri::AppHandle) -> Vec<std::path::PathBuf> {
    let output = std::process::Command::new("osascript")
        .arg("-e")
        .arg(concat!(
            "use framework \"AppKit\"\n",
            "set pb to current application's NSPasteboard's generalPasteboard()\n",
            "set urls to pb's readObjectsForClasses:{current application's NSURL} options:(missing value)\n",
            "if urls is missing value then return \"\"\n",
            "set paths to {}\n",
            "repeat with u in urls\n",
            "if (u's isFileURL()) as boolean then\n",
            "set end of paths to (u's |path|()) as text\n",
            "end if\n",
            "end repeat\n",
            "set AppleScript's text item delimiters to linefeed\n",
            "return paths as text",
        ))
        .output();
    let Ok(out) = output else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(std::path::PathBuf::from)
        .collect()
}

/// Only a typed file list, never plain text (see `clipboard::paths_from_uri_list`).
/// X11: our own bounded reader, which asks only for targets the owner offers and
/// accepts Steam's mistyped `text/uri-list`. Wayland and Windows: arboard's file list.
#[cfg(all(feature = "native-shell", not(target_os = "macos")))]
fn os_clipboard_paths(_app: &tauri::AppHandle) -> Vec<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    if clipboard::is_x11_session() {
        return clipboard::x11::read_offer(CLIPBOARD_FILES_LIMIT, true)
            .and_then(|offer| offer.uri_list)
            .map(|bytes| clipboard::paths_from_uri_list(&bytes))
            .unwrap_or_default();
    }
    arboard::Clipboard::new()
        .and_then(|mut c| c.get().file_list())
        .unwrap_or_default()
}

/// Clipboard image as PNG bytes, returned rather than written to temp so it never touches disk.
/// Off the main thread and bounded (#1794); an image past `MAX_IMAGE_PIXELS` is refused.
#[cfg(feature = "native-shell")]
#[tauri::command]
async fn read_clipboard_image(app: tauri::AppHandle) -> tauri::ipc::Response {
    let png = clipboard::off_main(CLIPBOARD_IMAGE_LIMIT, move || clipboard_png(&app))
        .await
        .unwrap_or_default();
    tauri::ipc::Response::new(png)
}

#[cfg(feature = "native-shell")]
fn clipboard_png(app: &tauri::AppHandle) -> Option<Vec<u8>> {
    use tauri_plugin_clipboard_manager::ClipboardExt;

    // X11: don't make arboard wait out its 4 s timeout on an owner with no PNG.
    #[cfg(target_os = "linux")]
    if clipboard::is_x11_session()
        && !clipboard::x11::read_offer(CLIPBOARD_IMAGE_LIMIT, false).is_some_and(|o| o.has_png)
    {
        return None;
    }

    let image = app.clipboard().read_image().ok()?;
    let (width, height) = (image.width(), image.height());
    if !clipboard::image_within_cap(u64::from(width), u64::from(height)) {
        return None;
    }
    let buffer = image::RgbaImage::from_raw(width, height, image.rgba().to_vec())?;
    let mut png = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new_with_quality(
        &mut png,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Adaptive,
    );
    buffer.write_with_encoder(encoder).ok()?;
    Some(png)
}

/// Via the clipboard plugin: `navigator.clipboard` is unreliable on WebKitGTK (#854).
/// `async` + bounded: the plugin's one mutex may be held by a slow read (#1794).
#[cfg(feature = "native-shell")]
#[tauri::command]
async fn write_clipboard_text(app: tauri::AppHandle, text: String) -> bool {
    clipboard::off_main(CLIPBOARD_WRITE_LIMIT, move || {
        use tauri_plugin_clipboard_manager::ClipboardExt;
        Some(app.clipboard().write_text(text).is_ok())
    })
    .await
    .unwrap_or(false)
}

/// Cmd+W: hide on macOS, close elsewhere.
#[cfg(feature = "native-shell")]
#[tauri::command]
fn hide_window(window: tauri::Window) {
    #[cfg(target_os = "macos")]
    {
        let _ = window.hide();
        note_window_hidden(window.app_handle(), true);
    }

    #[cfg(not(target_os = "macos"))]
    let _ = window.close();
}

/// The longest a quit waits for messages still going out.
#[cfg(feature = "native-shell")]
const QUIT_SEND_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Hide the windows at once, then let the sends in flight finish, for at most [`QUIT_SEND_WAIT`].
#[cfg(feature = "native-shell")]
fn finish_sends_before_exit(app: &tauri::AppHandle) {
    use pollis_core::notify::lock::suspend;
    if suspend::sends_in_flight() == 0 {
        return;
    }
    for window in app.webview_windows().values() {
        let _ = window.hide();
    }
    if !suspend::wait_for_sends(QUIT_SEND_WAIT) {
        eprintln!("[quit] a message is still unsent; it goes out at the next start");
    }
}

#[cfg(feature = "native-shell")]
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // #1923: a second launch of this binary raises the running window and exits here,
    // before any window, local DB, keystore or LiveKit connection exists.
    let instance = match single_instance::claim() {
        single_instance::Claim::Secondary => std::process::exit(0),
        single_instance::Claim::Primary(guard) => Some(guard),
        single_instance::Claim::Unavailable => None,
    };

    // #2233: a build whose sqlite3 is not SQLCipher would keep an unencrypted database; refuse it.
    if let Err(e) = pollis_core::db::local::require_sqlcipher() {
        eprintln!("pollis: {e}");
        std::process::exit(1);
    }

    // macOS GUI apps get a soft RLIMIT_NOFILE of 256; EMFILE breaks CoreAudio, DNS and websockets.
    #[cfg(unix)]
    unsafe {
        let mut rl = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) == 0 {
            let target = rl.rlim_max.min(65_536);
            if rl.rlim_cur < target {
                let prev = rl.rlim_cur;
                rl.rlim_cur = target;
                if libc::setrlimit(libc::RLIMIT_NOFILE, &rl) == 0 {
                    pollis_core::diag!("[startup] raised RLIMIT_NOFILE soft limit {prev} -> {target}");
                } else {
                    pollis_core::diag!("[startup] setrlimit(RLIMIT_NOFILE, {target}) failed: {}", std::io::Error::last_os_error());
                }
            }
        }
    }

    // WebKitGTK DMA-BUF rendering aborts without GBM/EGL; honour POLLIS_ENABLE_COMPOSITING like main.rs.
    #[cfg(target_os = "linux")]
    if std::env::var("POLLIS_ENABLE_COMPOSITING").is_err() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }

    // A missing `autoaudiosink` crashes WebKitWebProcess; default to `pulsesink` unless the user set one.
    #[cfg(target_os = "linux")]
    if std::env::var("GST_AUDIO_SINK").is_err() {
        std::env::set_var("GST_AUDIO_SINK", "pulsesink");
    }

    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.on_web_content_process_terminate(webview_health::on_terminated);

    builder
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_os::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(commands::verified_update::PendingUpdate::default())
        .manage(join_links::PendingJoinLink::default())
        .manage(join_links::PendingInviteLink::default())
        .manage(join_links::PendingDiscordLink::default())
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(move |app| {
            // #2401: a join link this process was launched with (Windows, Linux).
            join_links::receive(app.handle(), std::env::args().skip(1));
            if let Some(guard) = instance {
                let handle = app.handle().clone();
                // A later launch: raise the window, and keep a join link it carried (#2401).
                guard.on_launch(move |args| {
                    tray::show_main_window(&handle);
                    join_links::receive(&handle, args);
                });
                // In the resources table so `cleanup_before_exit` releases it before a relaunch.
                app.resources_table().add(guard);
            }

            #[cfg(debug_assertions)]
            let _ = dotenvy::from_filename(".env.development");

            let mut config = Config::from_env().map_err(|e| e.to_string())?;
            // #1611: which build this is, for the minimum-version check and the DS's 426.
            config.client = Some(pollis_core::client_policy::ClientIdentity::desktop());
            // #2399: before any data path is read. Pollis cloud changes nothing.
            let server = pollis_core::server::activate(&mut config);

            let tray_handle = app.handle().clone();

            #[cfg(any(target_os = "linux", target_os = "windows"))]
            let main_window = app.get_webview_window("main");

            // Radius matches `border-radius: 10px` in index.css.
            #[cfg(target_os = "macos")]
            if let Some(window) = app.get_webview_window("main") {
                apply_macos_rounded_corners(&window, 10.0);
            }

            #[cfg(target_os = "macos")]
            tauri::async_runtime::spawn_blocking(commands::install_kind::heal_self_quarantine_at_startup);

            // decorations: false needs an explicit DWM opt-in for rounding (Windows 11 only).
            #[cfg(target_os = "windows")]
            if let Some(window) = app.get_webview_window("main") {
                apply_windows_rounded_corners(&window);
            }

            // A self-hosted server's media cache lives with the rest of its data (#2399).
            let media_root = match server {
                pollis_core::server::ActiveServer::Cloud => app.path().app_data_dir().ok(),
                pollis_core::server::ActiveServer::SelfHosted { .. } => {
                    Some(pollis_core::db::local::dirs_path())
                }
            };
            if let Some(data_dir) = media_root {
                let cache_dir = data_dir.join("media-cache");
                let _ = pollis_core::private_fs::create_dir_all(&cache_dir);
                pollis_core::commands::r2::set_media_cache_dir(cache_dir);
            }

            let log_dir = pollis_core::diag::log_dir(&pollis_core::db::local::dirs_path());
            if let Err(e) = pollis_core::diag::init(&log_dir) {
                pollis_core::diag!("[diag] could not open the diagnostics log: {e}");
            }

            tauri::async_runtime::block_on(async move {
                let state = AppState::new(config).await.map_err(|e| e.to_string())?;
                let state = Arc::new(state);
                // #2399: keep a self-hosted server's deployment document current for next start.
                tauri::async_runtime::spawn(pollis_core::server::refresh_deployment_cache());

                // A failure must not block startup; it leaves the overlay off (direct).
                let boot_mode = state.config.overlay_mode;
                if let Err(e) =
                    pollis_core::commands::overlay::apply_overlay_mode(&state, boot_mode).await
                {
                    pollis_core::diag!("[overlay] boot apply ({boot_mode:?}) failed, staying direct: {e}");
                }

                // Spawned before `manage` so the port is set before any frontend code runs.
                match pollis_core::media_server::spawn(state.clone()).await {
                    Ok(port) => {
                        *state.media_server_port.lock().await = Some(port);
                    }
                    Err(e) => {
                        pollis_core::diag!("[setup] failed to spawn media server: {e}");
                    }
                }

                // Without this a consenting device runs a node nothing can reach (#813).
                pollis_core::commands::relay_serving::attach_app_state(&state);

                app.manage(state);
                Ok::<(), String>(())
            })?;

            tray_handle.manage(tray::TrayState::default());
            tray::setup(&tray_handle);

            // Pushed as an event because polling is banned.
            commands::relay_serving::install_status_sink(tray_handle.clone());

            // Rust owns the deadline: a hidden WebView throttles its timers (#851).
            commands::autolock::install_auto_lock_sink(tray_handle.clone());

            // Written only by Rust-driven pickers and DragDrop, so only a human grows it.
            tray_handle.manage(crate::pathscope::PathScope::default());

            tray_handle.manage(commands::media_permissions::MediaPermissionsState::default());

            #[cfg(target_os = "linux")]
            if let Some(window) = main_window {
                use webkit2gtk::{SettingsExt, WebViewExt};
                if let Err(e) = linux_corners::round_and_show(&window) {
                    pollis_core::diag!("[window] could not show the window: {e}");
                }
                let _ = window.with_webview(|webview| {
                    webview_health::watch(&webview);
                    if let Some(settings) = webview.inner().settings() {
                        settings.set_enable_webrtc(true);
                        settings.set_enable_media_stream(true);
                    }
                    // Right-click Paste is WebKit's own read too (#1794): on X11, route it to
                    // the renderer's paste, as Ctrl+V is (`app_handles_paste`).
                    if clipboard::is_x11_session() {
                        webview.inner().connect_context_menu(|view, menu, _event, _hit| {
                            reroute_context_menu_paste(view, menu);
                            false
                        });
                    }
                });
            }

            // The app needs no browser form history: turn WebView2's off and clear it.
            #[cfg(target_os = "windows")]
            if let Some(window) = main_window {
                let _ = window.with_webview(|webview| {
                    if let Err(e) = webview_form_data::disable(&webview) {
                        pollis_core::diag!("[webview] could not turn off form history: {e}");
                    }
                    if let Err(e) = webview_health::watch(&webview) {
                        pollis_core::diag!("[webview] could not watch the web process: {e}");
                    }
                });
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            hide_window,
            read_clipboard_files,
            read_clipboard_image,
            read_clipboard_text,
            app_handles_paste,
            write_clipboard_text,
            tray::tray_set_unread,
            tray::tray_set_close_to_tray,
            tray::tray_set_enabled,
            tray::tray_set_voice_state,
            tray::tray_set_labels,
            commands::media_permissions::get_media_permission_status,
            commands::media_permissions::open_privacy_settings,
            commands::media_permissions::revoke_media_permissions,
            commands::media_permissions::set_revoke_media_on_exit,
            commands::auth::initialize_identity,
            commands::diagnostics::get_diagnostics,
            commands::diagnostics::save_diagnostics,
            commands::auth::request_otp,
            commands::auth::verify_otp,
            commands::auth::request_email_change_otp,
            commands::auth::verify_email_change,
            commands::auth::get_session,
            commands::auth::get_device_id,
            commands::auth::logout,
            commands::auth::delete_account,
            commands::auth::list_known_accounts,
            commands::auth::wipe_local_data,
            commands::pin::set_pin,
            commands::pin::unlock,
            commands::pin::lock,
            commands::pin::get_unlock_state,
            commands::autolock::set_auto_lock_timeout,
            commands::autolock::report_user_activity,
            commands::auth::list_user_devices,
            commands::auth::revoke_device,
            commands::auth::is_current_device_registered,
            commands::auth::is_current_device_revoked,
            commands::device_enrollment::start_device_enrollment,
            commands::device_enrollment::await_enrollment_approval,
            commands::device_enrollment::list_pending_enrollment_requests,
            commands::device_enrollment::approve_device_enrollment,
            commands::device_enrollment::reject_device_enrollment,
            commands::device_enrollment::recover_with_secret_key,
            commands::device_enrollment::reset_identity_and_recover,
            commands::device_enrollment::finalize_device_enrollment,
            commands::history_transfer::list_history_transfer_sources,
            commands::history_transfer::request_history_transfer,
            commands::history_transfer::list_pending_history_transfer_requests,
            commands::history_transfer::approve_history_transfer,
            commands::history_transfer::decline_history_transfer,
            commands::history_transfer::list_history_transfers,
            commands::history_transfer::run_history_transfer,
            commands::history_transfer::cancel_history_transfer,
            commands::device_link::create_device_link,
            commands::device_link::await_device_link,
            commands::device_link::approve_device_link,
            commands::device_link::cancel_device_link,
            commands::device_link::claim_device_link,
            commands::device_link::create_device_offer,
            commands::device_link::await_device_offer,
            commands::device_link::cancel_device_offer,
            commands::device_enrollment::list_security_events,
            commands::safety::get_safety_number,
            commands::safety::set_contact_verified,
            commands::safety::list_peer_verifications,
            commands::safety::list_key_change_notices,
            commands::safety::refresh_verifications,
            commands::bots::list_group_bots,
            commands::bots::get_bot,
            commands::bots::preview_bot_pairing,
            commands::bots::create_bot,
            commands::bots::add_bot_host,
            commands::bots::revoke_bot_host,
            commands::bots::delete_bot,
            commands::bots::get_bot_app,
            commands::bots::approve_bot_app,
            commands::bots::list_group_apps,
            commands::bots::list_group_commands,
            commands::bots::send_command_request,
            commands::discord_move::move_sources,
            commands::discord_move::discord_move_begin,
            commands::discord_move::discord_move_begin_new_group,
            commands::discord_move::discord_move_complete,
            commands::discord_move::discord_move_preview,
            commands::discord_move::discord_move_configure,
            commands::discord_move::discord_move_status,
            commands::discord_move::discord_move_remind,
            commands::discord_move::discord_move_undo,
            commands::discord_move::discord_move_finish,
            commands::discord_move::imported_authors,
            commands::discord_move::assign_imported_author,
            commands::discord_claim::discord_claim_begin,
            commands::discord_claim::discord_claim_pickup,
            commands::discord_claim::discord_claim_cancel,
            commands::discord_claim::discord_claims,
            commands::discord_claim::discord_claim_withdraw,
            commands::transparency::self_audit_account_key,
            commands::transparency::audit_peer_account_key,
            commands::transparency::verify_own_build,
            commands::overlay::get_overlay_mode,
            commands::overlay::set_overlay_mode,
            commands::relay_serving::get_relay_serving_status,
            commands::relay_serving::set_relay_serving,
            commands::user::get_user_profile,
            commands::user::get_user_profiles,
            commands::user::update_user_profile,
            commands::user::search_user_by_username,
            commands::user::get_preferences,
            commands::user::save_preferences,
            commands::groups::list_user_groups,
            commands::groups::list_user_groups_with_channels,
            commands::groups::list_muted_channels,
            commands::groups::set_channel_muted,
            commands::groups::list_group_aliases,
            commands::groups::list_my_aliases,
            commands::groups::set_group_alias,
            commands::groups::reset_group_alias,
            commands::groups::list_group_roles,
            commands::groups::create_group_role,
            commands::groups::update_group_role,
            commands::groups::delete_group_role,
            commands::groups::set_group_role_members,
            commands::groups::create_group,
            commands::groups::create_channel,
            commands::groups::add_secret_channel_members,
            commands::groups::leave_secret_channel,
            commands::groups::list_secret_channel_members,
            commands::groups::set_secret_channel_roles,
            commands::groups::create_channel_category,
            commands::groups::rename_channel_category,
            commands::groups::delete_channel_category,
            commands::groups::move_channel_category,
            commands::groups::move_channel,
            #[cfg(feature = "import")]
            commands::import::import_preview,
            #[cfg(feature = "import")]
            commands::import::import_apply,
            #[cfg(feature = "import")]
            commands::import::import_channel_history,
            commands::groups::send_group_invite,
            commands::groups::get_pending_invites,
            commands::groups::accept_group_invite,
            commands::groups::decline_group_invite,
            commands::groups::list_group_invites,
            commands::groups::revoke_group_invite,
            commands::groups::create_group_invite_link,
            commands::groups::list_group_invite_links,
            commands::groups::revoke_group_invite_link,
            commands::groups::preview_group_invite_link,
            commands::groups::redeem_group_invite_link,
            commands::groups::request_group_access,
            commands::groups::get_group_join_requests,
            commands::groups::get_my_join_request,
            commands::groups::approve_join_request,
            commands::groups::reject_join_request,
            commands::groups::update_group,
            commands::groups::delete_group,
            commands::groups::get_group_members,
            commands::groups::remove_member_from_group,
            commands::groups::leave_group,
            commands::groups::update_channel,
            commands::groups::delete_channel,
            commands::groups::set_member_role,
            commands::groups::search_group_by_slug,
            commands::dm::create_dm_channel,
            commands::dm::list_dm_channels,
            commands::dm::list_dm_requests,
            commands::dm::accept_dm_request,
            commands::dm::get_dm_channel,
            commands::dm::leave_dm_channel,
            commands::blocks::block_user,
            commands::blocks::unblock_user,
            commands::blocks::report_user,
            commands::blocks::list_blocked_users,
            // Saved messages + permalinks (#854); device-local only.
            commands::bookmarks::unsave_message,
            commands::bookmarks::toggle_saved_message,
            commands::bookmarks::list_saved_messages,
            commands::bookmarks::resolve_message_permalink,
            // A video poster decoded locally for an old sender's video (#1894); device-local only.
            commands::poster::get_local_video_poster,
            commands::poster::save_local_video_poster,
            // On-device export (#856).
            commands::export::export_archive,
            commands::export::fetch_export_attachments,
            commands::pinned_messages::pin_message,
            commands::pinned_messages::unpin_message,
            commands::pinned_messages::list_pinned_messages,
            commands::vault::get_vault_messages,
            commands::vault::send_vault_message,
            commands::vault::retry_vault_message,
            commands::vault::discard_unsent_vault_message,
            commands::vault::edit_vault_message,
            commands::vault::set_vault_message_pinned,
            commands::vault::delete_vault_message,
            commands::messages::send_message,
            commands::messages::new_message_id,
            commands::messages::retry_message,
            commands::messages::discard_unsent_message,
            commands::messages::flush_outbox,
            commands::messages::read_channel_messages,
            commands::messages::read_dm_messages,
            commands::messages::read_last_messages,
            commands::messages::read_thread_messages,
            commands::messages::list_thread_summaries,
            commands::messages::ingest_channel_envelopes,
            commands::messages::ingest_missed_channel_envelopes,
            commands::messages::ingest_dm_envelopes,
            commands::messages::search_messages,
            commands::messages::rebuild_search_index,
            commands::messages::read_messages_around,
            commands::messages::read_messages_after,
            commands::messages::add_reaction,
            commands::messages::remove_reaction,
            commands::messages::get_reactions,
            commands::messages::get_reactions_for_messages,
            commands::messages::get_reacted_message,
            commands::messages::mark_messages_read,
            commands::messages::get_unread_counts,
            commands::messages::mark_conversation_read,
            commands::messages::refresh_read_cursors,
            commands::messages::report_push_activity,
            commands::messages::get_conversation_receipts,
            commands::messages::delete_message,
            commands::messages::edit_message,
            commands::messages::get_message_retention,
            commands::messages::set_message_retention,
            commands::link_preview::fetch_link_preview,
            commands::link_preview::get_link_previews_enabled,
            commands::link_preview::set_link_previews_enabled,
            commands::mls::poll_mls_welcomes,
            commands::mls::process_pending_commits,
            commands::mls::catch_up_all_mls_groups,
            commands::livekit::subscribe_realtime,
            commands::livekit::connect_rooms,
            commands::livekit::set_presence_active,
            commands::livekit::publish_typing,
            commands::livekit::publish_voice_presence,
            commands::livekit::list_voice_participants,
            commands::livekit::list_voice_room_counts,
            commands::livekit::start_call,
            commands::livekit::cancel_call,
            commands::emoji::list_usable_emoji,
            commands::emoji::list_group_emoji,
            commands::emoji::upload_group_emoji,
            commands::emoji::remove_group_emoji,
            commands::emoji::get_emoji_url,
            commands::r2::upload_public_file,
            commands::r2::get_public_file_url,
            commands::r2::save_media_to_path,
            commands::staging::stage_attachment,
            commands::staging::discard_staged_attachment,
            commands::staging::open_file_preview,
            commands::staging::close_file_preview,
            commands::staging::note_attachment_refused,
            commands::r2::download_file,
            commands::r2::download_media,
            commands::r2::get_media_url,
            commands::update::mark_update_required,
            commands::update::clear_update_required,
            commands::verified_update::check_for_update,
            commands::verified_update::install_verified_update,
            commands::release_notes::get_latest_release_notes,
            commands::client_policy::check_client_policy,
            commands::client_policy::get_client_policy_status,
            commands::offline::ds_status,
            commands::client_policy::peek_client_policy,
            commands::server::get_server,
            commands::server::choose_server,
            commands::server::use_pollis_cloud,
            commands::server::parse_join_link,
            commands::server::join_server,
            commands::server::take_join_link,
            commands::server::take_invite_link,
            commands::server::take_discord_link,
            commands::install_kind::detect_managed_install,
            commands::install_kind::detect_read_only_location,
            commands::voice::subscribe_voice_events,
            commands::voice::list_audio_devices,
            commands::voice::prepare_voice_connection,
            commands::voice::join_voice_channel,
            commands::voice::leave_voice_channel,
            commands::voice::toggle_voice_mute,
            commands::voice::toggle_voice_deafen,
            commands::voice::set_voice_input_mode,
            commands::voice::set_voice_ptt_held,
            commands::voice::release_voice_ptt,
            commands::voice::get_voice_gate_state,
            commands::voice::set_remote_user_volume,
            commands::voice::set_voice_input_device,
            commands::voice::set_voice_output_device,
            commands::voice::set_voice_audio_processing,
            commands::voice::get_last_join_timings,
            #[cfg(feature = "e2e-hooks")]
            commands::voice::e2e_voice_e2ee_snapshot,
            #[cfg(feature = "e2e-hooks")]
            commands::voice::e2e_voice_adversary_reenter,
            #[cfg(feature = "e2e-hooks")]
            commands::voice::e2e_voice_adversary_leave,
            commands::voice_test::subscribe_voice_test_events,
            commands::voice_test::start_mic_test,
            commands::voice_test::set_mic_test_monitor,
            commands::voice_test::stop_mic_test,
            commands::voice_test::record_and_play_back,
            commands::voice_test::play_test_tone,
            commands::voice_test::stop_test_playback,
            commands::screenshare::subscribe_screen_share_events,
            commands::screenshare::screenshare_ws_url,
            commands::screenshare::enumerate_screen_sources,
            commands::screenshare::cancel_screen_share_picker,
            commands::screenshare::start_screen_share,
            commands::screenshare::set_screen_share_max_height,
            commands::screenshare::stop_screen_share,
            commands::screenshare::set_video_wants,
            commands::camera::subscribe_camera_events,
            commands::camera::list_video_devices,
            commands::camera::start_camera,
            commands::camera::set_camera_max_height,
            commands::camera::stop_camera,
            commands::camera::start_camera_preview,
            commands::camera::stop_camera_preview,
            commands::sfx::play_sfx,
            commands::sfx::start_ring,
            commands::sfx::stop_ring,
            commands::sfx::start_ringback,
            commands::sfx::stop_ringback,
            commands::pathscope::pick_open_paths,
            commands::pathscope::pick_save_path,
            commands::terminal::get_terminal_enabled,
            commands::terminal::set_terminal_enabled,
            commands::terminal::terminal_open,
            commands::terminal::terminal_write,
            commands::terminal::terminal_resize,
            commands::terminal::terminal_close,
            commands::terminal::terminal_ack,
        ])
        // No media-cache sweep on focus (#930): the cap is enforced on cache writes.
        .on_window_event(|_window, _event| {
            #[cfg(target_os = "macos")]
            hide_on_close(_window, _event);
            // Paths come from the OS event, not the renderer, so only a human grows `pathscope`.
            if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = _event {
                let app = _window.app_handle();
                if let Some(scope) = app.try_state::<crate::pathscope::PathScope>() {
                    crate::pathscope::remember_dropped(&scope, paths);
                }
                // The fs plugin keeps its own allowlist; the preview reads through it.
                if let Some(fs) = tauri_plugin_fs::FsExt::try_fs_scope(app) {
                    for path in paths {
                        let _ = if path.is_dir() {
                            fs.allow_directory(path, true)
                        } else {
                            fs.allow_file(path)
                        };
                    }
                }
            }
            if let tauri::WindowEvent::Focused(true) = _event {
                // Shown again (tray, Dock, taskbar): the renderer's own state applies (#2110).
                note_window_hidden(_window.app_handle(), false);
                // Evict messages past the local retention window.
                if let Some(state) = _window.app_handle().try_state::<Arc<AppState>>() {
                    let state = state.inner().clone();
                    tauri::async_runtime::block_on(async move {
                        let _ = pollis_core::commands::messages::run_message_eviction(&state).await;
                    });
                }
            }
            // Only tear down the share on a real close; hiding to tray keeps the app running.
            #[cfg(not(target_os = "macos"))]
            if let tauri::WindowEvent::CloseRequested { api, .. } = _event {
                if crate::tray::should_hide_on_close(_window.app_handle()) {
                    api.prevent_close();
                    let _ = _window.hide();
                    note_window_hidden(_window.app_handle(), true);
                } else if let Some(state) =
                    _window.app_handle().try_state::<Arc<AppState>>()
                {
                    let state = state.inner().clone();
                    tauri::async_runtime::block_on(async move {
                        stop_all_capture(&state).await;
                    });
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building Pollis")
        .run(|_app, _event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                tray::show_main_window(_app);
            }
            // #2401: a `pollis://join/…`, `pollis://invite/…` or Discord result link opened on macOS arrives as an Apple Event.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = &_event {
                join_links::receive(_app, urls.iter().map(|u| u.to_string()));
            }
            // A message sent just before quitting still goes out; an unsent one waits in the outbox.
            if let tauri::RunEvent::ExitRequested { .. } = _event {
                finish_sends_before_exit(_app);
            }
            // Wipe the whole media cache on exit; readers treat a missing file as a miss.
            if let tauri::RunEvent::ExitRequested { .. } = _event {
                pollis_core::commands::r2::clear_media_cache(
                    pollis_core::commands::r2::CacheScope::Everything,
                );
                // Tauri does not guarantee state drop order before _exit, so kill the helper here.
                if let Some(state) = _app.try_state::<Arc<AppState>>() {
                    let state = state.inner().clone();
                    tauri::async_runtime::block_on(async move {
                        stop_all_capture(&state).await;
                        // Close LiveKit rooms so we don't linger as a voice ghost; nothing else calls shutdown.
                        state.shutdown().await;
                    });
                }
                // After capture teardown, so a grant is never cleared under a live capture.
                if let Some(mp) =
                    _app.try_state::<commands::media_permissions::MediaPermissionsState>()
                {
                    commands::media_permissions::revoke_on_exit_if_enabled(_app, mp.inner());
                }
            }
        });
}

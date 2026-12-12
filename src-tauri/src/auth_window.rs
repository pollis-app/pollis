//! The app-owned sign-in window (#1180): Discord's own approval pages (adding the bot to a server
//! when a group moves, Connect Discord when a member claims their history) open here, never in the
//! system browser or a tab.
//!
//! The window is a plain webview with no access to the app's commands: the only capability file
//! (`capabilities/default.json`) names the `main` window alone. It may load `https` pages and the
//! claim flow's loopback return (`http://127.0.0.1`); any other navigation is refused. When a page
//! sends it to an app link (`pollis://…`, the move's return), the link is handed to the renderer as
//! [`RETURNED_EVENT`] and the window closes; the link never reaches the operating system. Closing
//! the window by hand emits [`CLOSED_EVENT`], so the page waiting on it can stop waiting.

use serde::Serialize;
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Emitter, Manager, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent};

/// The one sign-in window's label. Opening another replaces it.
const LABEL: &str = "auth";

/// Emitted when a page in the window navigates to an app link; the payload carries it.
pub const RETURNED_EVENT: &str = "auth-window:returned";

/// Emitted when the window goes away, however it was closed.
pub const CLOSED_EVENT: &str = "auth-window:closed";

#[derive(Clone, Serialize)]
struct Returned {
    url: String,
}

/// What the window does with a navigation.
#[derive(Debug, PartialEq, Eq)]
enum Navigation {
    /// Load it.
    Allow,
    /// An app link: hand it to the renderer and close.
    Return,
    /// Anything else.
    Refuse,
}

fn classify(url: &Url) -> Navigation {
    match url.scheme() {
        "https" => Navigation::Allow,
        // The claim flow's one-shot loopback listener (`pollis_core::commands::discord_claim`).
        "http" if matches!(url.host_str(), Some("127.0.0.1") | Some("localhost")) => Navigation::Allow,
        "pollis" => Navigation::Return,
        // `about:blank` and the like, which a page may load while it works.
        "about" | "data" | "blob" => Navigation::Allow,
        _ => Navigation::Refuse,
    }
}

/// Open `url` (an `https` page) in the sign-in window, replacing whatever it showed.
#[tauri::command]
pub async fn auth_window_open(app: AppHandle, url: String, title: String) -> Result<(), String> {
    let parsed: Url = url.parse().map_err(|_| "auth_window_bad_url".to_string())?;
    if parsed.scheme() != "https" {
        return Err("auth_window_bad_url".into());
    }
    if let Some(existing) = app.get_webview_window(LABEL) {
        existing.navigate(parsed).map_err(|e| e.to_string())?;
        let _ = existing.set_title(&title);
        let _ = existing.show();
        let _ = existing.set_focus();
        return Ok(());
    }
    let nav_app = app.clone();
    let window = WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::External(parsed))
        .title(title)
        .inner_size(520.0, 760.0)
        .min_inner_size(400.0, 520.0)
        .center()
        .focused(true)
        .on_navigation(move |target| match classify(target) {
            Navigation::Allow => true,
            Navigation::Refuse => false,
            Navigation::Return => {
                let _ = nav_app.emit(RETURNED_EVENT, Returned { url: target.to_string() });
                let closer = nav_app.clone();
                // Not from inside the webview's own callback.
                tauri::async_runtime::spawn(async move {
                    if let Some(w) = closer.get_webview_window(LABEL) {
                        let _ = w.close();
                    }
                });
                false
            }
        })
        // A page asking for a second window (a help link) gets none.
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .build()
        .map_err(|e| e.to_string())?;
    let closed_app = app.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::Destroyed = event {
            let _ = closed_app.emit(CLOSED_EVENT, ());
        }
    });
    Ok(())
}

/// Close the sign-in window, if it is open (the flow finished another way, or was cancelled).
#[tauri::command]
pub async fn auth_window_close(app: AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(LABEL) {
        w.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nav(s: &str) -> Navigation {
        classify(&s.parse().unwrap())
    }

    #[test]
    fn pages_load_app_links_return_and_the_rest_is_refused() {
        assert_eq!(nav("https://discord.com/oauth2/authorize?client_id=1"), Navigation::Allow);
        assert_eq!(nav("http://127.0.0.1:49152/discord-claim?attestation=a"), Navigation::Allow);
        assert_eq!(nav("pollis://discord-move?state=s&code=c"), Navigation::Return);
        assert_eq!(nav("http://example.com/"), Navigation::Refuse);
        assert_eq!(nav("file:///etc/passwd"), Navigation::Refuse);
        assert_eq!(nav("javascript:alert(1)"), Navigation::Refuse);
    }
}

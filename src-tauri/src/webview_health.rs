//! Writes a dead or frozen webview to the diagnostics log.
//!
//! The renderer runs in its own process: it can crash, or hang on a huge allocation, while the
//! Rust side carries on. Without these lines the log shows an ordinary session and a user who
//! says the window died.
//!
//! WebKitGTK and WebView2 report both a death and an unresponsive page. WKWebView reports only
//! the death.

use pollis_core::diag;

#[cfg(target_os = "linux")]
pub fn watch(webview: &tauri::webview::PlatformWebview) {
    use webkit2gtk::WebViewExt;
    let view = webview.inner();
    view.connect_web_process_terminated(|_, reason| {
        diag!("[webview] the web process ended: {reason:?}");
    });
    view.connect_is_web_process_responsive_notify(|view| {
        if view.is_web_process_responsive() {
            diag!("[webview] the window is responding again");
        } else {
            diag!("[webview] the window stopped responding");
        }
    });
}

#[cfg(target_os = "windows")]
pub fn watch(webview: &tauri::webview::PlatformWebview) -> windows_core::Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
    };
    use webview2_com::ProcessFailedEventHandler;

    let handler = ProcessFailedEventHandler::create(Box::new(|_, args| {
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        if let Some(args) = args {
            // SAFETY: a COM getter on the event's live arguments, writing to a local.
            unsafe { args.ProcessFailedKind(&mut kind)? };
        }
        if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE {
            diag!("[webview] the window stopped responding");
        } else {
            diag!("[webview] a webview process ended: kind {}", kind.0);
        }
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: COM calls on the live WebView2 that `with_webview` hands us on its own thread.
    // The token is only for unsubscribing, which we never do.
    unsafe { webview.controller().CoreWebView2()?.add_ProcessFailed(&handler, &mut token) }
}

/// The builder hook replaces wry's own handler, which reloads the page, so this reloads it too.
#[cfg(target_os = "macos")]
pub fn on_terminated<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    diag!("[webview] the web process ended; reloading the page");
    if let Err(e) = webview.reload() {
        diag!("[webview] could not reload the page: {e}");
    }
}

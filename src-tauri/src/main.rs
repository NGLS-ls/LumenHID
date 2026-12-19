#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let opts = lumen_hid_lib::control_ipc::parse_args(std::env::args().skip(1));
    // Forward launch / device-panel navigation to an already-running instance via Named Pipe
    // before touching WebView2 so external triggers (e.g. NodeLane Island) never spawn duplicates.
    if lumen_hid_lib::control_ipc::forward_if_already_running(&opts) {
        return;
    }

    // Redirect WebView2 user data into executable-adjacent portable directory
    // so the portable .exe leaves zero files in %APPDATA% or Windows Registry.
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            let webview_dir = exe_dir.join("LumenHID.data").join("webview2_cache");
            let _ = std::fs::create_dir_all(&webview_dir);
            std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", webview_dir);
        }
    }

    lumen_hid_lib::run_with_options(opts);
}

//! Native Windows WebView2 desktop call window (`ZaloLite.exe --call-window`).
//!
//! Spawns as an isolated subprocess so WebView2 (`msedgewebview2.exe`) and WebRTC media
//! memory are 100% reclaimed by Windows as soon as the user closes the call window,
//! keeping the main pure-Rust `ZaloLite.exe` process lean (`< 200 MB` RAM).
//!
//! Session credentials (`SavedSession`) are streamed over `stdin` (never passed via `argv`),
//! injected into `ICoreWebView2CookieManager` + `localStorage` (`z_uuid`), and the main Rust
//! WebSocket listener pauses cleanly while the call window is active so Zalo does not kick
//! overlapping WebSocket sessions.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2Controller,
    ICoreWebView2Environment, ICoreWebView2PermissionRequestedEventArgs2, ICoreWebView2Settings2,
    ICoreWebView2_2, COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_CAMERA,
    COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ, COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
    COREWEBVIEW2_PERMISSION_STATE_ALLOW,
};
use webview2_com::{
    take_pwstr, wait_with_pump, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, DocumentTitleChangedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler,
};
use windows::core::{Interface, BOOL, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow,
    ShowWindow, SW_RESTORE, SW_SHOW,
};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Icon as WindowIcon, Window, WindowAttributes, WindowId};

use crate::backend::ApiClient;
use crate::zalo::dpapi::{data_dir, SavedSession};
use crate::zalo_icon;

const ZALO_WEB_CALL_URL: &str = "https://chat.zalo.me/";
const MAX_STDIN_PAYLOAD_BYTES: usize = 512 * 1024;

#[derive(Debug, Serialize, Deserialize)]
struct CallWindowPayload {
    saved: SavedSession,
    target_thread_id: String,
    target_name: String,
}

#[derive(Default)]
struct ActiveCallState {
    child: Option<Child>,
}

static ACTIVE_CALL: std::sync::OnceLock<Arc<Mutex<ActiveCallState>>> = std::sync::OnceLock::new();

fn call_state() -> &'static Arc<Mutex<ActiveCallState>> {
    ACTIVE_CALL.get_or_init(|| Arc::new(Mutex::new(ActiveCallState::default())))
}

struct ChildWinSearch {
    pid: u32,
    hwnd: HWND,
}

unsafe extern "system" fn enum_child_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut ChildWinSearch);
    let mut win_pid = 0_u32;
    let _ = GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
    if win_pid == ctx.pid && IsWindowVisible(hwnd).as_bool() {
        ctx.hwnd = hwnd;
        return BOOL(0);
    }
    BOOL(1)
}

fn focus_process_window(pid: u32) {
    let mut search = ChildWinSearch {
        pid,
        hwnd: HWND::default(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_child_window_proc),
            LPARAM((&mut search as *mut ChildWinSearch) as isize),
        );
        if !search.hwnd.0.is_null() {
            if IsIconic(search.hwnd).as_bool() {
                let _ = ShowWindow(search.hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(search.hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(search.hwnd);
        }
    }
}

/// Launches (or focuses) the isolated Windows WebView2 desktop call window for the active
/// signed-in account, temporarily pausing the Rust WebSocket so Zalo does not treat two
/// concurrent WebSocket connections as a conflicting browser session.
///
/// # Errors
/// Returns a user-facing Vietnamese error if the user is not signed in or spawning fails.
pub fn launch_desktop_call_window(
    api: &ApiClient,
    target_thread_id: &str,
    target_name: &str,
) -> Result<(), String> {
    // Focus an existing call window instead of spawning duplicate WebView2 sessions.
    if let Ok(mut st) = call_state().lock() {
        if let Some(ref mut ch) = st.child {
            match ch.try_wait() {
                Ok(None) => {
                    focus_process_window(ch.id());
                    return Ok(());
                }
                _ => {
                    st.child = None;
                }
            }
        }
    }

    let saved = api.export_saved_session()?;
    let payload = CallWindowPayload {
        saved,
        target_thread_id: target_thread_id.to_string(),
        target_name: target_name.to_string(),
    };
    let payload_bytes = serde_json::to_vec(&payload)
        .map_err(|e| format!("Không đóng gói được dữ liệu phiên gọi: {e}"))?;

    let exe = std::env::current_exe()
        .map_err(|e| format!("Không xác định được đường dẫn ứng dụng: {e}"))?;

    api.pause_ws_for_call()?;

    let mut child = match Command::new(&exe)
        .arg("--call-window")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            api.resume_ws_after_call();
            return Err(format!("Không mở được cửa sổ gọi WebView2: {e}"));
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        if let Err(e) = stdin.write_all(&payload_bytes) {
            let _ = child.kill();
            let _ = child.wait();
            api.resume_ws_after_call();
            return Err(format!("Không truyền được phiên đăng nhập tới cửa sổ gọi: {e}"));
        }
    }

    if let Ok(mut st) = call_state().lock() {
        st.child = Some(child);
    }

    // Reclaim child handle and always resume Rust WebSocket when the call window exits or crashes.
    let api_resume = api.clone();
    thread::spawn(move || {
        loop {
            thread::sleep(std::time::Duration::from_millis(350));
            let exited = match call_state().lock() {
                Ok(mut st) => match st.child.as_mut() {
                    Some(ch) => match ch.try_wait() {
                        Ok(Some(_)) | Err(_) => {
                            st.child = None;
                            true
                        }
                        Ok(None) => false,
                    },
                    None => true,
                },
                Err(p) => {
                    let mut st = p.into_inner();
                    st.child = None;
                    true
                }
            };
            if exited {
                break;
            }
        }
        api_resume.resume_ws_after_call();
    });

    Ok(())
}

/// Terminates any active `--call-window` child process during clean application exit.
pub fn close_active_call_window() {
    if let Ok(mut st) = call_state().lock() {
        if let Some(mut ch) = st.child.take() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }
}

/// Entrypoint for `ZaloLite.exe --call-window`: reads the session payload from `stdin`,
/// creates a native Win32/winit window hosting Microsoft Edge WebView2, pre-injects cookies
/// and `z_uuid` (`imei`), and runs until the user closes the window.
pub fn run_call_window_entrypoint() -> i32 {
    match run_call_window_inner() {
        Ok(()) => 0,
        Err(e) => {
            crate::append_error_log("call-window", &e);
            1
        }
    }
}

fn run_call_window_inner() -> Result<(), String> {
    let mut raw = Vec::new();
    std::io::stdin()
        .take((MAX_STDIN_PAYLOAD_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|e| format!("Đọc dữ liệu stdin thất bại: {e}"))?;
    if raw.is_empty() {
        return Err("Thiếu dữ liệu phiên cho cửa sổ gọi.".to_string());
    }
    if raw.len() > MAX_STDIN_PAYLOAD_BYTES {
        return Err("Dữ liệu phiên vượt kích thước cho phép.".to_string());
    }
    let payload: CallWindowPayload =
        serde_json::from_slice(&raw).map_err(|e| format!("Payload JSON không hợp lệ: {e}"))?;

    unsafe {
        // WebView2 requires STA COM initialization on the UI thread.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let event_loop = EventLoop::new().map_err(|e| format!("EventLoop init failed: {e}"))?;
    let mut app = CallWindowApp {
        payload,
        window: None,
        controller: None,
        webview: None,
        init_error: None,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|e| format!("EventLoop run failed: {e}"))?;

    if let Some(err) = app.init_error {
        return Err(err);
    }
    Ok(())
}

struct CallWindowApp {
    payload: CallWindowPayload,
    window: Option<Window>,
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    init_error: Option<String>,
}

impl ApplicationHandler for CallWindowApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let title = if self.payload.target_name.trim().is_empty() {
            "Zalo Lite — Cuộc gọi".to_string()
        } else {
            format!("Zalo Lite — Cuộc gọi ({})", self.payload.target_name.trim())
        };
        let mut attrs = WindowAttributes::default()
            .with_title(title)
            .with_inner_size(LogicalSize::new(980.0_f64, 680.0_f64))
            .with_min_inner_size(LogicalSize::new(640.0_f64, 480.0_f64));
        let rgba = zalo_icon::generate_zalo_rgba(32);
        if let Ok(icon) = WindowIcon::from_rgba(rgba, 32, 32) {
            attrs = attrs.with_window_icon(Some(icon));
        }

        let win = match event_loop.create_window(attrs) {
            Ok(w) => w,
            Err(e) => {
                self.init_error = Some(format!("Tạo cửa sổ gọi thất bại: {e}"));
                event_loop.exit();
                return;
            }
        };

        let hwnd = match extract_hwnd(&win) {
            Ok(h) => h,
            Err(e) => {
                self.init_error = Some(e);
                event_loop.exit();
                return;
            }
        };

        match init_webview2_for_hwnd(&win, hwnd, &self.payload) {
            Ok((controller, webview)) => {
                self.controller = Some(controller);
                self.webview = Some(webview);
                self.window = Some(win);
            }
            Err(e) => {
                self.init_error = Some(e);
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                if let Some(ctrl) = self.controller.take() {
                    unsafe {
                        let _ = ctrl.Close();
                    }
                }
                self.webview = None;
                self.window = None;
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                if let Some(ref ctrl) = self.controller {
                    unsafe {
                        let _ = ctrl.SetBounds(RECT {
                            left: 0,
                            top: 0,
                            right: size.width as i32,
                            bottom: size.height as i32,
                        });
                    }
                }
            }
            _ => {}
        }
    }
}

fn extract_hwnd(win: &Window) -> Result<HWND, String> {
    let handle = win
        .window_handle()
        .map_err(|e| format!("Không lấy được window handle: {e}"))?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Ok(HWND(h.hwnd.get() as *mut std::ffi::c_void)),
        _ => Err("Window handle không phải Win32.".to_string()),
    }
}

fn init_webview2_for_hwnd(
    win: &Window,
    hwnd: HWND,
    payload: &CallWindowPayload,
) -> Result<(ICoreWebView2Controller, ICoreWebView2), String> {
    let udf = data_dir().join("webview-call");
    let _ = std::fs::create_dir_all(&udf);
    let udf_wide = HSTRING::from(udf.to_string_lossy().as_ref());

    let (env_tx, env_rx) = mpsc::channel::<Result<ICoreWebView2Environment, String>>();
    let env_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
        move |res, env_opt| {
            let out = match res {
                Ok(()) => env_opt.ok_or_else(|| "WebView2 trả về environment rỗng".to_string()),
                Err(e) => Err(format!("Khởi tạo WebView2 Runtime thất bại: {e}")),
            };
            let _ = env_tx.send(out);
            Ok(())
        },
    ));
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &udf_wide,
            None,
            &env_handler,
        )
        .map_err(|e| format!("Không gọi được WebView2 Runtime (hãy kiểm tra Microsoft Edge WebView2 đã cài chưa): {e}"))?;
    }
    let env = wait_with_pump(env_rx)
        .map_err(|e| format!("Chờ WebView2 environment thất bại: {e}"))??;

    let (ctrl_tx, ctrl_rx) = mpsc::channel::<Result<ICoreWebView2Controller, String>>();
    let ctrl_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |res, ctrl_opt| {
            let out = match res {
                Ok(()) => ctrl_opt.ok_or_else(|| "WebView2 trả về controller rỗng".to_string()),
                Err(e) => Err(format!("Tạo WebView2 controller thất bại: {e}")),
            };
            let _ = ctrl_tx.send(out);
            Ok(())
        },
    ));
    unsafe {
        env.CreateCoreWebView2Controller(hwnd, &ctrl_handler)
            .map_err(|e| format!("CreateCoreWebView2Controller failed: {e}"))?;
    }
    let controller = wait_with_pump(ctrl_rx)
        .map_err(|e| format!("Chờ WebView2 controller thất bại: {e}"))??;

    let size = win.inner_size();
    let webview = unsafe {
        let _ = controller.SetBounds(RECT {
            left: 0,
            top: 0,
            right: size.width as i32,
            bottom: size.height as i32,
        });
        let _ = controller.SetIsVisible(true);
        controller
            .CoreWebView2()
            .map_err(|e| format!("Lấy CoreWebView2 thất bại: {e}"))?
    };

    configure_and_navigate(&webview, payload)
        .map_err(|e| format!("Cấu hình phiên WebView2 thất bại: {e}"))?;

    Ok((controller, webview))
}

fn configure_and_navigate(
    webview: &ICoreWebView2,
    payload: &CallWindowPayload,
) -> windows::core::Result<()> {
    unsafe {
        let settings = webview.Settings()?;
        let _ = settings.SetAreDevToolsEnabled(false);
        let _ = settings.SetAreDefaultContextMenusEnabled(true);
        if let Ok(settings2) = settings.cast::<ICoreWebView2Settings2>() {
            if !payload.saved.user_agent.trim().is_empty() {
                let _ = settings2.SetUserAgent(&HSTRING::from(&payload.saved.user_agent));
            }
        }

        if let Ok(wv2) = webview.cast::<ICoreWebView2_2>() {
            if let Ok(cm) = wv2.CookieManager() {
                let _ = cm.DeleteAllCookies();
                for (name, value, domain, path) in extract_cookie_entries(&payload.saved.cookie) {
                    if let Ok(cookie) = cm.CreateCookie(
                        &HSTRING::from(name.as_str()),
                        &HSTRING::from(value.as_str()),
                        &HSTRING::from(domain.as_str()),
                        &HSTRING::from(path.as_str()),
                    ) {
                        let _ = cookie.SetIsSecure(true);
                        let _ = cm.AddOrUpdateCookie(&cookie);
                    }
                }
            }
        }

        // Guard top-level navigation to trusted Zalo domains only.
        let mut nav_token = 0_i64;
        let nav_handler = NavigationStartingEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let mut uri_raw = PWSTR::null();
                if args.Uri(&mut uri_raw).is_ok() {
                    let uri = take_pwstr(uri_raw);
                    if let Ok(parsed) = Url::parse(&uri) {
                        crate::append_error_log(
                            "call-window",
                            &format!(
                                "nav host={} path={}",
                                parsed.host_str().unwrap_or(""),
                                parsed.path()
                            ),
                        );
                    }
                    if !is_allowed_zalo_webview_url(&uri) {
                        let _ = args.SetCancel(true);
                    }
                }
            }
            Ok(())
        }));
        let _ = webview.add_NavigationStarting(&nav_handler, &mut nav_token);

        let mut title_token = 0_i64;
        let title_handler = DocumentTitleChangedEventHandler::create(Box::new(move |sender, _args| {
            if let Some(wv) = sender {
                let mut title_raw = PWSTR::null();
                if wv.DocumentTitle(&mut title_raw).is_ok() {
                    let title = take_pwstr(title_raw);
                    crate::append_error_log("call-window", &format!("title={title}"));
                }
            }
            Ok(())
        }));
        let _ = webview.add_DocumentTitleChanged(&title_handler, &mut title_token);

        // Allow Zalo Web call popups (`window.open` to chat.zalo.me / zalo.me / zavi.me), block external popups.
        let mut new_win_token = 0_i64;
        let new_win_handler = NewWindowRequestedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let mut uri_raw = PWSTR::null();
                if args.Uri(&mut uri_raw).is_ok() {
                    let uri = take_pwstr(uri_raw);
                    if !is_allowed_zalo_webview_url(&uri) {
                        let _ = args.SetHandled(true);
                    }
                }
            }
            Ok(())
        }));
        let _ = webview.add_NewWindowRequested(&new_win_handler, &mut new_win_token);

        // Auto-grant Microphone, Camera, and Clipboard-Read permissions exclusively for Zalo origins.
        let mut perm_token = 0_i64;
        let perm_handler = PermissionRequestedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let mut uri_raw = PWSTR::null();
                let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                if args.Uri(&mut uri_raw).is_ok() && args.PermissionKind(&mut kind).is_ok() {
                    let uri = take_pwstr(uri_raw);
                    let media_perm = kind == COREWEBVIEW2_PERMISSION_KIND_MICROPHONE
                        || kind == COREWEBVIEW2_PERMISSION_KIND_CAMERA
                        || kind == COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ;
                    if media_perm && is_allowed_zalo_webview_url(&uri) {
                        let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW);
                        if let Ok(args2) = args.cast::<ICoreWebView2PermissionRequestedEventArgs2>() {
                            let _ = args2.SetHandled(true);
                        }
                    }
                }
            }
            Ok(())
        }));
        let _ = webview.add_PermissionRequested(&perm_handler, &mut perm_token);

        // Inject `z_uuid` / `sh_imei` safely into Zalo's localStorage before page scripts run.
        let imei_lit = serde_json::to_string(&payload.saved.imei).unwrap_or_else(|_| "\"\"".into());
        let init_js = format!(
            "try{{if(location.hostname.endsWith('zalo.me')){{localStorage.setItem('z_uuid',{imei_lit});localStorage.setItem('sh_imei',{imei_lit});}}}}catch(_){{}}"
        );
        webview.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(init_js), None)?;
        webview.Navigate(&HSTRING::from(ZALO_WEB_CALL_URL))?;
    }
    Ok(())
}

fn extract_cookie_entries(val: &Value) -> Vec<(String, String, String, String)> {
    let arr_opt = val
        .as_array()
        .or_else(|| val.get("cookies").and_then(|v| v.as_array()));
    let Some(items) = arr_opt else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let name = item
            .get("key")
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if name.is_empty() {
            continue;
        }
        let value = item
            .get("value")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let raw_domain = item
            .get("domain")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .unwrap_or("chat.zalo.me");
        let host_only = item.get("hostOnly").and_then(|v| v.as_bool());
        // Chromium WebView2 requires a leading '.' on domain cookies (`hostOnly = false`) so
        // cookies like `zpsid` (.zalo.me) and `zpw_sek` (.chat.zalo.me) are sent to subdomains
        // such as `jr.chat.zalo.me` and `wpa.chat.zalo.me`.
        let domain = if host_only == Some(false)
            || raw_domain.eq_ignore_ascii_case("zalo.me")
            || raw_domain.eq_ignore_ascii_case("chat.zalo.me")
            || raw_domain.eq_ignore_ascii_case("zaloapp.com")
        {
            if raw_domain.starts_with('.') {
                raw_domain.to_string()
            } else {
                format!(".{raw_domain}")
            }
        } else {
            raw_domain.to_string()
        };
        let path = item
            .get("path")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|p| p.starts_with('/'))
            .unwrap_or("/")
            .to_string();
        out.push((name.to_string(), value, domain, path));
    }
    out
}

/// Validates that `raw_url` belongs to an allowed Zalo origin or safe WebView internal scheme.
pub fn is_allowed_zalo_webview_url(raw_url: &str) -> bool {
    if raw_url == "about:blank" || raw_url.starts_with("blob:https://") || raw_url.starts_with("data:") {
        return true;
    }
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host_lc = host.to_ascii_lowercase();
    let allowed_suffixes = ["zalo.me", "zdn.vn", "zadn.vn", "zaloapp.com", "zavi.me"];
    allowed_suffixes
        .iter()
        .any(|sfx| host_lc == *sfx || host_lc.ends_with(&format!(".{sfx}")))
}

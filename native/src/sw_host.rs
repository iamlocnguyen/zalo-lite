//! Zero-OpenGL CPU software rendering host for `egui` (`winit` + `egui-winit` + `softbuffer` +
//! `egui_software_backend`). Eliminates GPU/OpenGL driver DLL overhead (~70+ MB commit) while
//! preserving full System Tray hide/restore, `ViewportCommand` routing, Vietnamese IME, and
//! zero-CPU idle sleeping.
use std::collections::hash_map::DefaultHasher;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{ViewportBuilder, ViewportCommand, ViewportEvent, ViewportId, ViewportInfo};
use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};
use egui_winit::ActionRequested;
use softbuffer::{Context as SoftContext, Surface as SoftSurface};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{Window, WindowId};

/// Returns the elapsed seconds since the last keyboard or mouse input event seen by the host.
/// Used by the App Lock Screen idle timer without polling OS input hooks.
pub fn last_user_activity_idle_secs(ctx: &egui::Context) -> u64 {
    ctx.data(|d| {
        d.get_temp::<u64>(egui::Id::new("sw_host_idle_secs"))
            .unwrap_or(0)
    })
}

/// Resets the host idle-activity timestamp (e.g. immediately after unlocking the App Lock Screen).
pub fn reset_user_activity_timer(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::new("sw_host_reset_idle"), true);
        d.insert_temp(egui::Id::new("sw_host_idle_secs"), 0u64);
    });
}

/// Returns `true` while Windows IME/TSF has an active preedit composition or committed
/// text in the current frame so `Enter` does not accidentally submit chat messages.
pub fn is_ime_busy(ctx: &egui::Context) -> bool {
    ctx.data(|d| {
        d.get_temp::<bool>(egui::Id::new("sw_host_ime_busy"))
            .unwrap_or(false)
    })
}

/// Consumes a platform `ActionRequested::Paste` signal emitted by `egui-winit`
/// (which fires on `Ctrl+V` even when clipboard holds an image instead of text).
pub fn take_platform_paste_signal(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| {
        let had = d
            .get_temp::<bool>(egui::Id::new("sw_host_paste_action"))
            .unwrap_or(false);
        if had {
            d.insert_temp(egui::Id::new("sw_host_paste_action"), false);
        }
        had
    })
}

/// Returns `true` when Windows native DWM frame subclassing is active (rounded corners,
/// native drop shadow, Aero Snap, and `WM_NCHITTEST` edge resizing).
pub fn is_native_frame_active() -> bool {
    #[cfg(windows)]
    {
        win_frame::is_active()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns `true` when the cursor is hovering over the native `HTMAXBUTTON` region
/// so `egui` can paint the matching hover highlight while Windows 11 shows Snap Layouts.
pub fn is_native_max_btn_hovered() -> bool {
    #[cfg(windows)]
    {
        win_frame::is_max_btn_hovered()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Updates the native Win32 DWM immersive dark mode and optional border color on theme switch.
pub fn set_native_window_theme(ctx: &egui::Context, is_dark: bool, border_rgb: Option<u32>) {
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::new("sw_host_dwm_theme"), (is_dark, border_rgb));
    });
}

/// Publishes the live custom titlebar height and control-button geometry (in logical points)
/// to the Win32 `WM_NCHITTEST` handler so native drag, resize, and Win11 Snap Layouts match 1:1.
pub fn set_native_titlebar_metrics(
    titlebar_h_pt: f32,
    controls_w_pt: f32,
    max_btn_right_offsets_pt: Option<(f32, f32)>,
) {
    #[cfg(windows)]
    win_frame::set_titlebar_metrics(titlebar_h_pt, controls_w_pt, max_btn_right_offsets_pt);
    #[cfg(not(windows))]
    let _ = (titlebar_h_pt, controls_w_pt, max_btn_right_offsets_pt);
}

/// Requests switching the native window between compact login (`420x644`) and main (`1000x720`) sizing.
pub fn request_window_size_mode(ctx: &egui::Context, compact_login: bool) {
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::new("sw_host_compact_login"), compact_login);
    });
}

/// Application trait implemented by `ZaloLiteApp` to run inside [`run_software_app`].
pub trait SwApp {
    /// Runs one immediate-mode UI/event frame with `ctx`.
    fn update_frame(&mut self, ctx: &egui::Context);

    /// Returns `true` when the window is hidden to the System Tray (`Visible(false)`).
    fn is_hidden_to_tray(&self) -> bool;

    /// Releases transient UI caches and trims memory when entering the System Tray.
    fn release_hidden_resources(&mut self, ctx: &egui::Context);

    /// Releases heavy transient overlays and trims memory when minimized to the taskbar,
    /// keeping active messages and avatars warm for instant restore like Zalo PC.
    fn release_minimized_resources(&mut self, _ctx: &egui::Context) {}

    /// Reloads visible state from SQLite when restored from the System Tray.
    fn on_restored_from_tray(&mut self, ctx: &egui::Context);

    /// Synchronizes app visibility state if the OS window was shown externally (e.g. Win32 fallback).
    fn ensure_visible_from_os(&mut self) {}

    /// Releases idle backend/SQLite buffers when the UI has been inactive for several seconds.
    fn on_idle_trim(&mut self) {}

    /// Returns `true` when an active animation, indicator, or capture requires sub-160ms background repaints.
    fn has_visible_animation(&self) -> bool {
        false
    }
}

/// Returns `true` when opt-in software-render frame timing telemetry is enabled via `ZALO_LITE_PERF_LOG=1`.
fn perf_log_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("ZALO_LITE_PERF_LOG")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    })
}

/// Aggregated software-render timing metrics logged every 60 frames when `ZALO_LITE_PERF_LOG=1`.
#[derive(Default)]
struct PerfStats {
    rendered_frames: u32,
    skipped_frames: u32,
    egui_us: u64,
    hash_us: u64,
    tess_us: u64,
    render_us: u64,
    present_us: u64,
    max_total_us: u64,
}

impl PerfStats {
    fn record_skip(&mut self, egui_us: u64, hash_us: u64) {
        self.skipped_frames += 1;
        self.egui_us += egui_us;
        self.hash_us += hash_us;
        let total = egui_us + hash_us;
        if total > self.max_total_us {
            self.max_total_us = total;
        }
        self.maybe_flush();
    }

    fn record_render(
        &mut self,
        egui_us: u64,
        hash_us: u64,
        tess_us: u64,
        render_us: u64,
        present_us: u64,
    ) {
        self.rendered_frames += 1;
        self.egui_us += egui_us;
        self.hash_us += hash_us;
        self.tess_us += tess_us;
        self.render_us += render_us;
        self.present_us += present_us;
        let total = egui_us + hash_us + tess_us + render_us + present_us;
        if total > self.max_total_us {
            self.max_total_us = total;
        }
        self.maybe_flush();
    }

    fn maybe_flush(&mut self) {
        let total_frames = self.rendered_frames + self.skipped_frames;
        if total_frames < 60 {
            return;
        }
        let n_all = total_frames.max(1) as f64;
        let n_ren = self.rendered_frames.max(1) as f64;
        crate::append_error_log(
            "perf",
            &format!(
                "frames={} (ren={}, skip={}) avg_ms: egui={:.2} hash={:.2} tess={:.2} render={:.2} present={:.2} max_total={:.2}",
                total_frames,
                self.rendered_frames,
                self.skipped_frames,
                self.egui_us as f64 / 1000.0 / n_all,
                self.hash_us as f64 / 1000.0 / n_all,
                self.tess_us as f64 / 1000.0 / n_ren,
                self.render_us as f64 / 1000.0 / n_ren,
                self.present_us as f64 / 1000.0 / n_ren,
                self.max_total_us as f64 / 1000.0,
            ),
        );
        *self = Self::default();
    }
}

#[derive(Debug)]
enum HostEvent {
    RequestRepaint {
        when: Instant,
        cumulative_pass_nr: u64,
    },
}

/// Runs `app_factory` inside a zero-OpenGL CPU software-rendered `winit` event loop.
///
/// # Arguments
/// * `viewport_builder` - Initial window title, size, minimum size, and RGBA icon.
/// * `app_factory` - Closure constructing the [`SwApp`] once `egui::Context` is ready.
///
/// # Errors
/// Returns a descriptive error string if the `winit` event loop fails to initialize or run.
pub fn run_software_app<A, F>(
    viewport_builder: ViewportBuilder,
    app_factory: F,
) -> Result<(), String>
where
    A: SwApp + 'static,
    F: FnOnce(&egui::Context) -> A,
{
    let event_loop = EventLoop::<HostEvent>::with_user_event()
        .build()
        .map_err(|e| format!("Khởi tạo winit EventLoop thất bại: {e}"))?;
    let proxy = event_loop.create_proxy();

    let egui_ctx = egui::Context::default();
    install_repaint_callback(&egui_ctx, proxy);

    let app = app_factory(&egui_ctx);
    let mut host = SoftwareHost {
        egui_ctx,
        viewport_builder,
        app,
        renderer: EguiSoftwareRender::new(ColorFieldOrder::Bgra),
        window: None,
        sb_ctx: None,
        surface: None,
        last_surface_size: None,
        last_shapes_fp: None,
        last_ppp: 0.0,
        app_requested_redraw: false,
        egui_state: None,
        vp_info: ViewportInfo::default(),
        first_frame: true,
        pending_close_requested: false,
        was_hidden: false,
        was_minimized: false,
        in_render: false,
        render_requested: false,
        next_repaint_at: None,
        next_idle_trim_at: None,
        last_user_activity_at: Instant::now(),
        queued_egui_events: VecDeque::new(),
        ime_composing: false,
        ime_commit_this_frame: false,
        modifiers: ModifiersState::empty(),
        window_focused: true,
        pending_image_paste: false,
        init_error: None,
        perf: PerfStats::default(),
        last_dwm_theme: None,
        last_compact_login: None,
    };

    event_loop
        .run_app(&mut host)
        .map_err(|e| format!("Lỗi vòng lặp cửa sổ winit: {e}"))?;

    if let Some(err) = host.init_error {
        return Err(err);
    }
    Ok(())
}

/// Returns `true` when `event` is a non-repeating Paste keyboard chord (`Ctrl+V` on Windows,
/// `Cmd+V` on macOS, `Shift+Insert`, or `Paste` media key) without `Alt`/`AltGr`.
fn is_paste_chord(event: &KeyEvent, modifiers: ModifiersState) -> bool {
    if event.state != ElementState::Pressed || event.repeat || modifiers.alt_key() {
        return false;
    }
    #[cfg(target_os = "macos")]
    let cmd_only = modifiers.super_key() && !modifiers.control_key();
    #[cfg(not(target_os = "macos"))]
    let cmd_only = modifiers.control_key() && !modifiers.super_key();

    match event.logical_key.as_ref() {
        Key::Named(NamedKey::Paste) => true,
        Key::Named(NamedKey::Insert) => modifiers.shift_key() && !modifiers.control_key() && !modifiers.super_key(),
        Key::Character(c) if c.is_ascii() => cmd_only && c.eq_ignore_ascii_case("v"),
        _ => cmd_only && event.physical_key == PhysicalKey::Code(KeyCode::KeyV),
    }
}

fn install_repaint_callback(egui_ctx: &egui::Context, proxy: EventLoopProxy<HostEvent>) {
    egui_ctx.set_request_repaint_callback(move |info| {
        if info.viewport_id != ViewportId::ROOT {
            return;
        }
        let when = Instant::now() + info.delay;
        let _ = proxy.send_event(HostEvent::RequestRepaint {
            when,
            cumulative_pass_nr: info.current_cumulative_pass_nr,
        });
    });
}

struct SoftwareHost<A: SwApp> {
    egui_ctx: egui::Context,
    viewport_builder: ViewportBuilder,
    app: A,
    renderer: EguiSoftwareRender,
    window: Option<Arc<Window>>,
    sb_ctx: Option<SoftContext<Arc<Window>>>,
    surface: Option<SoftSurface<Arc<Window>, Arc<Window>>>,
    last_surface_size: Option<(u32, u32)>,
    last_shapes_fp: Option<(u64, u64, usize)>,
    last_ppp: f32,
    app_requested_redraw: bool,
    egui_state: Option<egui_winit::State>,
    vp_info: ViewportInfo,
    first_frame: bool,
    pending_close_requested: bool,
    was_hidden: bool,
    was_minimized: bool,
    in_render: bool,
    render_requested: bool,
    next_repaint_at: Option<Instant>,
    next_idle_trim_at: Option<Instant>,
    last_user_activity_at: Instant,
    queued_egui_events: VecDeque<egui::Event>,
    ime_composing: bool,
    ime_commit_this_frame: bool,
    modifiers: ModifiersState,
    window_focused: bool,
    pending_image_paste: bool,
    init_error: Option<String>,
    perf: PerfStats,
    last_dwm_theme: Option<(bool, Option<u32>)>,
    last_compact_login: Option<bool>,
}

impl<A: SwApp> SoftwareHost<A> {
    /// Applies pending `egui` texture uploads/frees into `EguiSoftwareRender` using a 1x1 dummy target
    /// so freed `TextureHandle` pixel buffers are released immediately when hidden or minimized.
    fn flush_texture_delta(&mut self, delta: &egui::TexturesDelta) {
        if delta.is_empty() {
            return;
        }
        let mut dummy = [[0u8; 4]; 1];
        let mut target = BufferMutRef::new(&mut dummy, 1, 1);
        self.renderer.render(&mut target, &[], delta, 1.0);
    }

    fn ensure_surface<'s>(
        surface: &'s mut Option<SoftSurface<Arc<Window>, Arc<Window>>>,
        window: &Option<Arc<Window>>,
        sb_ctx: &Option<SoftContext<Arc<Window>>>,
    ) -> Result<&'s mut SoftSurface<Arc<Window>, Arc<Window>>, String> {
        if surface.is_none() {
            let win = window
                .as_ref()
                .ok_or_else(|| "Window chưa được khởi tạo".to_string())?;
            let ctx = sb_ctx
                .as_ref()
                .ok_or_else(|| "softbuffer::Context chưa được khởi tạo".to_string())?;
            let created = SoftSurface::new(ctx, Arc::clone(win))
                .map_err(|e| format!("Tạo softbuffer::Surface thất bại: {e}"))?;
            *surface = Some(created);
        }
        Ok(surface.as_mut().expect("surface initialized"))
    }

    fn request_win_redraw(&mut self) {
        if let Some(win) = self.window.as_ref() {
            self.app_requested_redraw = true;
            win.request_redraw();
        }
    }

    /// Schedules the next repaint, clamping unfocused idle animations to `>= 160ms`.
    fn schedule_throttled_repaint(&mut self, repaint_delay: Duration) {
        if repaint_delay >= Duration::from_secs(3600) {
            return;
        }
        let effective_delay = if !self.window_focused
            && !self.app.has_visible_animation()
            && repaint_delay > Duration::ZERO
        {
            repaint_delay.max(Duration::from_millis(160))
        } else {
            repaint_delay
        };
        self.schedule_repaint(effective_delay);
    }

    fn schedule_repaint(&mut self, delay: Duration) {
        if self.window.is_some() {
            if delay.is_zero() {
                self.next_repaint_at = None;
                self.request_win_redraw();
            } else if delay < Duration::from_secs(3600) {
                let target = Instant::now() + delay;
                self.next_repaint_at = Some(match self.next_repaint_at {
                    Some(prev) => prev.min(target),
                    None => target,
                });
            }
        }
    }

    /// Requests a Win32 redraw when visible, or runs one immediate host frame when hidden/minimized
    /// because Windows suppresses `WM_PAINT` for invisible or minimized windows.
    fn wake_or_redraw(&mut self, event_loop: &ActiveEventLoop) {
        let Some(win) = self.window.as_ref() else {
            return;
        };
        let visible = win.is_visible().unwrap_or(!self.was_hidden);
        let minimized = win.is_minimized().unwrap_or(false);
        if self.was_hidden || !visible || minimized {
            self.render_egui_frame(event_loop, false);
        } else {
            self.request_win_redraw();
        }
    }

    /// Runs one `egui` frame with re-entrancy protection so nested repaint requests never
    /// invoke `egui_ctx.run()` recursively.
    fn render_egui_frame(&mut self, event_loop: &ActiveEventLoop, is_os_expose: bool) {
        if self.in_render {
            self.render_requested = true;
            return;
        }
        self.in_render = true;
        self.render_egui_frame_inner(event_loop, is_os_expose);
        self.in_render = false;

        if self.render_requested {
            self.render_requested = false;
            // Re-schedule automatically only while visible; hidden tray mode wakes strictly on events.
            if !self.was_hidden {
                self.request_win_redraw();
            }
        }
    }

    fn render_egui_frame_inner(&mut self, event_loop: &ActiveEventLoop, is_os_expose: bool) {
        let Some(win) = self.window.as_ref().map(Arc::clone) else {
            return;
        };
        let Some(state) = self.egui_state.as_mut() else {
            return;
        };

        // If an external process showed the HWND via Win32 fallback without TrayCommand, sync app state.
        if self.was_hidden
            && !self.pending_close_requested
            && win.is_visible().unwrap_or(false)
            && self.app.is_hidden_to_tray()
        {
            self.app.ensure_visible_from_os();
        }

        let mut raw_input = state.take_egui_input(&win);
        while let Some(ev) = self.queued_egui_events.pop_front() {
            raw_input.events.push(ev);
        }
        egui_winit::update_viewport_info(&mut self.vp_info, &self.egui_ctx, &win, self.first_frame);
        self.first_frame = false;
        raw_input
            .viewports
            .insert(ViewportId::ROOT, self.vp_info.clone());

        let ime_busy = self.ime_composing || self.ime_commit_this_frame;
        let image_paste = std::mem::take(&mut self.pending_image_paste);
        let reset_idle = self.egui_ctx.data_mut(|d| {
            let r = d
                .get_temp::<bool>(egui::Id::new("sw_host_reset_idle"))
                .unwrap_or(false);
            if r {
                d.insert_temp(egui::Id::new("sw_host_reset_idle"), false);
            }
            r
        });
        if reset_idle {
            self.last_user_activity_at = Instant::now();
        }
        let idle_secs = self.last_user_activity_at.elapsed().as_secs();
        self.egui_ctx.data_mut(|d| {
            d.insert_temp(egui::Id::new("sw_host_ime_busy"), ime_busy);
            d.insert_temp(egui::Id::new("sw_host_paste_action"), image_paste);
            d.insert_temp(egui::Id::new("sw_host_idle_secs"), idle_secs);
        });

        let perf_on = perf_log_enabled();
        let t_egui = if perf_on { Some(Instant::now()) } else { None };
        let full_output = self.egui_ctx.run(raw_input, |ctx| {
            self.app.update_frame(ctx);
        });
        let egui_us = t_egui.map(|t| t.elapsed().as_micros() as u64).unwrap_or(0);
        self.ime_commit_this_frame = false;
        self.egui_ctx.data_mut(|d| {
            d.insert_temp(egui::Id::new("sw_host_paste_action"), false);
        });

        state.handle_platform_output(&win, full_output.platform_output);

        // Inspect close/cancel commands before forwarding viewport commands to winit.
        let pending_close = self.pending_close_requested;
        let mut should_close = pending_close;
        self.pending_close_requested = false;
        let mut repaint_delay = Duration::MAX;
        let mut saw_close_cmd = false;
        let mut saw_cancel_cmd = false;

        if let Some(vp_out) = full_output.viewport_output.get(&ViewportId::ROOT) {
            repaint_delay = vp_out.repaint_delay;
            for cmd in &vp_out.commands {
                match cmd {
                    ViewportCommand::Close => {
                        should_close = true;
                        saw_close_cmd = true;
                    }
                    ViewportCommand::CancelClose => {
                        should_close = false;
                        saw_cancel_cmd = true;
                    }
                    _ => {}
                }
            }
            let mut actions: Vec<ActionRequested> = Vec::new();
            egui_winit::process_viewport_commands(
                &self.egui_ctx,
                &mut self.vp_info,
                vp_out.commands.iter().cloned(),
                &win,
                &mut actions,
            );
            for act in actions {
                match act {
                    ActionRequested::Cut => self.queued_egui_events.push_back(egui::Event::Cut),
                    ActionRequested::Copy => self.queued_egui_events.push_back(egui::Event::Copy),
                    ActionRequested::Paste => {
                        let text = state.clipboard_text().filter(|t| !t.is_empty());
                        if let Some(txt) = text {
                            self.queued_egui_events
                                .push_back(egui::Event::Paste(txt.replace("\r\n", "\n")));
                        } else if crate::win_clip::clipboard_has_image_no_text() {
                            self.pending_image_paste = true;
                        }
                        self.app_requested_redraw = true;
                        win.request_redraw();
                    }
                    _ => {}
                }
            }
        }
        self.vp_info.events.clear();

        if should_close {
            crate::append_error_log(
                "sw_host",
                &format!(
                    "exiting event_loop (pending_close={}, saw_close_cmd={}, saw_cancel_cmd={})",
                    pending_close, saw_close_cmd, saw_cancel_cmd
                ),
            );
            win.set_visible(false);
            self.surface = None;
            self.last_surface_size = None;
            self.last_shapes_fp = None;
            self.last_ppp = 0.0;
            event_loop.exit();
            return;
        }

        let is_hidden = self.app.is_hidden_to_tray();
        if let Some(theme_req) = self
            .egui_ctx
            .data(|d| d.get_temp::<(bool, Option<u32>)>(egui::Id::new("sw_host_dwm_theme")))
        {
            if self.last_dwm_theme != Some(theme_req) {
                self.last_dwm_theme = Some(theme_req);
                #[cfg(windows)]
                win_frame::apply_theme(&win, theme_req.0, theme_req.1);
            }
        }
        if let Some(compact_login) = self
            .egui_ctx
            .data(|d| d.get_temp::<bool>(egui::Id::new("sw_host_compact_login")))
        {
            if self.last_compact_login != Some(compact_login) {
                let prev = self.last_compact_login;
                self.last_compact_login = Some(compact_login);
                // Only adjust size when crossing between login & main workspace so user resizes persist.
                if prev.is_some() || compact_login {
                    let is_max = win.is_maximized();
                    if compact_login {
                        if is_max {
                            win.set_maximized(false);
                        }
                        win.set_min_inner_size(Some(winit::dpi::LogicalSize::new(420.0_f64, 620.0_f64)));
                        let _ = win.request_inner_size(winit::dpi::LogicalSize::new(420.0_f64, 644.0_f64));
                    } else {
                        win.set_min_inner_size(Some(winit::dpi::LogicalSize::new(550.0_f64, 680.0_f64)));
                        let _ = win.request_inner_size(winit::dpi::LogicalSize::new(1000.0_f64, 720.0_f64));
                    }
                    if let Some(mon) = win.current_monitor() {
                        let scale = win.scale_factor();
                        let target_w = ((if compact_login { 420.0 } else { 1000.0 }) * scale).round() as i32;
                        let target_h = ((if compact_login { 644.0 } else { 720.0 }) * scale).round() as i32;
                        let mon_pos = mon.position();
                        let mon_size = mon.size();
                        let taskbar_margin = (56.0 * scale).round() as i32;
                        let usable_h = (mon_size.height as i32 - taskbar_margin).max(320);
                        let x = mon_pos.x + ((mon_size.width as i32 - target_w) / 2).max(0);
                        let y = mon_pos.y + ((usable_h - target_h) / 2).max(0);
                        win.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
                    }
                }
            }
        }
        if is_hidden && !self.was_hidden {
            // Free the Win32 DIB surface, software textures, and UI caches immediately when hidden in tray.
            self.surface = None;
            self.last_surface_size = None;
            self.last_shapes_fp = None;
            self.last_ppp = 0.0;
            self.next_repaint_at = None;
            self.next_idle_trim_at = None;
            self.flush_texture_delta(&full_output.textures_delta);
            self.app.release_hidden_resources(&self.egui_ctx);
            let freed = self.egui_ctx.tex_manager().write().take_delta();
            self.flush_texture_delta(&freed);
            crate::win_mem::trim_current_process();
            self.was_hidden = true;
            return;
        }
        if !is_hidden && self.was_hidden {
            self.was_hidden = false;
            self.app.on_restored_from_tray(&self.egui_ctx);
            self.request_win_redraw();
        }
        if is_hidden {
            self.next_repaint_at = None;
            self.next_idle_trim_at = None;
            return;
        }

        let minimized = win.is_minimized().unwrap_or(false);
        if minimized && !self.was_minimized {
            self.surface = None;
            self.last_surface_size = None;
            self.last_shapes_fp = None;
            self.last_ppp = 0.0;
            self.next_repaint_at = None;
            self.next_idle_trim_at = None;
            self.flush_texture_delta(&full_output.textures_delta);
            self.app.release_minimized_resources(&self.egui_ctx);
            let freed = self.egui_ctx.tex_manager().write().take_delta();
            self.flush_texture_delta(&freed);
            crate::win_mem::trim_current_process();
            self.was_minimized = true;
            return;
        }
        if !minimized && self.was_minimized {
            self.was_minimized = false;
            self.request_win_redraw();
        }

        let size = win.inner_size();
        if !minimized && size.width > 0 && size.height > 0 {
            if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) {
                let dims = (w.get(), h.get());
                let t_hash = if perf_on { Some(Instant::now()) } else { None };
                let next_fp = compute_shapes_fingerprint(
                    &full_output.shapes,
                    full_output.pixels_per_point,
                );
                let hash_us = t_hash.map(|t| t.elapsed().as_micros() as u64).unwrap_or(0);
                let shapes_unchanged = self.surface.is_some()
                    && self.last_surface_size == Some(dims)
                    && full_output.textures_delta.is_empty()
                    && (self.last_ppp - full_output.pixels_per_point).abs() < f32::EPSILON
                    && self.last_shapes_fp.is_some()
                    && self.last_shapes_fp == next_fp;

                if shapes_unchanged {
                    // Why: mouse moves, focus flips, and idle timers often emit identical shapes;
                    // skip tessellation + full-buffer zeroing + software rasterization unless an
                    // OS expose requires re-presenting the existing DIB (age == 1).
                    let mut presented_cached = !is_os_expose;
                    if is_os_expose {
                        if let Some(surface) = self.surface.as_mut() {
                            if let Ok(buf) = surface.buffer_mut() {
                                if buf.age() == 1 && buf.present().is_ok() {
                                    presented_cached = true;
                                }
                            }
                        }
                    }
                    if presented_cached {
                        if perf_on {
                            self.perf.record_skip(egui_us, hash_us);
                        }
                        self.schedule_throttled_repaint(repaint_delay);
                        return;
                    }
                }

                // Consume `full_output.shapes` directly into tessellation (zero deep Vec<ClippedShape> clone).
                let t_tess = if perf_on { Some(Instant::now()) } else { None };
                let clipped = self
                    .egui_ctx
                    .tessellate(full_output.shapes, full_output.pixels_per_point);
                let tess_us = t_tess.map(|t| t.elapsed().as_micros() as u64).unwrap_or(0);
                if let Ok(surface) = Self::ensure_surface(&mut self.surface, &self.window, &self.sb_ctx) {
                    // Why: `softbuffer::Surface::resize` reallocates/re-binds the backing DIB on
                    // Windows even when dimensions are unchanged; skip it when size matches to cut
                    // per-frame CPU overhead during scrolling and hover interactions.
                    let resized_ok = if self.last_surface_size == Some(dims) {
                        true
                    } else if surface.resize(w, h).is_ok() {
                        self.last_surface_size = Some(dims);
                        true
                    } else {
                        false
                    };
                    if resized_ok {
                        if let Ok(mut buf) = surface.buffer_mut() {
                            let t_ren = if perf_on { Some(Instant::now()) } else { None };
                            // Clear stale pixels from previous frames/views before alpha-blending tiles.
                            buf.fill(0);
                            // Why: softbuffer exposes `&mut [u32]` BGRA pixels; `[u8; 4]` has matching
                            // size (4) and weaker alignment (1), so casting the slice in-place is safe
                            // and avoids allocating an intermediate frame copy.
                            assert_eq!(std::mem::size_of::<u32>(), std::mem::size_of::<[u8; 4]>());
                            let pixels: &mut [[u8; 4]] = unsafe {
                                std::slice::from_raw_parts_mut(
                                    buf.as_mut_ptr().cast::<[u8; 4]>(),
                                    buf.len(),
                                )
                            };
                            let mut target =
                                BufferMutRef::new(pixels, w.get() as usize, h.get() as usize);
                            self.renderer.render(
                                &mut target,
                                &clipped,
                                &full_output.textures_delta,
                                full_output.pixels_per_point,
                            );
                            let render_us = t_ren.map(|t| t.elapsed().as_micros() as u64).unwrap_or(0);
                            let t_pres = if perf_on { Some(Instant::now()) } else { None };
                            if buf.present().is_ok() {
                                self.last_shapes_fp = next_fp;
                                self.last_ppp = full_output.pixels_per_point;
                            }
                            let present_us = t_pres.map(|t| t.elapsed().as_micros() as u64).unwrap_or(0);
                            if perf_on {
                                self.perf.record_render(egui_us, hash_us, tess_us, render_us, present_us);
                            }
                        }
                    }
                }
            }
        } else {
            if minimized {
                self.surface = None;
                self.last_surface_size = None;
                self.last_shapes_fp = None;
                self.last_ppp = 0.0;
            }
            self.flush_texture_delta(&full_output.textures_delta);
        }

        self.schedule_throttled_repaint(repaint_delay);
        if !minimized && self.next_idle_trim_at.is_none() {
            self.next_idle_trim_at = Some(Instant::now() + Duration::from_secs(30));
        }
    }
}

impl<A: SwApp> ApplicationHandler<HostEvent> for SoftwareHost<A> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let win = match egui_winit::create_window(
            &self.egui_ctx,
            event_loop,
            &self.viewport_builder,
        ) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.init_error = Some(format!("Không tạo được cửa sổ ứng dụng: {e}"));
                event_loop.exit();
                return;
            }
        };

        #[cfg(windows)]
        win_frame::install(&win);

        // Center the initial window inside the monitor's usable work area so the bottom
        // composer never starts clipped beneath the OS taskbar on 1080p / 125% DPI displays.
        if let Some(mon) = win.current_monitor() {
            let mon_pos = mon.position();
            let mon_size = mon.size();
            let outer = win.outer_size();
            let taskbar_margin = (56.0 * win.scale_factor()).round() as i32;
            let usable_h = (mon_size.height as i32 - taskbar_margin).max(320);
            let x = mon_pos.x + ((mon_size.width as i32 - outer.width as i32) / 2).max(0);
            let y = mon_pos.y + ((usable_h - outer.height as i32) / 2).max(0);
            win.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
        }

        let sb_ctx = match SoftContext::new(Arc::clone(&win)) {
            Ok(c) => c,
            Err(e) => {
                self.init_error = Some(format!("Không tạo được softbuffer::Context: {e}"));
                event_loop.exit();
                return;
            }
        };

        let native_ppp = Some(win.scale_factor() as f32);
        let state = egui_winit::State::new(
            self.egui_ctx.clone(),
            ViewportId::ROOT,
            &win,
            native_ppp,
            win.theme(),
            Some(4096),
        );
        self.app_requested_redraw = true;
        win.request_redraw();

        self.window = Some(win);
        self.sb_ctx = Some(sb_ctx);
        self.egui_state = Some(state);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: HostEvent) {
        match event {
            HostEvent::RequestRepaint {
                when,
                cumulative_pass_nr,
            } => {
                let cur = self.egui_ctx.cumulative_pass_nr_for(ViewportId::ROOT);
                if cur == cumulative_pass_nr || cur == cumulative_pass_nr.saturating_add(1) {
                    let now = Instant::now();
                    if when <= now {
                        self.next_repaint_at = None;
                        self.wake_or_redraw(event_loop);
                    } else {
                        self.next_repaint_at = Some(match self.next_repaint_at {
                            Some(prev) => prev.min(when),
                            None => when,
                        });
                    }
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(win) = self.window.as_ref().map(Arc::clone) else {
            return;
        };
        if win.id() != window_id {
            return;
        }

        match event {
            WindowEvent::RedrawRequested => {
                let is_os_expose = !std::mem::take(&mut self.app_requested_redraw);
                self.render_egui_frame(event_loop, is_os_expose);
            }
            WindowEvent::CloseRequested => {
                self.pending_close_requested = true;
                self.vp_info.events.push(ViewportEvent::Close);
                self.wake_or_redraw(event_loop);
            }
            other => {
                match &other {
                    WindowEvent::ModifiersChanged(mods) => {
                        self.modifiers = mods.state();
                    }
                    WindowEvent::Ime(ime) => match ime {
                        winit::event::Ime::Preedit(txt, _) => {
                            self.ime_composing = !txt.is_empty();
                        }
                        winit::event::Ime::Commit(_) => {
                            self.ime_composing = false;
                            self.ime_commit_this_frame = true;
                        }
                        winit::event::Ime::Disabled => {
                            self.ime_composing = false;
                            self.ime_commit_this_frame = false;
                        }
                        _ => {}
                    },
                    WindowEvent::Focused(focused) => {
                        self.window_focused = *focused;
                        if !focused {
                            self.ime_composing = false;
                            self.ime_commit_this_frame = false;
                            self.modifiers = ModifiersState::empty();
                        }
                    }
                    _ => {}
                }
                if matches!(
                    &other,
                    WindowEvent::KeyboardInput { .. }
                        | WindowEvent::MouseInput { .. }
                        | WindowEvent::MouseWheel { .. }
                        | WindowEvent::CursorMoved { .. }
                ) {
                    self.last_user_activity_at = Instant::now();
                    if !win.is_minimized().unwrap_or(false) {
                        self.next_idle_trim_at = Some(Instant::now() + Duration::from_secs(30));
                    }
                }
                let is_paste = self.window_focused
                    && matches!(
                        &other,
                        WindowEvent::KeyboardInput {
                            event,
                            is_synthetic: false,
                            ..
                        } if is_paste_chord(event, self.modifiers)
                    );
                if let Some(state) = self.egui_state.as_mut() {
                    let before_events = state.egui_input().events.len();
                    let resp = state.on_window_event(&win, &other);
                    let mut need_redraw = resp.repaint;
                    if is_paste {
                        // Why: egui-winit swallows Ctrl+V without pushing Key::V or Event::Paste
                        // when the clipboard contains only an image (no text); detect that gap
                        // immediately and signal image paste only if no text Event::Paste was emitted.
                        let text_pasted = state.egui_input().events[before_events..]
                            .iter()
                            .any(|e| matches!(e, egui::Event::Paste(_)));
                        if !text_pasted && crate::win_clip::clipboard_has_image_no_text() {
                            self.pending_image_paste = true;
                            need_redraw = true;
                        }
                    }
                    if need_redraw {
                        if win.is_minimized().unwrap_or(false) {
                            self.render_egui_frame(event_loop, false);
                        } else {
                            self.request_win_redraw();
                        }
                    } else if matches!(&other, WindowEvent::Resized(_) | WindowEvent::Focused(false))
                        && win.is_minimized().unwrap_or(false)
                        && !self.was_minimized
                    {
                        self.render_egui_frame(event_loop, false);
                    }
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if event_loop.exiting() {
            return;
        }
        let now = Instant::now();
        if let Some(when) = self.next_repaint_at {
            if now >= when {
                self.next_repaint_at = None;
                self.wake_or_redraw(event_loop);
            }
        }
        if let Some(trim_at) = self.next_idle_trim_at {
            if now >= trim_at {
                self.next_idle_trim_at = None;
                self.app.on_idle_trim();
                crate::win_mem::trim_current_process();
            }
        }
        let earliest = match (self.next_repaint_at, self.next_idle_trim_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        if let Some(when) = earliest {
            event_loop.set_control_flow(ControlFlow::WaitUntil(when));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

/// Computes a zero-allocation dual-64-bit structural fingerprint over `shapes` and `ppp`
/// so idle/hover frames skip `Vec<ClippedShape>` cloning and full-buffer software rasterization.
/// Returns `None` when a shape contains a dynamic callback (`Shape::Callback` or UV color callback).
fn compute_shapes_fingerprint(
    shapes: &[egui::epaint::ClippedShape],
    ppp: f32,
) -> Option<(u64, u64, usize)> {
    struct DualHash {
        h1: DefaultHasher,
        h2: u64,
    }
    impl DualHash {
        #[inline]
        fn new() -> Self {
            Self {
                h1: DefaultHasher::new(),
                h2: 0xcbf2_9ce4_8422_2325,
            }
        }
        #[inline]
        fn push_u64(&mut self, v: u64) {
            v.hash(&mut self.h1);
            self.h2 ^= v.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            self.h2 = self.h2.rotate_left(13).wrapping_mul(0x100_0000_01b3);
        }
        #[inline]
        fn push_f32(&mut self, f: f32) {
            self.push_u64(u64::from(f.to_bits()));
        }
        #[inline]
        fn push_pos2(&mut self, p: egui::Pos2) {
            self.push_f32(p.x);
            self.push_f32(p.y);
        }
        #[inline]
        fn push_rect(&mut self, r: egui::Rect) {
            self.push_pos2(r.min);
            self.push_pos2(r.max);
        }
        #[inline]
        fn push_color(&mut self, c: egui::Color32) {
            self.push_u64(u64::from(u32::from_le_bytes(c.to_array())));
        }
        #[inline]
        fn push_stroke(&mut self, s: egui::Stroke) {
            self.push_f32(s.width);
            self.push_color(s.color);
        }
        #[inline]
        fn push_bytes(&mut self, bytes: &[u8]) {
            bytes.hash(&mut self.h1);
            for &b in bytes {
                self.h2 ^= u64::from(b);
                self.h2 = self.h2.wrapping_mul(0x100_0000_01b3);
            }
        }
    }

    fn feed_path_stroke(dh: &mut DualHash, ps: &egui::epaint::PathStroke) -> bool {
        dh.push_f32(ps.width);
        dh.push_u64(match ps.kind {
            egui::StrokeKind::Inside => 1,
            egui::StrokeKind::Middle => 2,
            egui::StrokeKind::Outside => 3,
        });
        match &ps.color {
            egui::epaint::ColorMode::Solid(c) => {
                dh.push_u64(1);
                dh.push_color(*c);
                true
            }
            egui::epaint::ColorMode::UV(_) => false,
        }
    }

    fn feed_shape(dh: &mut DualHash, shape: &egui::epaint::Shape) -> bool {
        use egui::epaint::Shape;
        match shape {
            Shape::Noop => {
                dh.push_u64(0);
                true
            }
            Shape::Vec(v) => {
                dh.push_u64(1);
                dh.push_u64(v.len() as u64);
                for inner in v {
                    if !feed_shape(dh, inner) {
                        return false;
                    }
                }
                true
            }
            Shape::Circle(c) => {
                dh.push_u64(2);
                dh.push_pos2(c.center);
                dh.push_f32(c.radius);
                dh.push_color(c.fill);
                dh.push_stroke(c.stroke);
                true
            }
            Shape::Ellipse(e) => {
                dh.push_u64(3);
                dh.push_pos2(e.center);
                dh.push_f32(e.radius.x);
                dh.push_f32(e.radius.y);
                dh.push_color(e.fill);
                dh.push_stroke(e.stroke);
                true
            }
            Shape::LineSegment { points, stroke } => {
                dh.push_u64(4);
                dh.push_pos2(points[0]);
                dh.push_pos2(points[1]);
                dh.push_stroke(*stroke);
                true
            }
            Shape::Path(p) => {
                dh.push_u64(5);
                dh.push_u64(p.points.len() as u64);
                for pt in &p.points {
                    dh.push_pos2(*pt);
                }
                dh.push_u64(u64::from(p.closed));
                dh.push_color(p.fill);
                feed_path_stroke(dh, &p.stroke)
            }
            Shape::Rect(r) => {
                if r.brush.is_some() {
                    return false;
                }
                dh.push_u64(6);
                dh.push_rect(r.rect);
                dh.push_u64(u64::from(u32::from_le_bytes([
                    r.corner_radius.nw,
                    r.corner_radius.ne,
                    r.corner_radius.sw,
                    r.corner_radius.se,
                ])));
                dh.push_color(r.fill);
                dh.push_stroke(r.stroke);
                dh.push_u64(match r.stroke_kind {
                    egui::StrokeKind::Inside => 1,
                    egui::StrokeKind::Middle => 2,
                    egui::StrokeKind::Outside => 3,
                });
                dh.push_u64(match r.round_to_pixels {
                    None => 0,
                    Some(false) => 1,
                    Some(true) => 2,
                });
                dh.push_f32(r.blur_width);
                true
            }
            Shape::Text(t) => {
                dh.push_u64(7);
                dh.push_pos2(t.pos);
                dh.push_stroke(t.underline);
                dh.push_color(t.fallback_color);
                dh.push_u64(
                    t.override_text_color
                        .map_or(0, |c| 1_u64 << 32 | u64::from(u32::from_le_bytes(c.to_array()))),
                );
                dh.push_f32(t.opacity_factor);
                dh.push_f32(t.angle);
                dh.push_rect(t.galley.rect);
                dh.push_f32(t.galley.job.wrap.max_width);
                dh.push_u64(t.galley.job.sections.len() as u64);
                for sec in &t.galley.job.sections {
                    dh.push_u64(sec.byte_range.start as u64);
                    dh.push_u64(sec.byte_range.end as u64);
                    dh.push_color(sec.format.color);
                    dh.push_color(sec.format.background);
                    dh.push_f32(sec.format.font_id.size);
                    match &sec.format.font_id.family {
                        egui::FontFamily::Proportional => dh.push_u64(1),
                        egui::FontFamily::Monospace => dh.push_u64(2),
                        egui::FontFamily::Name(n) => {
                            dh.push_u64(3);
                            dh.push_bytes(n.as_bytes());
                        }
                    }
                    let flags = u64::from(sec.format.italics)
                        | (u64::from(sec.format.valign as u8) << 4);
                    dh.push_u64(flags);
                    dh.push_stroke(sec.format.underline);
                    dh.push_stroke(sec.format.strikethrough);
                }
                dh.push_bytes(t.galley.job.text.as_bytes());
                true
            }
            Shape::Mesh(m) => {
                dh.push_u64(8);
                match m.texture_id {
                    egui::TextureId::Managed(id) => {
                        dh.push_u64(1);
                        dh.push_u64(id);
                    }
                    egui::TextureId::User(id) => {
                        dh.push_u64(2);
                        dh.push_u64(id);
                    }
                }
                dh.push_u64(m.vertices.len() as u64);
                dh.push_u64(m.indices.len() as u64);
                for v in &m.vertices {
                    dh.push_pos2(v.pos);
                    dh.push_pos2(v.uv);
                    dh.push_color(v.color);
                }
                for &idx in &m.indices {
                    dh.push_u64(u64::from(idx));
                }
                true
            }
            Shape::QuadraticBezier(q) => {
                dh.push_u64(9);
                for pt in q.points {
                    dh.push_pos2(pt);
                }
                dh.push_u64(u64::from(q.closed));
                dh.push_color(q.fill);
                feed_path_stroke(dh, &q.stroke)
            }
            Shape::CubicBezier(c) => {
                dh.push_u64(10);
                for pt in c.points {
                    dh.push_pos2(pt);
                }
                dh.push_u64(u64::from(c.closed));
                dh.push_color(c.fill);
                feed_path_stroke(dh, &c.stroke)
            }
            Shape::Callback(_) => false,
        }
    }

    let mut dh = DualHash::new();
    dh.push_f32(ppp);
    dh.push_u64(shapes.len() as u64);
    for cs in shapes {
        dh.push_rect(cs.clip_rect);
        if !feed_shape(&mut dh, &cs.shape) {
            return None;
        }
    }
    Some((dh.h1.finish(), dh.h2, shapes.len()))
}

/// Native Win32 DWM frame subclass matching real Zalo PC 26.12.10 on Windows 10/11:
/// keeps `WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU`,
/// hides only the classic caption via `WM_NCCALCSIZE`, enables `DWMWCP_ROUND` + shadow,
/// syncs `DWMWA_USE_IMMERSIVE_DARK_MODE`, and handles native `WM_NCHITTEST` (drag,
/// invisible resize frame, and Windows 11 Snap Layouts on `HTMAXBUTTON`).
#[cfg(windows)]
mod win_frame {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::Window;

    const GWL_STYLE: i32 = -16;
    const GWLP_WNDPROC: i32 = -4;

    const WS_POPUP: isize = 0x8000_0000u32 as isize;
    const WS_CAPTION: isize = 0x00C0_0000;
    const WS_SYSMENU: isize = 0x0008_0000;
    const WS_THICKFRAME: isize = 0x0004_0000;
    const WS_MINIMIZEBOX: isize = 0x0002_0000;
    const WS_MAXIMIZEBOX: isize = 0x0001_0000;
    const WS_CLIPCHILDREN: isize = 0x0200_0000;
    const WS_CLIPSIBLINGS: isize = 0x0400_0000;

    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_FRAMECHANGED: u32 = 0x0020;

    const SW_MAXIMIZE: i32 = 3;
    const SW_RESTORE: i32 = 9;

    const WM_NCCALCSIZE: u32 = 0x0083;
    const WM_NCHITTEST: u32 = 0x0084;
    const WM_NCMOUSEMOVE: u32 = 0x00A0;
    const WM_NCLBUTTONDOWN: u32 = 0x00A1;
    const WM_NCLBUTTONUP: u32 = 0x00A2;
    const WM_NCMOUSELEAVE: u32 = 0x02A2;

    const HTCLIENT: isize = 1;
    const HTCAPTION: isize = 2;
    const HTMAXBUTTON: isize = 9;
    const HTLEFT: isize = 10;
    const HTRIGHT: isize = 11;
    const HTTOP: isize = 12;
    const HTTOPLEFT: isize = 13;
    const HTTOPRIGHT: isize = 14;
    const HTBOTTOM: isize = 15;
    const HTBOTTOMLEFT: isize = 16;
    const HTBOTTOMRIGHT: isize = 17;

    const SM_CXSIZEFRAME: i32 = 32;
    const SM_CYSIZEFRAME: i32 = 33;
    const SM_CXPADDEDBORDER: i32 = 92;

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWCP_ROUND: u32 = 2;
    const DWMWA_COLOR_DEFAULT: u32 = 0xFFFF_FFFF;

    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    const TME_LEAVE: u32 = 0x0000_0002;
    const TME_NONCLIENT: u32 = 0x0000_0010;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Margins {
        cx_left_width: i32,
        cx_right_width: i32,
        cy_top_height: i32,
        cy_bottom_height: i32,
    }

    #[repr(C)]
    struct MonitorInfo {
        cb_size: u32,
        rc_monitor: Rect,
        rc_work: Rect,
        dw_flags: u32,
    }

    #[repr(C)]
    struct NccalcsizeParams {
        rgrc: [Rect; 3],
        lppos: *mut c_void,
    }

    #[repr(C)]
    struct TrackMouseEventData {
        cb_size: u32,
        dw_flags: u32,
        hwnd_track: *mut c_void,
        dw_hover_time: u32,
    }

    type WndProc = Option<unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize>;

    #[link(name = "user32")]
    extern "system" {
        #[cfg(target_pointer_width = "64")]
        fn GetWindowLongPtrW(hwnd: *mut c_void, n_index: i32) -> isize;
        #[cfg(target_pointer_width = "64")]
        fn SetWindowLongPtrW(hwnd: *mut c_void, n_index: i32, dw_new_long: isize) -> isize;
        #[cfg(target_pointer_width = "32")]
        #[link_name = "GetWindowLongW"]
        fn GetWindowLongPtrW(hwnd: *mut c_void, n_index: i32) -> isize;
        #[cfg(target_pointer_width = "32")]
        #[link_name = "SetWindowLongW"]
        fn SetWindowLongPtrW(hwnd: *mut c_void, n_index: i32, dw_new_long: isize) -> isize;
        fn CallWindowProcW(
            lp_prev_wnd_func: isize,
            hwnd: *mut c_void,
            msg: u32,
            wp: usize,
            lp: isize,
        ) -> isize;
        fn SetWindowPos(
            hwnd: *mut c_void,
            hwnd_insert_after: *mut c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: u32,
        ) -> i32;
        fn IsZoomed(hwnd: *mut c_void) -> i32;
        fn ShowWindow(hwnd: *mut c_void, n_cmd_show: i32) -> i32;
        fn GetClientRect(hwnd: *mut c_void, lp_rect: *mut Rect) -> i32;
        fn ScreenToClient(hwnd: *mut c_void, lp_point: *mut Point) -> i32;
        fn GetSystemMetrics(n_index: i32) -> i32;
        fn GetDpiForWindow(hwnd: *mut c_void) -> u32;
        fn MonitorFromWindow(hwnd: *mut c_void, dw_flags: u32) -> *mut c_void;
        fn GetMonitorInfoW(h_monitor: *mut c_void, lpmi: *mut MonitorInfo) -> i32;
        fn TrackMouseEvent(lp_event_track: *mut TrackMouseEventData) -> i32;
        fn InvalidateRect(hwnd: *mut c_void, lp_rect: *const Rect, b_erase: i32) -> i32;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
        fn DwmExtendFrameIntoClientArea(hwnd: *mut c_void, p_mar_inset: *const Margins) -> i32;
    }

    static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
    static FRAME_ACTIVE: AtomicBool = AtomicBool::new(false);
    static MAX_BTN_HOVERED: AtomicBool = AtomicBool::new(false);
    static MAX_BTN_PRESSED: AtomicBool = AtomicBool::new(false);
    static TITLEBAR_H_PT_BITS: AtomicU32 = AtomicU32::new(32.0_f32.to_bits());
    static CONTROLS_W_PT_BITS: AtomicU32 = AtomicU32::new((52.0_f32 * 4.0).to_bits());
    // Stored as `(from_right_left_edge_pt, from_right_right_edge_pt)`; 0..0 disables HTMAXBUTTON.
    static MAX_LEFT_FROM_RIGHT_BITS: AtomicU32 = AtomicU32::new((52.0_f32 * 2.0).to_bits());
    static MAX_RIGHT_FROM_RIGHT_BITS: AtomicU32 = AtomicU32::new(52.0_f32.to_bits());

    fn hwnd_from_window(win: &Window) -> Option<*mut c_void> {
        let handle = win.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as *mut c_void),
            _ => None,
        }
    }

    pub fn is_active() -> bool {
        FRAME_ACTIVE.load(Ordering::Relaxed)
    }

    pub fn is_max_btn_hovered() -> bool {
        MAX_BTN_HOVERED.load(Ordering::Relaxed)
    }

    pub fn set_titlebar_metrics(
        titlebar_h_pt: f32,
        controls_w_pt: f32,
        max_btn_right_offsets_pt: Option<(f32, f32)>,
    ) {
        TITLEBAR_H_PT_BITS.store(titlebar_h_pt.max(24.0).to_bits(), Ordering::Relaxed);
        CONTROLS_W_PT_BITS.store(controls_w_pt.max(0.0).to_bits(), Ordering::Relaxed);
        let (l, r) = max_btn_right_offsets_pt.unwrap_or((0.0, 0.0));
        MAX_LEFT_FROM_RIGHT_BITS.store(l.max(0.0).to_bits(), Ordering::Relaxed);
        MAX_RIGHT_FROM_RIGHT_BITS.store(r.max(0.0).to_bits(), Ordering::Relaxed);
    }

    /// Installs native Windows 11/10 frameless-caption styling, DWM rounded corners, and subclass.
    pub fn install(win: &Window) {
        let Some(hwnd) = hwnd_from_window(win) else {
            return;
        };
        if FRAME_ACTIVE.swap(true, Ordering::SeqCst) {
            return;
        }
        unsafe {
            let cur = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let next = (cur & !WS_POPUP)
                | WS_CAPTION
                | WS_SYSMENU
                | WS_THICKFRAME
                | WS_MINIMIZEBOX
                | WS_MAXIMIZEBOX
                | WS_CLIPCHILDREN
                | WS_CLIPSIBLINGS;
            SetWindowLongPtrW(hwnd, GWL_STYLE, next);

            let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, frame_wndproc as *const () as isize);
            if prev != 0 {
                ORIG_WNDPROC.store(prev, Ordering::SeqCst);
            } else {
                FRAME_ACTIVE.store(false, Ordering::SeqCst);
                return;
            }

            let round: u32 = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&round as *const u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            );
            // A 1px glass margin preserves DWM drop shadows on Windows 10/11 borderless windows.
            let margins = Margins {
                cx_left_width: 1,
                cx_right_width: 1,
                cy_top_height: 1,
                cy_bottom_height: 1,
            };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
            let _ = SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
            );
        }
    }

    /// Synchronizes Windows 11 DWM immersive dark mode and outer border color with `ThemeMode`.
    pub fn apply_theme(win: &Window, is_dark: bool, border_rgb: Option<u32>) {
        let Some(hwnd) = hwnd_from_window(win) else {
            return;
        };
        unsafe {
            let dark: i32 = i32::from(is_dark);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark as *const i32).cast::<c_void>(),
                std::mem::size_of::<i32>() as u32,
            );
            let border = border_rgb.unwrap_or(DWMWA_COLOR_DEFAULT);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&border as *const u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }

    unsafe fn hit_test_nc(hwnd: *mut c_void, lp: isize) -> isize {
        let sx = (lp & 0xFFFF) as i16 as i32;
        let sy = ((lp >> 16) & 0xFFFF) as i16 as i32;
        let mut pt = Point { x: sx, y: sy };
        if ScreenToClient(hwnd, &mut pt) == 0 {
            return HTCLIENT;
        }
        let mut rc = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetClientRect(hwnd, &mut rc) == 0 {
            return HTCLIENT;
        }
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if pt.x < 0 || pt.y < 0 || pt.x >= w || pt.y >= h {
            return HTCLIENT;
        }

        let zoomed = IsZoomed(hwnd) != 0;
        let dpi = GetDpiForWindow(hwnd).max(96);
        let scale = (dpi as f32) / 96.0;
        let pad = GetSystemMetrics(SM_CXPADDEDBORDER);
        let rx = (GetSystemMetrics(SM_CXSIZEFRAME) + pad).clamp(6, 12);
        let ry = (GetSystemMetrics(SM_CYSIZEFRAME) + pad).clamp(6, 12);

        if !zoomed {
            let left = pt.x < rx;
            let right = pt.x >= w - rx;
            let top = pt.y < ry;
            let bottom = pt.y >= h - ry;
            match (left, right, top, bottom) {
                (true, false, true, false) => return HTTOPLEFT,
                (false, true, true, false) => return HTTOPRIGHT,
                (true, false, false, true) => return HTBOTTOMLEFT,
                (false, true, false, true) => return HTBOTTOMRIGHT,
                (true, false, false, false) => return HTLEFT,
                (false, true, false, false) => return HTRIGHT,
                (false, false, true, false) => return HTTOP,
                (false, false, false, true) => return HTBOTTOM,
                _ => {}
            }
        }

        let title_h_pt = f32::from_bits(TITLEBAR_H_PT_BITS.load(Ordering::Relaxed));
        let controls_w_pt = f32::from_bits(CONTROLS_W_PT_BITS.load(Ordering::Relaxed));
        let title_h_px = (title_h_pt * scale).round() as i32;
        if pt.y < title_h_px {
            let max_l_pt = f32::from_bits(MAX_LEFT_FROM_RIGHT_BITS.load(Ordering::Relaxed));
            let max_r_pt = f32::from_bits(MAX_RIGHT_FROM_RIGHT_BITS.load(Ordering::Relaxed));
            if max_l_pt > max_r_pt {
                let max_l_px = w - (max_l_pt * scale).round() as i32;
                let max_r_px = w - (max_r_pt * scale).round() as i32;
                if pt.x >= max_l_px && pt.x < max_r_px {
                    return HTMAXBUTTON;
                }
            }
            let controls_w_px = (controls_w_pt * scale).round() as i32;
            if pt.x < (w - controls_w_px).max(0) {
                return HTCAPTION;
            }
            return HTCLIENT;
        }
        HTCLIENT
    }

    unsafe extern "system" fn frame_wndproc(
        hwnd: *mut c_void,
        msg: u32,
        wp: usize,
        lp: isize,
    ) -> isize {
        let orig = ORIG_WNDPROC.load(Ordering::SeqCst);
        match msg {
            WM_NCCALCSIZE if wp != 0 => {
                // Clamp maximized client rect strictly to the monitor work area so the
                // custom titlebar and composer never bleed behind the Windows taskbar.
                if IsZoomed(hwnd) != 0 {
                    let params = &mut *(lp as *mut NccalcsizeParams);
                    let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    if !mon.is_null() {
                        let mut mi = MonitorInfo {
                            cb_size: std::mem::size_of::<MonitorInfo>() as u32,
                            rc_monitor: Rect {
                                left: 0,
                                top: 0,
                                right: 0,
                                bottom: 0,
                            },
                            rc_work: Rect {
                                left: 0,
                                top: 0,
                                right: 0,
                                bottom: 0,
                            },
                            dw_flags: 0,
                        };
                        if GetMonitorInfoW(mon, &mut mi) != 0 {
                            params.rgrc[0] = mi.rc_work;
                        }
                    }
                }
                return 0;
            }
            WM_NCHITTEST => {
                let ht = hit_test_nc(hwnd, lp);
                if ht != HTMAXBUTTON && MAX_BTN_HOVERED.swap(false, Ordering::Relaxed) {
                    let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                return ht;
            }
            WM_NCMOUSEMOVE => {
                let hovered = wp as isize == HTMAXBUTTON;
                let changed = MAX_BTN_HOVERED.swap(hovered, Ordering::Relaxed) != hovered;
                if hovered {
                    let mut tme = TrackMouseEventData {
                        cb_size: std::mem::size_of::<TrackMouseEventData>() as u32,
                        dw_flags: TME_LEAVE | TME_NONCLIENT,
                        hwnd_track: hwnd,
                        dw_hover_time: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }
                if changed {
                    let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            WM_NCMOUSELEAVE => {
                MAX_BTN_PRESSED.store(false, Ordering::Relaxed);
                if MAX_BTN_HOVERED.swap(false, Ordering::Relaxed) {
                    let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            WM_NCLBUTTONDOWN if wp as isize == HTMAXBUTTON => {
                MAX_BTN_PRESSED.store(true, Ordering::Relaxed);
                return 0;
            }
            WM_NCLBUTTONUP if wp as isize == HTMAXBUTTON => {
                if MAX_BTN_PRESSED.swap(false, Ordering::Relaxed) {
                    let cmd = if IsZoomed(hwnd) != 0 {
                        SW_RESTORE
                    } else {
                        SW_MAXIMIZE
                    };
                    let _ = ShowWindow(hwnd, cmd);
                }
                return 0;
            }
            _ => {}
        }
        let _: WndProc = None;
        if orig != 0 {
            CallWindowProcW(orig, hwnd, msg, wp, lp)
        } else {
            0
        }
    }
}

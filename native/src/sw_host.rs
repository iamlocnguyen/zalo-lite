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

/// Converts an `egui::Color32` to a Win32 `COLORREF` (`0x00BBGGRR`) for DWM caption/text tinting.
#[inline]
pub fn rgb_to_colorref(c: egui::Color32) -> u32 {
    u32::from(c.r()) | (u32::from(c.g()) << 8) | (u32::from(c.b()) << 16)
}

/// Updates the native Win32 DWM immersive dark mode and Windows 11 caption/text colors on theme switch.
pub fn set_native_window_theme(
    ctx: &egui::Context,
    is_dark: bool,
    caption_colorref: Option<u32>,
    text_colorref: Option<u32>,
) {
    ctx.data_mut(|d| {
        d.insert_temp(
            egui::Id::new("sw_host_dwm_theme"),
            (is_dark, caption_colorref, text_colorref),
        );
    });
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
    last_dwm_theme: Option<(bool, Option<u32>, Option<u32>)>,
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
        if let Some(theme_req) = self.egui_ctx.data(|d| {
            d.get_temp::<(bool, Option<u32>, Option<u32>)>(egui::Id::new("sw_host_dwm_theme"))
        }) {
            if self.last_dwm_theme != Some(theme_req) {
                self.last_dwm_theme = Some(theme_req);
                #[cfg(windows)]
                win_frame::apply_theme(&win, theme_req.0, theme_req.1, theme_req.2);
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
        if let Some(theme_req) = self.egui_ctx.data(|d| {
            d.get_temp::<(bool, Option<u32>, Option<u32>)>(egui::Id::new("sw_host_dwm_theme"))
        }) {
            self.last_dwm_theme = Some(theme_req);
            win_frame::apply_theme(&win, theme_req.0, theme_req.1, theme_req.2);
        }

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
                let now = Instant::now();
                if when <= now {
                    // Immediate wakeups (e.g. WebSocket arrivals) must never be dropped when
                    // multiple UI passes ran before the event loop drained user_event.
                    self.next_repaint_at = None;
                    self.wake_or_redraw(event_loop);
                } else {
                    let cur = self.egui_ctx.cumulative_pass_nr_for(ViewportId::ROOT);
                    if cur == cumulative_pass_nr || cur == cumulative_pass_nr.saturating_add(1) {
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

/// Native Win32 DWM theme synchronization for the standard OS window titlebar:
/// keeps Windows' native caption, buttons, Snap Layouts, and system menu intact while
/// syncing `DWMWA_USE_IMMERSIVE_DARK_MODE` (Windows 10/11) and `DWMWA_CAPTION_COLOR` /
/// `DWMWA_TEXT_COLOR` (Windows 11) with Zalo Lite's Light/Dark palette.
#[cfg(windows)]
mod win_frame {
    use std::ffi::c_void;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::Window;

    const DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1: u32 = 19;
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWA_TEXT_COLOR: u32 = 36;
    const DWMWA_COLOR_DEFAULT: u32 = 0xFFFF_FFFF;

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    fn hwnd_from_window(win: &Window) -> Option<*mut c_void> {
        let handle = win.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as *mut c_void),
            _ => None,
        }
    }

    /// Synchronizes Windows 10/11 DWM immersive dark mode and Windows 11 native titlebar colors.
    pub fn apply_theme(
        win: &Window,
        is_dark: bool,
        caption_colorref: Option<u32>,
        text_colorref: Option<u32>,
    ) {
        let Some(hwnd) = hwnd_from_window(win) else {
            return;
        };
        unsafe {
            let dark: i32 = i32::from(is_dark);
            let hr = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark as *const i32).cast::<c_void>(),
                std::mem::size_of::<i32>() as u32,
            );
            if hr < 0 {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1,
                    (&dark as *const i32).cast::<c_void>(),
                    std::mem::size_of::<i32>() as u32,
                );
            }
            let cap = caption_colorref.unwrap_or(DWMWA_COLOR_DEFAULT);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                (&cap as *const u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            );
            let txt = text_colorref.unwrap_or(DWMWA_COLOR_DEFAULT);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TEXT_COLOR,
                (&txt as *const u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

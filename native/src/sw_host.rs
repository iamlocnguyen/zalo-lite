//! Zero-OpenGL CPU software rendering host for `egui` (`winit` + `egui-winit` + `softbuffer` +
//! `egui_software_backend`). Eliminates GPU/OpenGL driver DLL overhead (~70+ MB commit) while
//! preserving full System Tray hide/restore, `ViewportCommand` routing, Vietnamese IME, and
//! zero-CPU idle sleeping.
use std::collections::VecDeque;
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

    fn schedule_repaint(&mut self, delay: Duration) {
        if let Some(win) = self.window.as_ref() {
            if delay.is_zero() {
                self.next_repaint_at = None;
                win.request_redraw();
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
            self.render_egui_frame(event_loop);
        } else {
            win.request_redraw();
        }
    }

    /// Runs one `egui` frame with re-entrancy protection so nested repaint requests never
    /// invoke `egui_ctx.run()` recursively.
    fn render_egui_frame(&mut self, event_loop: &ActiveEventLoop) {
        if self.in_render {
            self.render_requested = true;
            return;
        }
        self.in_render = true;
        self.render_egui_frame_inner(event_loop);
        self.in_render = false;

        if self.render_requested {
            self.render_requested = false;
            // Re-schedule automatically only while visible; hidden tray mode wakes strictly on events.
            if !self.was_hidden {
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
            }
        }
    }

    fn render_egui_frame_inner(&mut self, event_loop: &ActiveEventLoop) {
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

        let full_output = self.egui_ctx.run(raw_input, |ctx| {
            self.app.update_frame(ctx);
        });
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
            event_loop.exit();
            return;
        }

        let is_hidden = self.app.is_hidden_to_tray();
        if is_hidden && !self.was_hidden {
            // Free the Win32 DIB surface, software textures, and UI caches immediately when hidden in tray.
            self.surface = None;
            self.last_surface_size = None;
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
            win.request_redraw();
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
            win.request_redraw();
        }

        let size = win.inner_size();
        if !minimized && size.width > 0 && size.height > 0 {
            let clipped = self
                .egui_ctx
                .tessellate(full_output.shapes, full_output.pixels_per_point);
            if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) {
                if let Ok(surface) = Self::ensure_surface(&mut self.surface, &self.window, &self.sb_ctx) {
                    // Why: `softbuffer::Surface::resize` reallocates/re-binds the backing DIB on
                    // Windows even when dimensions are unchanged; skip it when size matches to cut
                    // per-frame CPU overhead during scrolling and hover interactions.
                    let dims = (w.get(), h.get());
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
                            let _ = buf.present();
                        }
                    }
                }
            }
        } else {
            if minimized {
                self.surface = None;
                self.last_surface_size = None;
            }
            self.flush_texture_delta(&full_output.textures_delta);
        }

        if repaint_delay < Duration::from_secs(3600) {
            self.schedule_repaint(repaint_delay);
        }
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
            Some(8192),
        );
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
                self.render_egui_frame(event_loop);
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
                            self.render_egui_frame(event_loop);
                        } else {
                            win.request_redraw();
                        }
                    } else if matches!(&other, WindowEvent::Resized(_) | WindowEvent::Focused(false))
                        && win.is_minimized().unwrap_or(false)
                        && !self.was_minimized
                    {
                        self.render_egui_frame(event_loop);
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

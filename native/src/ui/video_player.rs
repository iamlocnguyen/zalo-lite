//! In-app Video Player modal using pure OS-native Windows Media Foundation COM decoding
//! + MCI audio (`win_mem`), immediately releasing decoder threads and textures on close.
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use egui;

use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

enum DecoderCmd {
    Seek(u64),
    Pause,
    Resume,
    Stop,
}

enum DecoderEvent {
    Meta {
        duration_ms: u64,
    },
    Frame {
        width: usize,
        height: usize,
        rgba: Vec<u8>,
        pos_ms: u64,
    },
    Ended,
    Error(String),
}

struct VideoDecoderHandle {
    cmd_tx: Sender<DecoderCmd>,
    ev_rx: Receiver<DecoderEvent>,
    join: Option<JoinHandle<()>>,
}

impl VideoDecoderHandle {
    fn stop(&mut self) {
        let _ = self.cmd_tx.send(DecoderCmd::Stop);
        if let Some(h) = self.join.take() {
            // Detach thread join so a stalled Media Foundation read_sample never freezes the UI thread.
            let _ = thread::Builder::new()
                .name("video-dec-join".into())
                .spawn(move || {
                    let _ = h.join();
                });
        }
    }
}

impl Drop for VideoDecoderHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Narrow UI state for the in-app MP4 Video Player modal.
#[derive(Default)]
pub struct VideoPlayerState {
    pub open: bool,
    pub msg_id: String,
    pub url: String,
    pub file_name: String,
    pub local_path: Option<PathBuf>,
    pub loading: bool,
    pub error: Option<String>,
    pub playing: bool,
    pub muted: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub seek_slider_ms: f64,
    pub dragging_seek: bool,
    pub frame_tex: Option<egui::TextureHandle>,
    pub last_tick: Option<Instant>,
    pub ended: bool,
    decoder: Option<VideoDecoderHandle>,
}

impl VideoPlayerState {
    /// Opens the modal in loading state for a video message URL.
    pub fn open_video(&mut self, msg_id: String, url: String, file_name: String) {
        self.close();
        self.open = true;
        self.msg_id = msg_id;
        self.url = url;
        self.file_name = file_name;
        self.loading = true;
    }

    /// Attaches a downloaded local MP4 file and starts OS-native decoding + audio.
    pub fn attach_local_file(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.loading = false;
        self.error = None;
        self.local_path = Some(path.clone());
        self.position_ms = 0;
        self.seek_slider_ms = 0.0;
        self.dragging_seek = false;
        self.ended = false;
        self.playing = true;
        self.last_tick = Some(Instant::now());

        #[cfg(windows)]
        {
            if let Err(e) = crate::win_mem::open_video_audio(&path, self.muted) {
                let _ = e;
            } else {
                crate::win_mem::play_video_audio_from(0, self.muted);
            }
            self.start_decoder_thread(ctx, path);
        }
        #[cfg(not(windows))]
        {
            let _ = ctx;
            let _ = crate::win_mem::open_video_audio(&path, self.muted);
            self.playing = false;
        }
    }

    #[cfg(windows)]
    fn start_decoder_thread(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.decoder = None;
        let (cmd_tx, cmd_rx) = mpsc::channel::<DecoderCmd>();
        let (ev_tx, ev_rx) = mpsc::sync_channel::<DecoderEvent>(2);
        let ctx_bg = ctx.clone();

        let handle = thread::spawn(move || {
            let mut dec = match crate::win_video::VideoFrameDecoder::open(&path) {
                Ok(d) => d,
                Err(e) => {
                    let _ = ev_tx.try_send(DecoderEvent::Error(e));
                    ctx_bg.request_repaint();
                    return;
                }
            };
            let _ = ev_tx.send(DecoderEvent::Meta {
                duration_ms: dec.duration_ms(),
            });
            ctx_bg.request_repaint();

            let mut play_anchor = Instant::now();
            let mut anchor_pos_ms = 0u64;
            let mut paused = false;

            loop {
                if paused {
                    match cmd_rx.recv() {
                        Ok(DecoderCmd::Stop) | Err(_) => return,
                        Ok(DecoderCmd::Pause) => continue,
                        Ok(DecoderCmd::Resume) => {
                            paused = false;
                            play_anchor = Instant::now();
                        }
                        Ok(DecoderCmd::Seek(target_ms)) => {
                            let _ = dec.seek_ms(target_ms);
                            anchor_pos_ms = target_ms;
                            play_anchor = Instant::now();
                            if let Ok(Some(frame)) = dec.next_frame() {
                                let _ = ev_tx.try_send(DecoderEvent::Frame {
                                    width: frame.width,
                                    height: frame.height,
                                    rgba: frame.rgba,
                                    pos_ms: frame.pos_ms,
                                });
                                ctx_bg.request_repaint();
                            }
                            continue;
                        }
                    }
                }
                while let Ok(cmd) = cmd_rx.try_recv() {
                    match cmd {
                        DecoderCmd::Stop => return,
                        DecoderCmd::Pause => {
                            anchor_pos_ms = anchor_pos_ms.saturating_add(play_anchor.elapsed().as_millis() as u64);
                            paused = true;
                        }
                        DecoderCmd::Resume => {
                            paused = false;
                            play_anchor = Instant::now();
                        }
                        DecoderCmd::Seek(target_ms) => {
                            let _ = dec.seek_ms(target_ms);
                            anchor_pos_ms = target_ms;
                            play_anchor = Instant::now();
                        }
                    }
                }
                if paused {
                    continue;
                }

                match dec.next_frame() {
                    Ok(Some(frame)) => {
                        let mut target_elapsed = frame.pos_ms.saturating_sub(anchor_pos_ms);
                        let saved_anchor_pos_ms = anchor_pos_ms;
                        loop {
                            while let Ok(cmd) = cmd_rx.try_recv() {
                                match cmd {
                                    DecoderCmd::Stop => return,
                                    DecoderCmd::Pause => {
                                        anchor_pos_ms = frame.pos_ms;
                                        paused = true;
                                    }
                                    DecoderCmd::Resume => {
                                        if paused {
                                            anchor_pos_ms = saved_anchor_pos_ms;
                                        }
                                        paused = false;
                                        play_anchor = Instant::now();
                                    }
                                    DecoderCmd::Seek(target_ms) => {
                                        let _ = dec.seek_ms(target_ms);
                                        anchor_pos_ms = target_ms;
                                        play_anchor = Instant::now();
                                        target_elapsed = 0;
                                    }
                                }
                            }
                            if paused {
                                break;
                            }
                            let wall_elapsed = play_anchor.elapsed().as_millis() as u64;
                            if wall_elapsed + 4 >= target_elapsed {
                                break;
                            }
                            let wait = (target_elapsed - wall_elapsed).min(20);
                            thread::sleep(Duration::from_millis(wait));
                        }
                        if paused {
                            continue;
                        }
                        if let Err(mpsc::TrySendError::Disconnected(_)) =
                            ev_tx.try_send(DecoderEvent::Frame {
                                width: frame.width,
                                height: frame.height,
                                rgba: frame.rgba,
                                pos_ms: frame.pos_ms,
                            })
                        {
                            return;
                        }
                        ctx_bg.request_repaint();
                    }
                    Ok(None) => {
                        let _ = ev_tx.send(DecoderEvent::Ended);
                        ctx_bg.request_repaint();
                        match cmd_rx.recv() {
                            Ok(DecoderCmd::Seek(target_ms)) => {
                                let _ = dec.seek_ms(target_ms);
                                anchor_pos_ms = target_ms;
                                play_anchor = Instant::now();
                                // Keep decoder paused to match UI `state.playing == false`; show preview frame.
                                paused = true;
                                if let Ok(Some(frame)) = dec.next_frame() {
                                    let _ = ev_tx.try_send(DecoderEvent::Frame {
                                        width: frame.width,
                                        height: frame.height,
                                        rgba: frame.rgba,
                                        pos_ms: frame.pos_ms,
                                    });
                                    ctx_bg.request_repaint();
                                }
                            }
                            Ok(DecoderCmd::Resume) => {
                                let _ = dec.seek_ms(0);
                                anchor_pos_ms = 0;
                                play_anchor = Instant::now();
                                paused = false;
                            }
                            Ok(DecoderCmd::Pause) => {
                                paused = true;
                            }
                            _ => return,
                        }
                    }
                    Err(e) => {
                        let _ = ev_tx.send(DecoderEvent::Error(e));
                        ctx_bg.request_repaint();
                        return;
                    }
                }
            }
        });

        self.decoder = Some(VideoDecoderHandle {
            cmd_tx,
            ev_rx,
            join: Some(handle),
        });
    }

    /// Releases the background decoder thread, MCI audio alias, and texture immediately.
    pub fn close(&mut self) {
        self.open = false;
        self.playing = false;
        self.loading = false;
        self.error = None;
        self.decoder = None;
        self.frame_tex = None;
        self.local_path = None;
        self.position_ms = 0;
        self.duration_ms = 0;
        self.seek_slider_ms = 0.0;
        self.last_tick = None;
        self.ended = false;
        crate::win_mem::stop_video_audio();
    }

    fn update_frame(&mut self, ctx: &egui::Context, w: usize, h: usize, rgba: &[u8]) {
        let img = egui::ColorImage::from_rgba_unmultiplied([w, h], rgba);
        match &mut self.frame_tex {
            Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
            None => {
                self.frame_tex =
                    Some(ctx.load_texture("video_player_frame", img, egui::TextureOptions::LINEAR));
            }
        }
    }
}

/// Actions emitted by [`render_video_player_modal`] back to `ZaloLiteApp`.
pub enum VideoPlayerAction {
    SaveVideo { url: String, file_name: String },
    OpenExternal(String),
}

fn format_mm_ss(ms: u64) -> String {
    let total_sec = ms / 1000;
    format!("{:02}:{:02}", total_sec / 60, total_sec % 60)
}

/// Renders the in-app Video Player modal with play/pause, seek bar, mute, and save controls.
pub fn render_video_player_modal(
    ctx: &egui::Context,
    p: &ThemePalette,
    state: &mut VideoPlayerState,
) -> Vec<VideoPlayerAction> {
    let mut actions = Vec::new();
    if !state.open {
        return actions;
    }

    // Drain any latest decoded frames from the background decoder thread without blocking UI.
    let mut pending_frame: Option<(usize, usize, Vec<u8>, u64)> = None;
    let mut meta_dur: Option<u64> = None;
    let mut ended = false;
    let mut dec_err: Option<String> = None;

    if let Some(ref dec) = state.decoder {
        while let Ok(ev) = dec.ev_rx.try_recv() {
            match ev {
                DecoderEvent::Meta { duration_ms } => meta_dur = Some(duration_ms),
                DecoderEvent::Frame {
                    width,
                    height,
                    rgba,
                    pos_ms,
                } => {
                    pending_frame = Some((width, height, rgba, pos_ms));
                }
                DecoderEvent::Ended => ended = true,
                DecoderEvent::Error(e) => dec_err = Some(e),
            }
        }
    }

    if let Some(d) = meta_dur {
        state.duration_ms = d;
    }
    if let Some((w, h, rgba, pos_ms)) = pending_frame {
        if state.playing {
            state.position_ms = pos_ms;
            if !state.dragging_seek {
                state.seek_slider_ms = pos_ms as f64;
            }
        }
        state.update_frame(ctx, w, h, &rgba);
    }
    if ended {
        state.playing = false;
        state.ended = true;
        crate::win_mem::pause_video_audio();
    }
    if let Some(err) = dec_err {
        state.error = Some(err);
        state.playing = false;
        crate::win_mem::pause_video_audio();
    }

    let mut open = state.open;
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        open = false;
    }

    let toggle_play_now = state.local_path.is_some()
        && !ctx.wants_keyboard_input()
        && ctx.input(|i| i.key_pressed(egui::Key::Space));
    let seek_delta_ms: Option<i64> = if state.local_path.is_some() && !ctx.wants_keyboard_input() {
        ctx.input(|i| {
            if i.key_pressed(egui::Key::ArrowLeft) {
                Some(-5000)
            } else if i.key_pressed(egui::Key::ArrowRight) {
                Some(5000)
            } else {
                None
            }
        })
    } else {
        None
    };

    let is_http_url = state.url.starts_with("https://") || state.url.starts_with("http://");
    let mut perform_toggle_play = toggle_play_now;
    if let Some(delta) = seek_delta_ms {
        let target = if delta < 0 {
            state.position_ms.saturating_sub((-delta) as u64)
        } else {
            let next = state.position_ms.saturating_add(delta as u64);
            if state.duration_ms > 0 {
                next.min(state.duration_ms)
            } else {
                next
            }
        };
        state.position_ms = target;
        state.seek_slider_ms = target as f64;
        state.ended = false;
        if let Some(ref dec) = state.decoder {
            let _ = dec.cmd_tx.send(DecoderCmd::Seek(target));
        }
        if state.playing {
            crate::win_mem::play_video_audio_from(target, state.muted);
        }
    }

    let title = if state.file_name.trim().is_empty() {
        "Trình phát Video".to_string()
    } else {
        format!("Video — {}", state.file_name.trim())
    };

    let dp = &theme::ZALO_DARK;
    let _ = p;
    let vp = ctx.content_rect().size();
    let vw = 740.0_f32.min((vp.x - 32.0).max(320.0));
    let vh = 520.0_f32.min((vp.y - 32.0).max(260.0));
    egui::Window::new(title)
        .id(egui::Id::new("zalo_video_player_modal"))
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(true)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, dp).fill(egui::Color32::from_rgb(20, 24, 31)))
        .default_size([vw, vh])
        .show(ctx, |ui| {
            let canvas_h = (ui.available_height() - 56.0).max(200.0);
            let canvas_w = ui.available_width().max(320.0);
            let (canvas_rect, _) =
                ui.allocate_exact_size(egui::vec2(canvas_w, canvas_h), egui::Sense::hover());
            ui.painter()
                .rect_filled(canvas_rect, 8.0, egui::Color32::from_rgb(10, 12, 16));

            if state.loading {
                ui.scope_builder(egui::UiBuilder::new().max_rect(canvas_rect), |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.colored_label(
                                dp.text,
                                "Đang tải video từ máy chủ Zalo...",
                            );
                        });
                    });
                });
            } else if let Some(ref err) = state.error {
                ui.scope_builder(egui::UiBuilder::new().max_rect(canvas_rect), |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.colored_label(dp.danger, err);
                            ui.add_space(8.0);
                            if is_http_url
                                && theme::secondary_button(ui, dp, "Mở bằng trình duyệt").clicked()
                            {
                                actions.push(VideoPlayerAction::OpenExternal(state.url.clone()));
                            }
                        });
                    });
                });
            } else if let Some(ref tex) = state.frame_tex {
                let sz = tex.size_vec2();
                let scale = (canvas_w / sz.x.max(1.0)).min(canvas_h / sz.y.max(1.0));
                let draw_sz = sz * scale;
                let draw_rect = egui::Rect::from_center_size(canvas_rect.center(), draw_sz);
                ui.put(
                    draw_rect,
                    egui::Image::new((tex.id(), draw_sz)).corner_radius(6.0),
                );
            } else {
                ui.scope_builder(egui::UiBuilder::new().max_rect(canvas_rect), |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            if cfg!(windows) {
                                ui.spinner();
                                ui.add_space(6.0);
                            }
                            ui.colored_label(
                                dp.subtext,
                                if cfg!(windows) {
                                    "Đang giải mã khung hình video..."
                                } else {
                                    "Trình phát video nội bộ hiện chỉ hỗ trợ trên Windows."
                                },
                            );
                            if !cfg!(windows) && is_http_url {
                                ui.add_space(8.0);
                                if theme::secondary_button(ui, dp, "Mở bằng trình duyệt").clicked() {
                                    actions.push(VideoPlayerAction::OpenExternal(state.url.clone()));
                                }
                            }
                        });
                    });
                });
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if icons::icon_button(
                    ui,
                    dp,
                    if state.playing { Icon::Pause } else { Icon::Play },
                    16.0,
                    egui::vec2(32.0, 32.0),
                    dp.text,
                    false,
                    if state.playing {
                        "Tạm dừng (Space)"
                    } else {
                        "Phát (Space)"
                    },
                )
                .clicked()
                    && state.local_path.is_some()
                {
                    perform_toggle_play = true;
                }
                if perform_toggle_play {
                    if state.ended {
                        state.ended = false;
                        state.position_ms = 0;
                        state.seek_slider_ms = 0.0;
                        if let Some(ref dec) = state.decoder {
                            let _ = dec.cmd_tx.send(DecoderCmd::Seek(0));
                            let _ = dec.cmd_tx.send(DecoderCmd::Resume);
                        }
                        state.playing = true;
                        crate::win_mem::play_video_audio_from(0, state.muted);
                    } else if state.playing {
                        state.playing = false;
                        if let Some(ref dec) = state.decoder {
                            let _ = dec.cmd_tx.send(DecoderCmd::Pause);
                        }
                        crate::win_mem::pause_video_audio();
                    } else {
                        state.playing = true;
                        if let Some(ref dec) = state.decoder {
                            let _ = dec.cmd_tx.send(DecoderCmd::Resume);
                        }
                        crate::win_mem::play_video_audio_from(state.position_ms, state.muted);
                    }
                }

                ui.add_enabled_ui(state.local_path.is_some(), |ui| {
                    if icons::icon_button(
                        ui,
                        dp,
                        if state.muted {
                            Icon::VolumeOff
                        } else {
                            Icon::VolumeOn
                        },
                        16.0,
                        egui::vec2(32.0, 32.0),
                        dp.subtext,
                        state.muted,
                        if state.muted { "Bật tiếng" } else { "Tắt tiếng" },
                    )
                    .clicked()
                    {
                        state.muted = !state.muted;
                        crate::win_mem::set_video_audio_muted(state.muted);
                    }
                });

                let max_ms = state.duration_ms.max(1) as f64;
                ui.label(
                    egui::RichText::new(format!(
                        "{} / {}",
                        format_mm_ss(state.position_ms),
                        format_mm_ss(state.duration_ms)
                    ))
                    .small()
                    .color(dp.subtext),
                );

                let save_reserve = if is_http_url {
                    108.0
                } else {
                    12.0
                };
                let bar_w = (ui.available_width() - save_reserve).max(80.0);
                let (bar_rect, bar_resp) = ui.allocate_exact_size(
                    egui::vec2(bar_w, 22.0),
                    egui::Sense::click_and_drag(),
                );
                let bar_resp = bar_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                state.dragging_seek = bar_resp.dragged();
                let frac = (state.seek_slider_ms / max_ms).clamp(0.0, 1.0) as f32;
                let track = egui::Rect::from_center_size(bar_rect.center(), egui::vec2(bar_w, 4.0));
                ui.painter().rect_filled(track, 2.0, dp.border);
                let filled = egui::Rect::from_min_max(
                    track.min,
                    egui::pos2(track.left() + bar_w * frac, track.max.y),
                );
                ui.painter().rect_filled(filled, 2.0, dp.nav_blue);
                let thumb_x = track.left() + bar_w * frac;
                let thumb_r = if bar_resp.hovered() || bar_resp.dragged() { 7.0 } else { 5.5 };
                ui.painter().circle_filled(
                    egui::pos2(thumb_x, track.center().y),
                    thumb_r,
                    egui::Color32::WHITE,
                );
                if bar_resp.dragged() || bar_resp.clicked() {
                    if let Some(pos) = bar_resp.interact_pointer_pos() {
                        let new_frac = ((pos.x - track.left()) / bar_w).clamp(0.0, 1.0) as f64;
                        state.seek_slider_ms = new_frac * max_ms;
                    }
                }
                let commit_seek = bar_resp.drag_stopped() || bar_resp.clicked();
                if commit_seek {
                    let target = state.seek_slider_ms.max(0.0) as u64;
                    state.position_ms = target;
                    state.ended = false;
                    if let Some(ref dec) = state.decoder {
                        let _ = dec.cmd_tx.send(DecoderCmd::Seek(target));
                    }
                    if state.playing {
                        crate::win_mem::play_video_audio_from(target, state.muted);
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if is_http_url
                        && theme::secondary_button(ui, dp, "Lưu video").clicked()
                    {
                        let fname = if state.file_name.trim().is_empty() {
                            format!("video_{}.mp4", state.msg_id)
                        } else {
                            state.file_name.clone()
                        };
                        actions.push(VideoPlayerAction::SaveVideo {
                            url: state.url.clone(),
                            file_name: fname,
                        });
                    }
                });
            });
        });

    if !open {
        state.close();
    } else if state.playing {
        // The background decoder thread already triggers `request_repaint()` on each decoded frame;
        // keep a lightweight 250ms fallback timer solely to advance UI status if decoding stalls.
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    actions
}

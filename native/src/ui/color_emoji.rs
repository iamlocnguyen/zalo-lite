//! Pure-Rust OpenType `COLRv0` + `CPAL` + `GSUB` + `glyf` color emoji rasterizer & LRU texture cache.
//! Enables crisp full-color Windows 11 / Zalo PC emojis (`❤️`, `👍`, `😆`, ZWJ sequences, skin tones)
//! inside `egui_software_backend` with zero external crates.
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use egui;

const MAX_EMOJI_TEX_CACHE: usize = 160;
const MAX_COMPOUND_DEPTH: usize = 8;

/// Extracts a complete Unicode emoji cluster from the beginning of `s`, if present.
/// Supports variation selectors (`U+FE0F`), skin-tone modifiers (`U+1F3FB..=U+1F3FF`),
/// keycap sequences (`U+20E3`), ZWJ (`U+200D`) chains, and regional indicator pairs.
pub fn next_emoji_cluster(s: &str) -> Option<&str> {
    let mut chars = s.char_indices();
    let (_, first) = chars.next()?;
    if !is_emoji_base(first) {
        return None;
    }
    let mut end = first.len_utf8();

    // Regional indicator flag pairs (two consecutive 1F1E6..=1F1FF codepoints).
    if is_regional_indicator(first) {
        if let Some((idx, second)) = chars.next() {
            if is_regional_indicator(second) {
                end = idx + second.len_utf8();
            }
        }
        return Some(&s[..end]);
    }

    // Consume variation selector, skin-tone modifier, keycap combining mark, or ZWJ chains.
    loop {
        let rest = &s[end..];
        let Some(next_ch) = rest.chars().next() else {
            break;
        };
        if matches!(next_ch, '\u{FE0E}' | '\u{FE0F}' | '\u{20E3}') || is_skin_tone(next_ch) {
            end += next_ch.len_utf8();
            continue;
        }
        if next_ch == '\u{200D}' {
            let after_zwj = &s[end + next_ch.len_utf8()..];
            if let Some(joined) = after_zwj.chars().next() {
                if is_emoji_base(joined) || matches!(joined, '\u{2640}' | '\u{2642}' | '\u{2695}' | '\u{2696}' | '\u{2708}') {
                    end += next_ch.len_utf8() + joined.len_utf8();
                    continue;
                }
            }
        }
        break;
    }

    // Plain ASCII digits/symbols (#, *, 0..9) are only emoji clusters when followed by U+20E3 keycap.
    if first.is_ascii() && !s[..end].contains('\u{20E3}') {
        return None;
    }
    Some(&s[..end])
}

/// Returns `true` when `c` can start a color emoji sequence.
pub fn is_emoji_base(c: char) -> bool {
    let u = c as u32;
    matches!(
        u,
        0x203C | 0x2049
            | 0x2122 | 0x2139
            | 0x2194..=0x2199
            | 0x21A9..=0x21AA
            | 0x231A..=0x231B
            | 0x2328 | 0x23CF
            | 0x23E9..=0x23F3
            | 0x23F8..=0x23FA
            | 0x24C2
            | 0x25AA..=0x25AB | 0x25B6 | 0x25C0 | 0x25FB..=0x25FE
            | 0x2600..=0x27BF
            | 0x2934..=0x2935
            | 0x2B05..=0x2B07 | 0x2B1B..=0x2B1C | 0x2B50 | 0x2B55
            | 0x3030 | 0x303D | 0x3297 | 0x3299
            | 0x1F000..=0x1FAFF
            | 0x23 | 0x2A | 0x30..=0x39
    )
}

fn is_skin_tone(c: char) -> bool {
    matches!(c as u32, 0x1F3FB..=0x1F3FF)
}

fn is_regional_indicator(c: char) -> bool {
    matches!(c as u32, 0x1F1E6..=0x1F1FF)
}

/// Installs the parsed `COLRv0` font into `ctx` temp data for UI modules to query.
///
/// Retains the provided `font_bytes` in memory; prefer [`install_from_path`] for large system fonts.
#[allow(dead_code)]
pub fn install(ctx: &egui::Context, font_bytes: Vec<u8>) {
    if let Some(parsed) = ParsedColrFont::parse_owned(font_bytes) {
        let engine = Arc::new(Mutex::new(ColorEmojiEngine {
            font: parsed,
            tex_cache: HashMap::new(),
            tex_lru: VecDeque::new(),
        }));
        ctx.data_mut(|d| {
            d.insert_temp(egui::Id::new("zalo_color_emoji_engine"), engine);
        });
    }
}

/// Parses `COLRv0`/`CPAL` metadata from `path` on disk and drops the raw font buffer immediately,
/// reading individual glyph outlines from disk on cache miss to save ~12+ MB of permanent RAM.
#[allow(dead_code)]
pub fn install_from_path(ctx: &egui::Context, path: &Path) {
    let _ = install_from_path_with_outline_fallback(ctx, path);
}

/// Parses `COLRv0`/`CPAL` metadata from `path` on disk, installs the disk-streamed emoji engine,
/// and returns a stripped outline-only TTF (`cmap`-reachable glyphs only, without `COLR`/`CPAL`/hinting)
/// so `egui` (`TextEdit`/sidebar previews) renders emojis with ~1 MB instead of retaining 12.9 MB.
pub fn install_from_path_with_outline_fallback(ctx: &egui::Context, path: &Path) -> Option<Vec<u8>> {
    let font_bytes = std::fs::read(path).ok()?;
    let parsed = ParsedColrFont::parse_disk(&font_bytes, path.to_path_buf())?;
    let stripped = build_stripped_outline_ttf(&font_bytes, &parsed);
    let engine = Arc::new(Mutex::new(ColorEmojiEngine {
        font: parsed,
        tex_cache: HashMap::new(),
        tex_lru: VecDeque::new(),
    }));
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::new("zalo_color_emoji_engine"), engine);
    });
    stripped
}

/// Releases cached GPU/software emoji textures (e.g. when hiding to System Tray).
pub fn clear_textures(ctx: &egui::Context) {
    let eng_opt = ctx.data(|d| d.get_temp::<Arc<Mutex<ColorEmojiEngine>>>(egui::Id::new("zalo_color_emoji_engine")));
    if let Some(eng_arc) = eng_opt {
        if let Ok(mut eng) = eng_arc.lock() {
            eng.tex_cache.clear();
            eng.tex_cache.shrink_to_fit();
            eng.tex_lru.clear();
            eng.tex_lru.shrink_to_fit();
        }
    }
}

/// Returns a cached full-color `TextureHandle` for `cluster` rendered at `px × px`, if supported by the font.
pub fn emoji_texture(
    ctx: &egui::Context,
    cluster: &str,
    px: u16,
) -> Option<egui::TextureHandle> {
    let eng_opt = ctx.data(|d| d.get_temp::<Arc<Mutex<ColorEmojiEngine>>>(egui::Id::new("zalo_color_emoji_engine")));
    let eng_arc = eng_opt?;
    let mut eng = eng_arc.lock().ok()?;
    eng.get_or_render(ctx, cluster, px)
}

/// Paints `cluster` as a full-color emoji image centered at `rect`, falling back to text if unavailable.
pub fn paint_emoji_at(
    ui: &egui::Ui,
    rect: egui::Rect,
    cluster: &str,
    px_hint: f32,
    fallback_color: egui::Color32,
) {
    let render_px = ((px_hint * ui.ctx().pixels_per_point()).round() as u16).clamp(16, 64);
    if let Some(tex) = emoji_texture(ui.ctx(), cluster, render_px) {
        let img_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(px_hint, px_hint));
        ui.painter().image(
            tex.id(),
            img_rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    } else {
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            cluster,
            egui::FontId::proportional(px_hint * 0.92),
            fallback_color,
        );
    }
}

/// Self-check helper verifying that `font_bytes` parses `COLRv0`/`CPAL` and rasterizes `"❤️"` to non-empty RGBA pixels.
pub fn self_check_colr_rasterize(font_bytes: &[u8]) -> Result<(), String> {
    let parsed = ParsedColrFont::parse_owned(font_bytes.to_vec())
        .ok_or_else(|| "Không parse được bảng COLR/CPAL của font emoji".to_string())?;
    let rgba = parsed
        .rasterize_cluster("❤️", 24)
        .ok_or_else(|| "Không rasterize được emoji ❤️".to_string())?;
    if rgba.len() != 24 * 24 * 4 || rgba.chunks_exact(4).all(|px| px[3] == 0) {
        return Err("Ảnh emoji ❤️ rasterize ra bị rỗng hoàn toàn".to_string());
    }
    Ok(())
}

struct ColorEmojiEngine {
    font: ParsedColrFont,
    tex_cache: HashMap<(String, u16), Option<egui::TextureHandle>>,
    tex_lru: VecDeque<(String, u16)>,
}

impl ColorEmojiEngine {
    fn get_or_render(
        &mut self,
        ctx: &egui::Context,
        cluster: &str,
        px: u16,
    ) -> Option<egui::TextureHandle> {
        let key = (cluster.to_string(), px);
        if let Some(cached) = self.tex_cache.get(&key) {
            let res = cached.clone();
            if res.is_some() {
                if let Some(pos) = self.tex_lru.iter().position(|k| k == &key) {
                    if let Some(entry) = self.tex_lru.remove(pos) {
                        self.tex_lru.push_back(entry);
                    }
                }
            }
            return res;
        }
        let tex = self.font.rasterize_cluster(cluster, px).map(|rgba| {
            let img = egui::ColorImage::from_rgba_unmultiplied([px as usize, px as usize], &rgba);
            ctx.load_texture(
                format!("colr_emj:{cluster}:{px}"),
                img,
                egui::TextureOptions::LINEAR,
            )
        });
        if tex.is_some() {
            while self.tex_lru.len() >= MAX_EMOJI_TEX_CACHE {
                if let Some(old) = self.tex_lru.pop_front() {
                    self.tex_cache.remove(&old);
                }
            }
            self.tex_lru.push_back(key.clone());
        } else if self.tex_cache.len() > MAX_EMOJI_TEX_CACHE * 2 {
            // Bound negative lookup cache separately without evicting real emoji textures.
            self.tex_cache.retain(|_, v| v.is_some());
        }
        self.tex_cache.insert(key, tex.clone());
        tex
    }
}

enum GlyphByteSource {
    /// Streams only requested glyph byte ranges from disk on cache miss (zero retained TTF buffer).
    Disk(PathBuf),
    /// Retains an in-memory TTF slice (used by headless `--self-check`).
    Owned(Vec<u8>),
}

struct ParsedColrFont {
    source: GlyphByteSource,
    glyf_off: usize,
    loca_offsets: Vec<u32>,
    cmap: HashMap<u32, u16>,
    ligatures: HashMap<Vec<u16>, u16>,
    colr_base: HashMap<u16, (u16, u16)>,
    colr_layers: Vec<(u16, u16)>, // (glyph_id, palette_index)
    cpal_colors: Vec<[u8; 4]>,     // RGBA premultiplied-ready sRGB bytes
}

impl ParsedColrFont {
    fn parse_owned(data: Vec<u8>) -> Option<Self> {
        Self::parse_inner(&data, GlyphByteSource::Owned(Vec::new())).map(|mut parsed| {
            parsed.source = GlyphByteSource::Owned(data);
            parsed
        })
    }

    fn parse_disk(data: &[u8], path: PathBuf) -> Option<Self> {
        Self::parse_inner(data, GlyphByteSource::Disk(path))
    }

    fn parse_inner(data: &[u8], source: GlyphByteSource) -> Option<Self> {
        if data.len() < 12 {
            return None;
        }
        let num_tables = read_u16(data, 4)? as usize;
        let mut tables: HashMap<[u8; 4], (usize, usize)> = HashMap::new();
        for i in 0..num_tables {
            let off = 12 + i * 16;
            if off + 16 > data.len() {
                break;
            }
            let tag = [data[off], data[off + 1], data[off + 2], data[off + 3]];
            let t_off = read_u32(data, off + 8)? as usize;
            let t_len = read_u32(data, off + 12)? as usize;
            if t_off.saturating_add(t_len) <= data.len() {
                tables.insert(tag, (t_off, t_len));
            }
        }

        let &(head_off, _) = tables.get(b"head")?;
        let &(maxp_off, _) = tables.get(b"maxp")?;
        let &(loca_off, _) = tables.get(b"loca")?;
        let &(glyf_off, glyf_len) = tables.get(b"glyf")?;
        let &(cmap_off, _) = tables.get(b"cmap")?;
        let &(colr_off, _) = tables.get(b"COLR")?;
        let &(cpal_off, _) = tables.get(b"CPAL")?;

        let index_to_loc_fmt = read_i16(data, head_off + 50)?;
        let num_glyphs = read_u16(data, maxp_off + 4)? as usize;
        let mut loca_offsets = Vec::with_capacity(num_glyphs + 1);
        for idx in 0..=num_glyphs {
            let val = if index_to_loc_fmt == 0 {
                read_u16(data, loca_off + idx * 2).map(|v| u32::from(v) * 2)
            } else {
                read_u32(data, loca_off + idx * 4)
            }?;
            loca_offsets.push(val.min(glyf_len as u32));
        }
        let cmap = parse_cmap(data, cmap_off);
        if cmap.is_empty() {
            return None;
        }

        let ligatures = tables
            .get(b"GSUB")
            .map(|&(gsub_off, _)| parse_gsub_ligatures(data, gsub_off))
            .unwrap_or_default();

        // Parse COLR v0 base records and layer records (present in both COLR v0 and COLR v1 Windows fonts).
        let num_base = read_u16(data, colr_off + 2)? as usize;
        let base_rel = read_u32(data, colr_off + 4)? as usize;
        let layer_rel = read_u32(data, colr_off + 8)? as usize;
        let num_layer = read_u16(data, colr_off + 12)? as usize;

        let mut colr_base = HashMap::with_capacity(num_base);
        let base_abs = colr_off + base_rel;
        for i in 0..num_base {
            let rec = base_abs + i * 6;
            if rec + 6 > data.len() {
                break;
            }
            let gid = read_u16(data, rec)?;
            let first_layer = read_u16(data, rec + 2)?;
            let n_layers = read_u16(data, rec + 4)?;
            colr_base.insert(gid, (first_layer, n_layers));
        }

        let mut colr_layers = Vec::with_capacity(num_layer);
        let layer_abs = colr_off + layer_rel;
        for i in 0..num_layer {
            let rec = layer_abs + i * 4;
            if rec + 4 > data.len() {
                break;
            }
            let gid = read_u16(data, rec)?;
            let pal_idx = read_u16(data, rec + 2)?;
            colr_layers.push((gid, pal_idx));
        }

        // Parse CPAL palette 0 colors (BGRA in TTF -> RGBA).
        let num_color_records = read_u16(data, cpal_off + 6)? as usize;
        let colors_rel = read_u32(data, cpal_off + 8)? as usize;
        let colors_abs = cpal_off + colors_rel;
        let mut cpal_colors = Vec::with_capacity(num_color_records);
        for i in 0..num_color_records {
            let rec = colors_abs + i * 4;
            if rec + 4 > data.len() {
                break;
            }
            let b = data[rec];
            let g = data[rec + 1];
            let r = data[rec + 2];
            let a = data[rec + 3];
            cpal_colors.push([r, g, b, a]);
        }

        Some(Self {
            source,
            glyf_off,
            loca_offsets,
            cmap,
            ligatures,
            colr_base,
            colr_layers,
            cpal_colors,
        })
    }

    fn resolve_cluster_gid(&self, cluster: &str) -> Option<u16> {
        let raw_gids: Vec<u16> = cluster
            .chars()
            .filter(|&c| c != '\u{FE0E}')
            .filter_map(|c| self.cmap.get(&(c as u32)).copied())
            .collect();
        if raw_gids.len() > 1 {
            if let Some(&lig) = self.ligatures.get(&raw_gids) {
                return Some(lig);
            }
        }
        let no_vs: Vec<u16> = cluster
            .chars()
            .filter(|&c| c != '\u{FE0E}' && c != '\u{FE0F}')
            .filter_map(|c| self.cmap.get(&(c as u32)).copied())
            .collect();
        if no_vs.len() > 1 {
            if let Some(&lig) = self.ligatures.get(&no_vs) {
                return Some(lig);
            }
        }
        no_vs.first().copied().or_else(|| raw_gids.first().copied())
    }

    fn rasterize_cluster(&self, cluster: &str, px: u16) -> Option<Vec<u8>> {
        let base_gid = self.resolve_cluster_gid(cluster)?;
        let mut file_handle = match &self.source {
            GlyphByteSource::Disk(path) => File::open(path).ok(),
            GlyphByteSource::Owned(_) => None,
        };
        let mut scratch = Vec::new();
        let mut layer_contours: Vec<([u8; 4], Vec<Vec<(f32, f32)>>)> = Vec::new();
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;

        if let Some(&(first_layer, n_layers)) = self.colr_base.get(&base_gid) {
            if n_layers == 0 {
                return None;
            }
            let start = first_layer as usize;
            let end = start.saturating_add(n_layers as usize);
            if end > self.colr_layers.len() {
                return None;
            }
            let layers = &self.colr_layers[start..end];
            layer_contours.reserve(layers.len());
            for &(lgid, pal_idx) in layers {
                let color = if pal_idx == 0xFFFF {
                    [0x08, 0x1B, 0x3A, 0xFF]
                } else {
                    *self.cpal_colors.get(pal_idx as usize)?
                };
                let contours = self.extract_glyph_contours(
                    lgid,
                    [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                    0,
                    &mut file_handle,
                    &mut scratch,
                );
                for c in &contours {
                    for &(x, y) in c {
                        min_x = min_x.min(x);
                        min_y = min_y.min(y);
                        max_x = max_x.max(x);
                        max_y = max_y.max(y);
                    }
                }
                layer_contours.push((color, contours));
            }
        } else {
            // Monochrome outline fallback for glyphs lacking a COLRv0 entry.
            let contours = self.extract_glyph_contours(
                base_gid,
                [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                0,
                &mut file_handle,
                &mut scratch,
            );
            for c in &contours {
                for &(x, y) in c {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
            layer_contours.push(([0x1E, 0x29, 0x3B, 0xFF], contours));
        }

        if !min_x.is_finite() || max_x <= min_x || max_y <= min_y {
            return None;
        }

        let size = px as usize;
        let pad = (px as f32) * 0.06;
        let avail = (px as f32) - pad * 2.0;
        let span_x = (max_x - min_x).max(1.0);
        let span_y = (max_y - min_y).max(1.0);
        let scale = (avail / span_x).min(avail / span_y);
        let off_x = ((px as f32) - span_x * scale) * 0.5 - min_x * scale;
        let off_y = ((px as f32) - span_y * scale) * 0.5 + max_y * scale;

        let mut canvas = vec![0u8; size * size * 4];
        let mut alpha_buf = vec![0u8; size * size];

        for (color, contours) in layer_contours {
            if contours.is_empty() || color[3] == 0 {
                continue;
            }
            alpha_buf.fill(0);
            rasterize_contours_4x4(&contours, size, scale, off_x, off_y, &mut alpha_buf);
            let cr = f32::from(color[0]);
            let cg = f32::from(color[1]);
            let cb = f32::from(color[2]);
            let ca = f32::from(color[3]) / 255.0;
            for (i, &cov) in alpha_buf.iter().enumerate() {
                if cov == 0 {
                    continue;
                }
                let src_a = (f32::from(cov) / 255.0) * ca;
                let dst_idx = i * 4;
                let dst_a = f32::from(canvas[dst_idx + 3]) / 255.0;
                let out_a = src_a + dst_a * (1.0 - src_a);
                if out_a > 0.0001 {
                    let dr = f32::from(canvas[dst_idx]);
                    let dg = f32::from(canvas[dst_idx + 1]);
                    let db = f32::from(canvas[dst_idx + 2]);
                    let inv = 1.0 - src_a;
                    canvas[dst_idx] = ((cr * src_a + dr * dst_a * inv) / out_a).round().clamp(0.0, 255.0) as u8;
                    canvas[dst_idx + 1] = ((cg * src_a + dg * dst_a * inv) / out_a).round().clamp(0.0, 255.0) as u8;
                    canvas[dst_idx + 2] = ((cb * src_a + db * dst_a * inv) / out_a).round().clamp(0.0, 255.0) as u8;
                    canvas[dst_idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
        }

        Some(canvas)
    }

    fn glyph_byte_range(&self, gid: u16) -> Option<(usize, usize)> {
        let idx = gid as usize;
        let s = *self.loca_offsets.get(idx)? as usize;
        let e = *self.loca_offsets.get(idx + 1)? as usize;
        if s >= e {
            return None;
        }
        Some((self.glyf_off + s, self.glyf_off + e))
    }

    fn read_glyph_slice<'a>(
        &'a self,
        gid: u16,
        file_handle: &mut Option<File>,
        scratch: &'a mut Vec<u8>,
    ) -> Option<&'a [u8]> {
        let (start, end) = self.glyph_byte_range(gid)?;
        let len = end.checked_sub(start)?;
        if len == 0 || len > 512 * 1024 {
            return None;
        }
        match &self.source {
            GlyphByteSource::Owned(data) => data.get(start..end),
            GlyphByteSource::Disk(_) => {
                let file = file_handle.as_mut()?;
                file.seek(SeekFrom::Start(start as u64)).ok()?;
                scratch.resize(len, 0);
                file.read_exact(scratch).ok()?;
                Some(scratch.as_slice())
            }
        }
    }

    fn extract_glyph_contours(
        &self,
        gid: u16,
        xf: [f32; 6], // [a, b, c, d, tx, ty]
        depth: usize,
        file_handle: &mut Option<File>,
        scratch: &mut Vec<u8>,
    ) -> Vec<Vec<(f32, f32)>> {
        if depth > MAX_COMPOUND_DEPTH {
            return Vec::new();
        }
        let Some(g_slice) = self.read_glyph_slice(gid, file_handle, scratch) else {
            return Vec::new();
        };
        if g_slice.len() < 10 {
            return Vec::new();
        }
        let num_contours = read_i16(g_slice, 0).unwrap_or(0);
        if num_contours > 0 {
            extract_simple_contours(g_slice, num_contours as usize, xf)
        } else if num_contours < 0 {
            let owned_slice = g_slice.to_vec();
            self.extract_compound_contours(&owned_slice[10..], xf, depth, file_handle, scratch)
        } else {
            Vec::new()
        }
    }

    fn extract_compound_contours(
        &self,
        comp_bytes: &[u8],
        parent_xf: [f32; 6],
        depth: usize,
        file_handle: &mut Option<File>,
        scratch: &mut Vec<u8>,
    ) -> Vec<Vec<(f32, f32)>> {
        let mut out = Vec::new();
        let mut cur = 0usize;
        let g_end = comp_bytes.len();
        while cur + 4 <= g_end {
            let Some(flags) = read_u16(comp_bytes, cur) else { break };
            let Some(comp_gid) = read_u16(comp_bytes, cur + 2) else { break };
            cur += 4;

            let (arg1, arg2) = if (flags & 0x0001) != 0 {
                let a1 = read_i16(comp_bytes, cur).unwrap_or(0) as f32;
                let a2 = read_i16(comp_bytes, cur + 2).unwrap_or(0) as f32;
                cur += 4;
                (a1, a2)
            } else {
                if cur + 2 > g_end { break; }
                let a1 = (comp_bytes[cur] as i8) as f32;
                let a2 = (comp_bytes[cur + 1] as i8) as f32;
                cur += 2;
                (a1, a2)
            };

            let (mut a, mut b, mut c, mut d) = (1.0f32, 0.0f32, 0.0f32, 1.0f32);
            if (flags & 0x0008) != 0 {
                let s = f2dot14(read_i16(comp_bytes, cur).unwrap_or(0x4000));
                cur += 2;
                a = s;
                d = s;
            } else if (flags & 0x0040) != 0 {
                a = f2dot14(read_i16(comp_bytes, cur).unwrap_or(0x4000));
                d = f2dot14(read_i16(comp_bytes, cur + 2).unwrap_or(0x4000));
                cur += 4;
            } else if (flags & 0x0080) != 0 {
                a = f2dot14(read_i16(comp_bytes, cur).unwrap_or(0x4000));
                b = f2dot14(read_i16(comp_bytes, cur + 2).unwrap_or(0));
                c = f2dot14(read_i16(comp_bytes, cur + 4).unwrap_or(0));
                d = f2dot14(read_i16(comp_bytes, cur + 6).unwrap_or(0x4000));
                cur += 8;
            }

            let (tx, ty) = if (flags & 0x0002) != 0 {
                (arg1, arg2)
            } else {
                (0.0, 0.0)
            };
            // Compose parent_xf * local_xf
            let combined = [
                parent_xf[0] * a + parent_xf[2] * b,
                parent_xf[1] * a + parent_xf[3] * b,
                parent_xf[0] * c + parent_xf[2] * d,
                parent_xf[1] * c + parent_xf[3] * d,
                parent_xf[0] * tx + parent_xf[2] * ty + parent_xf[4],
                parent_xf[1] * tx + parent_xf[3] * ty + parent_xf[5],
            ];
            out.extend(self.extract_glyph_contours(comp_gid, combined, depth + 1, file_handle, scratch));

            if (flags & 0x0020) == 0 {
                break;
            }
        }
        out
    }
}

fn extract_simple_contours(
    g_slice: &[u8],
    num_contours: usize,
    xf: [f32; 6],
) -> Vec<Vec<(f32, f32)>> {
    let g_end = g_slice.len();
    let mut cur = 10usize;
    let mut end_pts = Vec::with_capacity(num_contours);
    for _ in 0..num_contours {
        let Some(ep) = read_u16(g_slice, cur) else {
            return Vec::new();
        };
        end_pts.push(ep as usize);
        cur += 2;
    }
    let total_pts = end_pts.last().copied().map(|v| v + 1).unwrap_or(0);
    if total_pts == 0 || total_pts > 4096 {
        return Vec::new();
    }
    let Some(instr_len) = read_u16(g_slice, cur) else {
        return Vec::new();
    };
    cur += 2 + instr_len as usize;
    if cur >= g_end {
        return Vec::new();
    }

    let mut flags = Vec::with_capacity(total_pts);
    while flags.len() < total_pts && cur < g_end {
        let f = g_slice[cur];
        cur += 1;
        flags.push(f);
        if (f & 0x08) != 0 && cur < g_end {
            let rep = g_slice[cur] as usize;
            cur += 1;
            for _ in 0..rep.min(total_pts - flags.len()) {
                flags.push(f);
            }
        }
    }
    if flags.len() != total_pts {
        return Vec::new();
    }

    let mut xs = Vec::with_capacity(total_pts);
    let mut x = 0i32;
    for &f in &flags {
        let dx = if (f & 0x02) != 0 {
            if cur >= g_end { return Vec::new(); }
            let v = i32::from(g_slice[cur]);
            cur += 1;
            if (f & 0x10) != 0 { v } else { -v }
        } else if (f & 0x10) != 0 {
            0
        } else {
            let v = i32::from(read_i16(g_slice, cur).unwrap_or(0));
            cur += 2;
            v
        };
        x += dx;
        xs.push(x as f32);
    }

    let mut ys = Vec::with_capacity(total_pts);
    let mut y = 0i32;
    for &f in &flags {
        let dy = if (f & 0x04) != 0 {
            if cur >= g_end { return Vec::new(); }
            let v = i32::from(g_slice[cur]);
            cur += 1;
            if (f & 0x20) != 0 { v } else { -v }
        } else if (f & 0x20) != 0 {
            0
        } else {
            let v = i32::from(read_i16(g_slice, cur).unwrap_or(0));
            cur += 2;
            v
        };
        y += dy;
        ys.push(y as f32);
    }

    let mut out = Vec::with_capacity(num_contours);
    let mut start = 0usize;
    for end in end_pts {
        if end < start || end >= total_pts {
            break;
        }
        let raw_pts: Vec<(f32, f32, bool)> = (start..=end)
            .map(|idx| {
                let px = xf[0] * xs[idx] + xf[2] * ys[idx] + xf[4];
                let py = xf[1] * xs[idx] + xf[3] * ys[idx] + xf[5];
                (px, py, (flags[idx] & 0x01) != 0)
            })
            .collect();
        let poly = flatten_ttf_contour(&raw_pts);
        if poly.len() >= 3 {
            out.push(poly);
        }
        start = end + 1;
    }
    out
}

fn flatten_ttf_contour(pts: &[(f32, f32, bool)]) -> Vec<(f32, f32)> {
    let n = pts.len();
    if n < 2 {
        return Vec::new();
    }
    let mut expanded: Vec<(f32, f32, bool)> = Vec::with_capacity(n * 2);
    for i in 0..n {
        let p0 = pts[i];
        let p1 = pts[(i + 1) % n];
        expanded.push(p0);
        if !p0.2 && !p1.2 {
            expanded.push(((p0.0 + p1.0) * 0.5, (p0.1 + p1.1) * 0.5, true));
        }
    }
    let Some(first_on) = expanded.iter().position(|p| p.2) else {
        return expanded.into_iter().map(|(x, y, _)| (x, y)).collect();
    };

    let m = expanded.len();
    let mut poly = Vec::with_capacity(m * 3);
    let mut idx = 0usize;
    while idx < m {
        let cur = expanded[(first_on + idx) % m];
        let next = expanded[(first_on + idx + 1) % m];
        if next.2 {
            poly.push((cur.0, cur.1));
            idx += 1;
        } else {
            let end = expanded[(first_on + idx + 2) % m];
            const STEPS: usize = 6;
            for step in 0..STEPS {
                let t = step as f32 / STEPS as f32;
                let u = 1.0 - t;
                let qx = u * u * cur.0 + 2.0 * u * t * next.0 + t * t * end.0;
                let qy = u * u * cur.1 + 2.0 * u * t * next.1 + t * t * end.1;
                poly.push((qx, qy));
            }
            idx += 2;
        }
    }
    poly
}

fn rasterize_contours_4x4(
    contours: &[Vec<(f32, f32)>],
    size: usize,
    scale: f32,
    off_x: f32,
    off_y: f32,
    alpha_out: &mut [u8],
) {
    let sub_w = size * 4;
    let mut edges: Vec<(f32, f32, f32, f32, i32)> = Vec::new();
    for c in contours {
        let len = c.len();
        if len < 3 {
            continue;
        }
        for i in 0..len {
            let (ax, ay) = c[i];
            let (bx, by) = c[(i + 1) % len];
            let x0 = ax * scale + off_x;
            let y0 = off_y - ay * scale;
            let x1 = bx * scale + off_x;
            let y1 = off_y - by * scale;
            if (y0 - y1).abs() < 1e-5 {
                continue;
            }
            if y0 < y1 {
                edges.push((x0, y0, x1, y1, 1));
            } else {
                edges.push((x1, y1, x0, y0, -1));
            }
        }
    }
    if edges.is_empty() {
        return;
    }

    let mut hits: Vec<(f32, i32)> = Vec::with_capacity(32);
    let mut row_cov = vec![0u16; size];
    for py in 0..size {
        row_cov.fill(0);
        for sy in 0..4 {
            let scan_y = py as f32 + (sy as f32 + 0.5) * 0.25;
            hits.clear();
            for &(x0, y0, x1, y1, dir) in &edges {
                if scan_y >= y0 && scan_y < y1 {
                    let t = (scan_y - y0) / (y1 - y0);
                    hits.push((x0 + t * (x1 - x0), dir));
                }
            }
            if hits.is_empty() {
                continue;
            }
            hits.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0i32;
            let mut prev_x = 0.0f32;
            for &(hx, dir) in &hits {
                if winding != 0 {
                    let start_sx = ((prev_x * 4.0).floor() as isize).clamp(0, sub_w as isize) as usize;
                    let end_sx = ((hx * 4.0).ceil() as isize).clamp(0, sub_w as isize) as usize;
                    for sx in start_sx..end_sx {
                        let cx = (sx as f32 + 0.5) * 0.25;
                        if cx >= prev_x && cx < hx {
                            row_cov[sx >> 2] += 1;
                        }
                    }
                }
                winding += dir;
                prev_x = hx;
            }
        }
        let row_base = py * size;
        for (px, &cnt) in row_cov.iter().enumerate() {
            if cnt > 0 {
                alpha_out[row_base + px] = ((u32::from(cnt) * 255) / 16).min(255) as u8;
            }
        }
    }
}

fn parse_cmap(data: &[u8], cmap_off: usize) -> HashMap<u32, u16> {
    let mut map = HashMap::new();
    let Some(num_sub) = read_u16(data, cmap_off + 2) else {
        return map;
    };
    let mut fmt12_off = None;
    let mut fmt4_off = None;
    for i in 0..num_sub as usize {
        let rec = cmap_off + 4 + i * 8;
        let Some(sub_rel) = read_u32(data, rec + 4) else { continue };
        let sub = cmap_off + sub_rel as usize;
        let Some(fmt) = read_u16(data, sub) else { continue };
        if fmt == 12 && fmt12_off.is_none() {
            fmt12_off = Some(sub);
        } else if fmt == 4 && fmt4_off.is_none() {
            fmt4_off = Some(sub);
        }
    }
    if let Some(sub) = fmt12_off {
        if let Some(n_groups) = read_u32(data, sub + 12) {
            for g in 0..n_groups as usize {
                let off = sub + 16 + g * 12;
                let (Some(sc), Some(ec), Some(sg)) = (
                    read_u32(data, off),
                    read_u32(data, off + 4),
                    read_u32(data, off + 8),
                ) else {
                    break;
                };
                if ec.saturating_sub(sc) > 65535 {
                    continue;
                }
                for c in sc..=ec {
                    if let Ok(gid) = u16::try_from(sg + (c - sc)) {
                        map.insert(c, gid);
                    }
                }
            }
        }
    } else if let Some(sub) = fmt4_off {
        if let Some(seg_count_x2) = read_u16(data, sub + 6) {
            let segs = (seg_count_x2 / 2) as usize;
            let end_base = sub + 14;
            let start_base = end_base + segs * 2 + 2;
            let delta_base = start_base + segs * 2;
            let range_base = delta_base + segs * 2;
            for i in 0..segs {
                let (Some(ec), Some(sc), Some(delta), Some(range_off)) = (
                    read_u16(data, end_base + i * 2),
                    read_u16(data, start_base + i * 2),
                    read_i16(data, delta_base + i * 2),
                    read_u16(data, range_base + i * 2),
                ) else {
                    break;
                };
                if sc == 0xFFFF && ec == 0xFFFF {
                    break;
                }
                for c in sc..=ec {
                    let gid = if range_off == 0 {
                        (i32::from(c) + i32::from(delta)) as u16
                    } else {
                        let glyph_addr = range_base + i * 2 + range_off as usize + (c - sc) as usize * 2;
                        let g = read_u16(data, glyph_addr).unwrap_or(0);
                        if g == 0 { 0 } else { (i32::from(g) + i32::from(delta)) as u16 }
                    };
                    if gid != 0 {
                        map.insert(u32::from(c), gid);
                    }
                }
            }
        }
    }
    map
}

fn parse_coverage(data: &[u8], off: usize) -> Vec<(u16, usize)> {
    let mut out = Vec::new();
    let Some(fmt) = read_u16(data, off) else { return out };
    let Some(cnt) = read_u16(data, off + 2) else { return out };
    if fmt == 1 {
        for i in 0..cnt as usize {
            if let Some(g) = read_u16(data, off + 4 + i * 2) {
                out.push((g, i));
            }
        }
    } else if fmt == 2 {
        for i in 0..cnt as usize {
            let rec = off + 4 + i * 6;
            let (Some(sg), Some(eg), Some(si)) = (
                read_u16(data, rec),
                read_u16(data, rec + 2),
                read_u16(data, rec + 4),
            ) else {
                break;
            };
            for g in sg..=eg {
                out.push((g, si as usize + (g - sg) as usize));
            }
        }
    }
    out
}

fn parse_gsub_ligatures(data: &[u8], gsub_off: usize) -> HashMap<Vec<u16>, u16> {
    let mut out = HashMap::new();
    let Some(lookup_list_rel) = read_u16(data, gsub_off + 8) else {
        return out;
    };
    let list_off = gsub_off + lookup_list_rel as usize;
    let Some(lookup_cnt) = read_u16(data, list_off) else {
        return out;
    };
    for i in 0..lookup_cnt as usize {
        let Some(l_rel) = read_u16(data, list_off + 2 + i * 2) else { continue };
        let lo = list_off + l_rel as usize;
        let Some(ltype) = read_u16(data, lo) else { continue };
        if ltype != 4 {
            continue;
        }
        let Some(sub_cnt) = read_u16(data, lo + 4) else { continue };
        for s in 0..sub_cnt as usize {
            let Some(s_rel) = read_u16(data, lo + 6 + s * 2) else { continue };
            let so = lo + s_rel as usize;
            let Some(fmt) = read_u16(data, so) else { continue };
            if fmt != 1 {
                continue;
            }
            let Some(cov_rel) = read_u16(data, so + 2) else { continue };
            let cov = parse_coverage(data, so + cov_rel as usize);
            for (first_gid, idx) in cov {
                let Some(lset_rel) = read_u16(data, so + 6 + idx * 2) else { continue };
                let lset_off = so + lset_rel as usize;
                let Some(l_cnt) = read_u16(data, lset_off) else { continue };
                for j in 0..l_cnt as usize {
                    let Some(lig_rel) = read_u16(data, lset_off + 2 + j * 2) else { continue };
                    let lig_off = lset_off + lig_rel as usize;
                    let (Some(lig_gid), Some(comp_cnt)) = (
                        read_u16(data, lig_off),
                        read_u16(data, lig_off + 2),
                    ) else {
                        continue;
                    };
                    if comp_cnt == 0 || comp_cnt > 16 {
                        continue;
                    }
                    let mut key = Vec::with_capacity(comp_cnt as usize);
                    key.push(first_gid);
                    for k in 0..(comp_cnt as usize - 1) {
                        if let Some(cg) = read_u16(data, lig_off + 4 + k * 2) {
                            key.push(cg);
                        }
                    }
                    out.entry(key).or_insert(lig_gid);
                }
            }
        }
    }
    out
}

fn f2dot14(raw: i16) -> f32 {
    f32::from(raw) / 16384.0
}

fn read_u16(data: &[u8], off: usize) -> Option<u16> {
    data.get(off..off + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn read_i16(data: &[u8], off: usize) -> Option<i16> {
    data.get(off..off + 2).map(|b| i16::from_be_bytes([b[0], b[1]]))
}

fn read_u32(data: &[u8], off: usize) -> Option<u32> {
    data.get(off..off + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Builds a compact outline-only TrueType container keeping only `cmap`-reachable glyphs
/// (plus compound dependencies) and stripping `COLR`/`CPAL`/hinting tables (~12 MB saved).
fn build_stripped_outline_ttf(data: &[u8], parsed: &ParsedColrFont) -> Option<Vec<u8>> {
    if data.len() < 12 || parsed.loca_offsets.len() < 2 {
        return None;
    }
    let num_tables = read_u16(data, 4)? as usize;
    let mut src_tables: HashMap<[u8; 4], (usize, usize)> = HashMap::new();
    for i in 0..num_tables {
        let off = 12 + i * 16;
        if off + 16 > data.len() {
            break;
        }
        let tag = [data[off], data[off + 1], data[off + 2], data[off + 3]];
        let t_off = read_u32(data, off + 8)? as usize;
        let t_len = read_u32(data, off + 12)? as usize;
        if t_off.saturating_add(t_len) <= data.len() {
            src_tables.insert(tag, (t_off, t_len));
        }
    }

    let num_glyphs = parsed.loca_offsets.len() - 1;
    let mut keep = vec![false; num_glyphs];
    let mut stack: Vec<(u16, usize)> = Vec::with_capacity(parsed.cmap.len() + 1);
    if num_glyphs > 0 {
        stack.push((0, 0)); // Always retain .notdef (gid 0)
    }
    for &gid in parsed.cmap.values() {
        stack.push((gid, 0));
    }

    while let Some((gid, depth)) = stack.pop() {
        let idx = gid as usize;
        if idx >= num_glyphs || keep[idx] {
            continue;
        }
        keep[idx] = true;
        if depth >= MAX_COMPOUND_DEPTH {
            continue;
        }
        let Some((s, e)) = parsed.glyph_byte_range(gid) else {
            continue;
        };
        let Some(g_slice) = data.get(s..e) else {
            continue;
        };
        if g_slice.len() >= 10 && read_i16(g_slice, 0).unwrap_or(0) < 0 {
            collect_compound_component_gids(&g_slice[10..], depth + 1, &mut stack);
        }
    }

    let mut new_glyf = Vec::with_capacity(256 * 1024);
    let mut new_loca = Vec::with_capacity((num_glyphs + 1) * 4);
    for (idx, &retain) in keep.iter().enumerate() {
        new_loca.extend_from_slice(&(new_glyf.len() as u32).to_be_bytes());
        if retain {
            if let Some((s, e)) = parsed.glyph_byte_range(idx as u16) {
                if let Some(g_slice) = data.get(s..e) {
                    new_glyf.extend_from_slice(g_slice);
                    while new_glyf.len() % 4 != 0 {
                        new_glyf.push(0);
                    }
                }
            }
        }
    }
    new_loca.extend_from_slice(&(new_glyf.len() as u32).to_be_bytes());

    let &(head_off, head_len) = src_tables.get(b"head")?;
    if head_len < 54 {
        return None;
    }
    let mut new_head = data.get(head_off..head_off + head_len)?.to_vec();
    new_head[8..12].fill(0); // checkSumAdjustment unused by ab_glyph
    new_head[50..52].copy_from_slice(&1i16.to_be_bytes()); // indexToLocFormat = 1 (u32 offsets)

    let mut out_tables: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    for tag in [b"OS/2", b"cmap", b"hhea", b"hmtx", b"maxp", b"name", b"post"] {
        if let Some(&(off, len)) = src_tables.get(tag) {
            if let Some(slice) = data.get(off..off + len) {
                out_tables.push((*tag, slice.to_vec()));
            }
        }
    }
    out_tables.push((*b"head", new_head));
    out_tables.push((*b"loca", new_loca));
    out_tables.push((*b"glyf", new_glyf));
    out_tables.sort_by_key(|(tag, _)| *tag);

    let nt = u16::try_from(out_tables.len()).ok()?;
    let max_pow2 = (nt as u32).next_power_of_two() >> if nt.is_power_of_two() { 0 } else { 1 };
    let search_range = (max_pow2 as u16).saturating_mul(16);
    let entry_selector = (max_pow2.trailing_zeros()) as u16;
    let range_shift = nt.saturating_mul(16).saturating_sub(search_range);

    let header_len = 12 + out_tables.len() * 16;
    let total_body: usize = out_tables.iter().map(|(_, b)| (b.len() + 3) & !3).sum();
    let mut ttf = Vec::with_capacity(header_len + total_body);
    ttf.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    ttf.extend_from_slice(&nt.to_be_bytes());
    ttf.extend_from_slice(&search_range.to_be_bytes());
    ttf.extend_from_slice(&entry_selector.to_be_bytes());
    ttf.extend_from_slice(&range_shift.to_be_bytes());

    let mut cur_off = header_len;
    for (tag, body) in &out_tables {
        let len = body.len() as u32;
        ttf.extend_from_slice(tag);
        ttf.extend_from_slice(&sfnt_checksum(body).to_be_bytes());
        ttf.extend_from_slice(&(cur_off as u32).to_be_bytes());
        ttf.extend_from_slice(&len.to_be_bytes());
        cur_off += (body.len() + 3) & !3;
    }
    for (_, body) in &out_tables {
        ttf.extend_from_slice(body);
        while ttf.len() % 4 != 0 {
            ttf.push(0);
        }
    }
    Some(ttf)
}

fn collect_compound_component_gids(comp_bytes: &[u8], depth: usize, stack: &mut Vec<(u16, usize)>) {
    let mut cur = 0usize;
    let g_end = comp_bytes.len();
    while cur + 4 <= g_end {
        let Some(flags) = read_u16(comp_bytes, cur) else { break };
        let Some(comp_gid) = read_u16(comp_bytes, cur + 2) else { break };
        cur += 4;
        stack.push((comp_gid, depth));
        cur += if (flags & 0x0001) != 0 { 4 } else { 2 };
        if (flags & 0x0008) != 0 {
            cur += 2;
        } else if (flags & 0x0040) != 0 {
            cur += 4;
        } else if (flags & 0x0080) != 0 {
            cur += 8;
        }
        if (flags & 0x0020) == 0 || cur > g_end {
            break;
        }
    }
}

fn sfnt_checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    for chunk in data.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum = sum.wrapping_add(u32::from_be_bytes(word));
    }
    sum
}

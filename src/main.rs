#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! PUBG map marker overlay.
//!
//! A borderless, click-through, always-on-top layered window. It does not read
//! the game's memory, inject into the game, capture the mouse, or take focus.
//! Home toggles the map, End hides it, PgUp/PgDn switch maps.

use std::cell::RefCell;
use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::mem;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use fontdue::{Font, FontSettings, Metrics};
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageFormat};
use serde::Deserialize;
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke,
    Transform,
};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const MAPS_JSON: &[u8] = include_bytes!("../assets/maps.json");

const ID_TOGGLE: i32 = 1;
const ID_HIDE: i32 = 2;
const ID_PREV: i32 = 3;
const ID_NEXT: i32 = 4;
const ID_EXIT: i32 = 5;
const TIMER_ID: usize = 1;

const KEYBIT_HOME: u32 = 1 << 0;
const KEYBIT_END: u32 = 1 << 1;
const KEYBIT_PRIOR: u32 = 1 << 2;
const KEYBIT_NEXT: u32 = 1 << 3;

static HOOK_HWND: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static HOOK_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);
static PAGE_KEYS: AtomicBool = AtomicBool::new(false);
static KEYS_DOWN: AtomicU32 = AtomicU32::new(0);
static KEYS_GRABBED: AtomicU32 = AtomicU32::new(0);

/// Resource id of the embedded exe icon (see build.rs / assets/icon.ico).
const IDI_APP: usize = 1;

const PANEL_X: f32 = 28.0;
const PANEL_Y: f32 = 28.0;
const PANEL_W: f32 = 340.0;
const LEGEND_ROW_H: f32 = 34.0;

/// Panel height for `rows` legend rows: header, one row per marker kind,
/// then the hotkey hint.
fn panel_height(rows: usize) -> f32 {
    LEGEND_ROW_H * rows as f32 + 168.0
}

/// JPEG quality for the cached, pre-scaled map backgrounds.
const BG_CACHE_QUALITY: u8 = 90;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

// ---------------------------------------------------------------------------
// Embedded assets
// ---------------------------------------------------------------------------

fn embedded_map(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "maps/Erangel.jpg" => include_bytes!("../assets/maps/Erangel.jpg"),
        "maps/Miramar.jpg" => include_bytes!("../assets/maps/Miramar.jpg"),
        "maps/Taego.jpg" => include_bytes!("../assets/maps/Taego.jpg"),
        "maps/Vikendi.jpg" => include_bytes!("../assets/maps/Vikendi.jpg"),
        "maps/Rondo.jpg" => include_bytes!("../assets/maps/Rondo.jpg"),
        "maps/Deston.jpg" => include_bytes!("../assets/maps/Deston.jpg"),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Data
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct MapData {
    maps: Vec<MapDef>,
}

#[derive(Deserialize)]
struct MapDef {
    id: String,
    name_cn: String,
    name_en: String,
    image: String,
    legend: Vec<LegendItem>,
    points: Vec<Marker>,
}

#[derive(Deserialize)]
struct LegendItem {
    kind: String,
    label: String,
    count: usize,
}

#[derive(Deserialize)]
struct Marker {
    kind: String,
    u: f32,
    v: f32,
}

#[derive(Deserialize)]
#[serde(default)]
struct Config {
    show_background: bool,
    background_opacity: f32,
    icon_scale: f32,
    dim: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            show_background: true,
            background_opacity: 1.0,
            icon_scale: 1.0,
            dim: 0.06,
        }
    }
}

fn load_maps() -> Result<Vec<MapDef>, String> {
    let data: MapData =
        serde_json::from_slice(MAPS_JSON).map_err(|e| format!("maps.json: {e}"))?;
    if data.maps.is_empty() {
        return Err("maps.json contains no maps".into());
    }
    Ok(data.maps)
}

fn load_config() -> Config {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("config.json"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("config.json"));
    }
    for path in candidates {
        if let Ok(text) = fs::read_to_string(&path) {
            match serde_json::from_str::<Config>(&text) {
                Ok(cfg) => {
                    log_line(&format!("config loaded: {}", path.display()));
                    return cfg;
                }
                Err(e) => log_line(&format!("config parse failed ({}): {e}", path.display())),
            }
        }
    }
    Config::default()
}

fn load_font() -> Result<(Font, String), String> {
    // Prefer a bold CJK face. msyh TTC files are parsed at collection index 0.
    let candidates = [
        r"C:\Windows\Fonts\msyhbd.ttc",
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\Dengb.ttf",
    ];
    for path in candidates {
        match fs::read(path) {
            Ok(bytes) => match Font::from_bytes(bytes, FontSettings::default()) {
                Ok(font) => return Ok((font, path.to_string())),
                Err(e) => log_line(&format!("font parse failed ({path}): {e}")),
            },
            Err(_) => {}
        }
    }
    Err("no usable Chinese font found (msyhbd/msyh/simhei)".into())
}

// ---------------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------------

struct App {
    hwnd: HWND,
    width: i32,
    height: i32,
    maps: Vec<MapDef>,
    current: usize,
    visible: bool,
    page_keys: bool,
    cfg: Config,
    /// Pre-rendered info panels, one per map. Rendering these once lets the
    /// (large) font object be dropped after startup.
    panels: Vec<Pixmap>,
    icons: Option<IconSet>,
    /// Pre-scaled backgrounds, JPEG-compressed. ~300-600 KB per map instead of
    /// a full 8 MB RGBA pixmap, so all six maps stay cached cheaply.
    bg: Vec<Option<Vec<u8>>>,
    bg_side: u32,
    /// Decoded background of the current map, reused across renders.
    cur_bg: Option<(usize, u32, Pixmap)>,
    /// Reusable full-screen render target, freed while hidden.
    pix: Option<Pixmap>,
    dib: Option<Dib>,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    fn new(
        hwnd: HWND,
        width: i32,
        height: i32,
        maps: Vec<MapDef>,
        current: usize,
        cfg: Config,
        panels: Vec<Pixmap>,
        icons: Option<IconSet>,
    ) -> Self {
        let bg = (0..maps.len()).map(|_| None).collect();
        Self {
            hwnd,
            width,
            height,
            maps,
            current,
            visible: false,
            page_keys: false,
            cfg,
            panels,
            icons,
            bg,
            bg_side: 0,
            cur_bg: None,
            pix: None,
            dib: None,
        }
    }

    fn register_global_hotkeys(&self) {
        HOOK_HWND.store(self.hwnd, Ordering::SeqCst);
        if install_keyboard_hook() {
            log_line("keyboard hook installed");
            return;
        }
        log_line("keyboard hook failed; falling back to RegisterHotKey");
        let mut failed = Vec::new();
        unsafe {
            if RegisterHotKey(self.hwnd, ID_TOGGLE, MOD_NOREPEAT, VK_HOME as u32) == 0 {
                failed.push("Home");
            }
            if RegisterHotKey(self.hwnd, ID_HIDE, MOD_NOREPEAT, VK_END as u32) == 0 {
                failed.push("End");
            }
            if RegisterHotKey(self.hwnd, ID_EXIT, MOD_CONTROL | MOD_NOREPEAT, VK_END as u32) == 0
            {
                failed.push("Ctrl+End");
            }
        }
        if !failed.is_empty() {
            log_line(&format!("hotkey registration failed: {failed:?}"));
        }
    }

    fn set_page_keys(&mut self, on: bool) {
        if on == self.page_keys {
            return;
        }
        PAGE_KEYS.store(on, Ordering::SeqCst);
        if !HOOK_ACTIVE.load(Ordering::SeqCst) {
            unsafe {
                if on {
                    let a = RegisterHotKey(self.hwnd, ID_PREV, MOD_NOREPEAT, VK_PRIOR as u32);
                    let b = RegisterHotKey(self.hwnd, ID_NEXT, MOD_NOREPEAT, VK_NEXT as u32);
                    if a == 0 || b == 0 {
                        log_line("PgUp/PgDn registration failed");
                    }
                } else {
                    UnregisterHotKey(self.hwnd, ID_PREV);
                    UnregisterHotKey(self.hwnd, ID_NEXT);
                }
            }
        }
        self.page_keys = on;
    }

    fn on_hotkey(&mut self, id: i32) {
        match id {
            ID_TOGGLE => {
                if self.visible {
                    self.hide();
                } else {
                    self.show();
                }
            }
            ID_HIDE => self.hide(),
            ID_PREV => self.switch_map(-1),
            ID_NEXT => self.switch_map(1),
            ID_EXIT => unsafe { PostQuitMessage(0) },
            _ => {}
        }
    }

    fn show(&mut self) {
        log_line("show: begin");
        if self.visible {
            if let Err(e) = self.render() {
                log_line(&format!("render failed: {e}"));
            }
            return;
        }
        if let Err(e) = self.render() {
            log_line(&format!("render failed: {e}"));
        }
        log_line("show: rendered");
        unsafe {
            ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                self.width,
                self.height,
                SWP_NOACTIVATE,
            );
            SetTimer(self.hwnd, TIMER_ID, 1000, None);
        }
        self.visible = true;
        self.set_page_keys(true);
        log_line("show: visible");
    }

    fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.set_page_keys(false);
        unsafe {
            KillTimer(self.hwnd, TIMER_ID);
            ShowWindow(self.hwnd, SW_HIDE);
        }
        self.visible = false;
        // While hidden nothing needs the GPU/GDI surfaces; release them so the
        // idle footprint stays minimal. They are cheap to recreate on show.
        self.pix = None;
        self.dib = None;
        self.cur_bg = None;
        log_line("hide: surfaces released");
    }

    fn switch_map(&mut self, delta: i32) {
        if !self.visible {
            return;
        }
        let n = self.maps.len() as i32;
        if n == 0 {
            return;
        }
        self.current = ((self.current as i32 + delta).rem_euclid(n)) as usize;
        if let Err(e) = self.render() {
            log_line(&format!("render failed: {e}"));
        }
    }

    fn on_timer(&mut self) {
        if self.visible {
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    self.width,
                    self.height,
                    SWP_NOACTIVATE,
                );
            }
        }
    }

    fn on_display_change(&mut self) {
        let w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1);
        let h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1);
        if w == self.width && h == self.height {
            return;
        }
        self.width = w;
        self.height = h;
        self.bg_side = 0;
        for slot in self.bg.iter_mut() {
            *slot = None;
        }
        self.cur_bg = None;
        self.pix = None;
        self.dib = None;
        unsafe {
            SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, w, h, SWP_NOACTIVATE);
        }
        if self.visible {
            if let Err(e) = self.render() {
                log_line(&format!("render after resize failed: {e}"));
            }
        }
    }

    /// Decode + Lanczos-resize a map once, then keep only a compressed copy.
    /// Six raw 1440x1440 RGBA backgrounds would cost ~50 MB; compressed they
    /// cost a few megabytes total.
    fn ensure_bg(&mut self, idx: usize, side: u32) -> Result<(), String> {
        if side == 0 {
            return Ok(());
        }
        if self.bg_side != side {
            for slot in self.bg.iter_mut() {
                *slot = None;
            }
            self.bg_side = side;
            self.cur_bg = None;
        }
        if self.bg[idx].is_some() {
            return Ok(());
        }

        let start = Instant::now();
        let bytes = embedded_map(&self.maps[idx].image)
            .ok_or_else(|| format!("missing map image: {}", self.maps[idx].image))?;
        let img = image::load_from_memory_with_format(bytes, ImageFormat::Jpeg)
            .map_err(|e| format!("decode {}: {e}", self.maps[idx].image))?;
        let decoded_ms = start.elapsed().as_millis();

        let t = Instant::now();
        let resized = img.resize_exact(side, side, image::imageops::FilterType::Lanczos3);
        let resized_ms = t.elapsed().as_millis();

        let t = Instant::now();
        let rgb = resized.into_rgb8();
        let mut packed = Vec::new();
        {
            let mut encoder = JpegEncoder::new_with_quality(&mut packed, BG_CACHE_QUALITY);
            encoder
                .encode(rgb.as_raw(), side, side, ExtendedColorType::Rgb8)
                .map_err(|e| format!("encode bg cache: {e}"))?;
        }
        let encode_ms = t.elapsed().as_millis();

        // Use the freshly resized pixels for the current frame instead of
        // decoding the cache we just created.
        let mut pixmap = match self.cur_bg.take() {
            Some((_, _, old)) if old.width() == side && old.height() == side => old,
            _ => Pixmap::new(side, side).ok_or("background pixmap alloc failed")?,
        };
        fill_pixmap_from_rgb(rgb.as_raw(), &mut pixmap);
        self.cur_bg = Some((idx, side, pixmap));

        log_line(&format!(
            "bg {}: decode={decoded_ms}ms resize={resized_ms}ms encode={encode_ms}ms cache={}KB",
            self.maps[idx].id,
            packed.len() / 1024
        ));
        self.bg[idx] = Some(packed);
        Ok(())
    }

    /// Expand the cached JPEG of the current map into `cur_bg`, reusing the
    /// existing pixmap allocation when possible.
    fn ensure_cur_bg(&mut self, idx: usize, side: u32) -> Result<(), String> {
        if let Some((cached_idx, cached_side, _)) = &self.cur_bg {
            if *cached_idx == idx && *cached_side == side {
                return Ok(());
            }
        }
        let start = Instant::now();
        let bytes = self.bg[idx]
            .as_ref()
            .ok_or("background cache missing")?;
        let img = image::load_from_memory_with_format(bytes, ImageFormat::Jpeg)
            .map_err(|e| format!("decode bg cache: {e}"))?;
        let rgb = img.into_rgb8();

        let mut pixmap = match self.cur_bg.take() {
            Some((_, _, old)) if old.width() == side && old.height() == side => old,
            _ => Pixmap::new(side, side).ok_or("background pixmap alloc failed")?,
        };
        fill_pixmap_from_rgb(rgb.as_raw(), &mut pixmap);
        log_line(&format!(
            "bg {} decoded from cache in {}ms",
            self.maps[idx].id,
            start.elapsed().as_millis()
        ));
        self.cur_bg = Some((idx, side, pixmap));
        Ok(())
    }

    fn render(&mut self) -> Result<(), String> {
        let render_start = Instant::now();
        let w = self.width.max(1) as u32;
        let h = self.height.max(1) as u32;
        let side = w.min(h);
        let side_f = side as f32;
        let x0 = ((w - side) / 2) as f32;
        let y0 = 0.0f32;

        let idx = self.current;
        let show_bg = self.cfg.show_background;
        if show_bg {
            self.ensure_bg(idx, side)?;
            self.ensure_cur_bg(idx, side)?;
        }

        // Reuse the previous frame buffer if the size still matches.
        let mut pix = match self.pix.take() {
            Some(p) if p.width() == w && p.height() == h => p,
            _ => Pixmap::new(w, h).ok_or("screen pixmap alloc failed")?,
        };
        pix.fill(Color::TRANSPARENT);

        if show_bg {
            let opacity = self.cfg.background_opacity.clamp(0.0, 1.0);
            let dim = self.cfg.dim.clamp(0.0, 1.0);
            if let Some((_, _, bg)) = &self.cur_bg {
                let mut paint = PixmapPaint::default();
                paint.opacity = opacity;
                pix.draw_pixmap(
                    x0 as i32,
                    y0 as i32,
                    bg.as_ref(),
                    &paint,
                    Transform::identity(),
                    None,
                );
            }
            fill_rect(
                &mut pix,
                x0,
                y0,
                side_f,
                side_f,
                rgba(0, 0, 0, (dim * 255.0) as u8),
            );
        }

        if let Some(icons) = &self.icons {
            let pad = icons.pad;
            let paint = PixmapPaint::default();
            for point in &self.maps[idx].points {
                let icon = match point.kind.as_str() {
                    "vehicle1" => &icons.vehicle1,
                    "vehicle2" => &icons.vehicle2,
                    "garage" => &icons.garage,
                    "secret" => &icons.secret,
                    _ => continue,
                };
                let px = x0 + point.u * side_f;
                let py = y0 + point.v * side_f;
                pix.draw_pixmap(
                    (px - pad).round() as i32,
                    (py - pad).round() as i32,
                    icon.as_ref(),
                    &paint,
                    Transform::identity(),
                    None,
                );
            }
        }

        stroke_rect(
            &mut pix,
            x0 + 0.5,
            y0 + 0.5,
            side_f - 1.0,
            side_f - 1.0,
            rgba(255, 255, 255, 40),
            1.0,
        );

        if let Some(panel) = self.panels.get(idx) {
            pix.draw_pixmap(
                PANEL_X as i32,
                PANEL_Y as i32,
                panel.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }

        self.upload(pix.data(), w as i32, h as i32)?;
        self.pix = Some(pix);
        log_line(&format!(
            "render: done ({}ms)",
            render_start.elapsed().as_millis()
        ));
        Ok(())
    }

    fn upload(&mut self, rgba: &[u8], w: i32, h: i32) -> Result<(), String> {
        if self
            .dib
            .as_ref()
            .map(|d| d.w != w || d.h != h)
            .unwrap_or(true)
        {
            self.dib = Some(Dib::new(w, h)?);
        }
        let dib = self.dib.as_ref().ok_or("DIB missing")?;
        let expected = (w as usize) * (h as usize) * 4;
        if rgba.len() < expected {
            return Err("pixel buffer too small".into());
        }
        unsafe {
            let dst = std::slice::from_raw_parts_mut(dib.bits as *mut u8, expected);
            for (src, out) in rgba.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                // tiny-skia is premultiplied RGBA; layered windows want premultiplied BGRA.
                out[0] = src[2];
                out[1] = src[1];
                out[2] = src[0];
                out[3] = src[3];
            }

            let screen = GetDC(ptr::null_mut());
            if screen.is_null() {
                return Err("GetDC failed".into());
            }
            let pt = POINT { x: 0, y: 0 };
            let size = SIZE { cx: w, cy: h };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let ok = UpdateLayeredWindow(
                self.hwnd,
                screen,
                &pt,
                &size,
                dib.mem_dc,
                &pt,
                0,
                &blend,
                ULW_ALPHA,
            );
            ReleaseDC(ptr::null_mut(), screen);
            if ok == 0 {
                return Err(format!(
                    "UpdateLayeredWindow failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// GDI layered-window surface
// ---------------------------------------------------------------------------

struct Dib {
    mem_dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
    w: i32,
    h: i32,
}

impl Dib {
    fn new(w: i32, h: i32) -> Result<Self, String> {
        unsafe {
            let screen = GetDC(ptr::null_mut());
            if screen.is_null() {
                return Err("GetDC failed".into());
            }
            let mem_dc = CreateCompatibleDC(screen);
            if mem_dc.is_null() {
                ReleaseDC(ptr::null_mut(), screen);
                return Err("CreateCompatibleDC failed".into());
            }
            let mut bmi: BITMAPINFO = mem::zeroed();
            bmi.bmiHeader.biSize = mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h; // top-down
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut c_void = ptr::null_mut();
            let bitmap = CreateDIBSection(
                screen,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                ptr::null_mut(),
                0,
            );
            ReleaseDC(ptr::null_mut(), screen);
            if bitmap.is_null() || bits.is_null() {
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                DeleteDC(mem_dc);
                return Err("CreateDIBSection failed".into());
            }
            let old = SelectObject(mem_dc, bitmap);
            Ok(Self {
                mem_dc,
                bitmap,
                old,
                bits,
                w,
                h,
            })
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            if !self.old.is_null() {
                SelectObject(self.mem_dc, self.old);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.mem_dc.is_null() {
                DeleteDC(self.mem_dc);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Drawing helpers
// ---------------------------------------------------------------------------

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color::from_rgba8(r, g, b, a)
}

/// Expand opaque RGB bytes into a premultiplied-RGBA pixmap. Alpha is 255, so
/// straight and premultiplied RGB are identical.
fn fill_pixmap_from_rgb(rgb: &[u8], pixmap: &mut Pixmap) {
    let dst = pixmap.data_mut();
    for (src, out) in rgb.chunks_exact(3).zip(dst.chunks_exact_mut(4)) {
        out[0] = src[0];
        out[1] = src[1];
        out[2] = src[2];
        out[3] = 255;
    }
}

fn vehicle1_color() -> Color {
    rgba(79, 195, 247, 255)
}

fn vehicle2_color() -> Color {
    rgba(197, 134, 255, 255)
}

fn secret_color() -> Color {
    rgba(255, 196, 60, 255)
}

fn garage_color() -> Color {
    rgba(126, 217, 87, 255)
}

fn outline_color() -> Color {
    rgba(8, 10, 14, 240)
}

fn fill_rect(pix: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    if let Some(rect) = Rect::from_xywh(x, y, w, h) {
        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color(color);
        pix.fill_rect(rect, &paint, Transform::identity(), None);
    }
}

fn stroke_rect(pix: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color, width: f32) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let mut pb = PathBuilder::new();
    if let Some(rect) = Rect::from_xywh(x, y, w, h) {
        pb.push_rect(rect);
        if let Some(path) = pb.finish() {
            stroke_path(pix, &path, color, width);
        }
    }
}

fn fill_circle(pix: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color) {
    if r <= 0.0 {
        return;
    }
    let mut pb = PathBuilder::new();
    pb.push_circle(cx, cy, r);
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color(color);
        pix.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn stroke_circle(pix: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color, width: f32) {
    if r <= 0.0 || width <= 0.0 {
        return;
    }
    let mut pb = PathBuilder::new();
    pb.push_circle(cx, cy, r);
    if let Some(path) = pb.finish() {
        stroke_path(pix, &path, color, width);
    }
}

fn stroke_line(
    pix: &mut Pixmap,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    color: Color,
    width: f32,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(x1, y1);
    pb.line_to(x2, y2);
    if let Some(path) = pb.finish() {
        stroke_path(pix, &path, color, width);
    }
}

fn stroke_path(pix: &mut Pixmap, path: &tiny_skia::Path, color: Color, width: f32) {
    let mut paint = Paint::default();
    paint.anti_alias = true;
    paint.set_color(color);
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    pix.stroke_path(path, &paint, &stroke, Transform::identity(), None);
}

fn draw_vehicle(pix: &mut Pixmap, cx: f32, cy: f32, r: f32, fill: Color) {
    if r <= 0.0 {
        return;
    }
    let dark = outline_color();
    fill_circle(pix, cx + 0.6, cy + 0.9, r * 1.28, rgba(0, 0, 0, 42));

    let rim_r = r * 0.82;
    stroke_circle(pix, cx, cy, rim_r, dark, r * 0.34);
    stroke_circle(pix, cx, cy, rim_r, fill, r * 0.19);

    for angle in [90.0f32, 210.0, 330.0] {
        let rad = angle.to_radians();
        let ex = cx + rad.cos() * rim_r;
        let ey = cy + rad.sin() * rim_r;
        stroke_line(pix, cx, cy, ex, ey, dark, r * 0.30);
        stroke_line(pix, cx, cy, ex, ey, fill, r * 0.15);
    }

    fill_circle(pix, cx, cy, r * 0.32, dark);
    fill_circle(pix, cx, cy, r * 0.21, fill);
}

/// Garage marker: a small house with a wide door.
fn draw_garage(pix: &mut Pixmap, cx: f32, cy: f32, r: f32, fill: Color) {
    if r <= 0.0 {
        return;
    }
    let dark = outline_color();
    fill_circle(pix, cx + 0.6, cy + 0.9, r * 1.3, rgba(0, 0, 0, 42));

    let top = cy - r * 0.28;
    let bottom = cy + r * 0.98;
    let half = r * 0.84;
    let apex = cy - r * 1.02;
    let eave = top + r * 0.04;

    // Roof: thick dark outline with a lighter core.
    stroke_line(pix, cx - half - r * 0.16, eave, cx, apex, dark, r * 0.42);
    stroke_line(pix, cx, apex, cx + half + r * 0.16, eave, dark, r * 0.42);
    stroke_line(pix, cx - half - r * 0.16, eave, cx, apex, fill, r * 0.20);
    stroke_line(pix, cx, apex, cx + half + r * 0.16, eave, fill, r * 0.20);

    // Body.
    fill_rect(pix, cx - half, top, half * 2.0, bottom - top, dark);
    fill_rect(
        pix,
        cx - half + 1.5,
        top + 1.5,
        half * 2.0 - 3.0,
        bottom - top - 3.0,
        fill,
    );

    // Garage door opening.
    let door_w = r * 0.60;
    let door_top = cy + r * 0.24;
    fill_rect(
        pix,
        cx - door_w,
        door_top,
        door_w * 2.0,
        bottom - door_top - 1.5,
        dark,
    );
}

fn draw_key(pix: &mut Pixmap, cx: f32, cy: f32, r: f32, fill: Color) {
    if r <= 0.0 {
        return;
    }
    let dark = outline_color();
    fill_circle(pix, cx + 0.5, cy + 0.8, r * 1.22, rgba(0, 0, 0, 42));

    let bow_cx = cx - r * 0.52;
    let bow_r = r * 0.47;
    let hole_r = r * 0.155;
    let shaft_x1 = bow_cx + bow_r * 0.55;
    let shaft_x2 = cx + r * 1.0;
    let shaft_top = cy - r * 0.09;
    let shaft_h = r * 0.18;

    fill_rect(
        pix,
        shaft_x1,
        shaft_top - 1.3,
        shaft_x2 - shaft_x1,
        shaft_h + 2.6,
        dark,
    );
    fill_rect(pix, shaft_x1, shaft_top, shaft_x2 - shaft_x1, shaft_h, fill);

    let tooth_w = r * 0.14;
    let tooth_h = r * 0.26;
    let tooth_top = cy + r * 0.09;
    for tx in [cx + r * 0.40, cx + r * 0.72] {
        fill_rect(
            pix,
            tx - 1.3,
            tooth_top - 1.3,
            tooth_w + 2.6,
            tooth_h + 1.3,
            dark,
        );
        fill_rect(pix, tx, tooth_top, tooth_w, tooth_h, fill);
    }

    let mut pb = PathBuilder::new();
    pb.push_circle(bow_cx, cy, bow_r);
    pb.push_circle(bow_cx, cy, hole_r);
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color(fill);
        pix.fill_path(&path, &paint, FillRule::EvenOdd, Transform::identity(), None);
        stroke_path(pix, &path, dark, (r * 0.15).max(1.2));
    }
}

/// Marker icons rasterized once at the configured scale, then stamped with
/// `draw_pixmap` instead of rebuilding vector paths for every point.
struct IconSet {
    pad: f32,
    vehicle1: Pixmap,
    vehicle2: Pixmap,
    garage: Pixmap,
    secret: Pixmap,
}

impl IconSet {
    fn new(scale: f32) -> Option<Self> {
        let radius = 13.0 * scale;
        let pad = (radius * 1.3 + 3.0).ceil();
        let size = (pad * 2.0).ceil() as u32;
        let mut vehicle1 = Pixmap::new(size, size)?;
        draw_vehicle(&mut vehicle1, pad, pad, radius, vehicle1_color());
        let mut vehicle2 = Pixmap::new(size, size)?;
        draw_vehicle(&mut vehicle2, pad, pad, radius, vehicle2_color());
        let mut garage = Pixmap::new(size, size)?;
        draw_garage(&mut garage, pad, pad, radius, garage_color());
        let mut secret = Pixmap::new(size, size)?;
        draw_key(&mut secret, pad, pad, radius, secret_color());
        Some(Self {
            pad,
            vehicle1,
            vehicle2,
            garage,
            secret,
        })
    }
}

// ---------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------

fn glyph_pixmap(bitmap: &[u8], w: usize, h: usize, color: Color) -> Option<Pixmap> {
    if w == 0 || h == 0 {
        return None;
    }
    let mut pixmap = Pixmap::new(w as u32, h as u32)?;
    let data = pixmap.data_mut();
    let ca = (color.alpha() * 255.0).round() as u32;
    let cr = (color.red() * 255.0).round() as u32;
    let cg = (color.green() * 255.0).round() as u32;
    let cb = (color.blue() * 255.0).round() as u32;
    for (i, &coverage) in bitmap.iter().enumerate().take(w * h) {
        let alpha = coverage as u32 * ca / 255;
        let idx = i * 4;
        data[idx] = (cr * alpha / 255) as u8;
        data[idx + 1] = (cg * alpha / 255) as u8;
        data[idx + 2] = (cb * alpha / 255) as u8;
        data[idx + 3] = alpha as u8;
    }
    Some(pixmap)
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    pix: &mut Pixmap,
    font: &Font,
    text: &str,
    x: f32,
    baseline: f32,
    size: f32,
    fill: Color,
    outline: Color,
    outline_px: f32,
) {
    let glyphs: Vec<(Metrics, Vec<u8>)> = text
        .chars()
        .map(|ch| font.rasterize(ch, size))
        .collect();
    let offsets: [(i32, i32); 8] = [
        (-1, 0),
        (1, 0),
        (0, -1),
        (0, 1),
        (-1, -1),
        (1, -1),
        (-1, 1),
        (1, 1),
    ];
    let paint = PixmapPaint::default();

    if outline_px > 0.0 {
        let mut pen = x;
        for (metrics, bitmap) in &glyphs {
            if metrics.width > 0 && metrics.height > 0 {
                let gx = (pen + metrics.xmin as f32).round() as i32;
                let gy = (baseline - metrics.ymin as f32 - metrics.height as f32).round() as i32;
                if let Some(glyph) =
                    glyph_pixmap(bitmap, metrics.width, metrics.height, outline)
                {
                    for (dx, dy) in offsets {
                        pix.draw_pixmap(
                            gx + dx,
                            gy + dy,
                            glyph.as_ref(),
                            &paint,
                            Transform::identity(),
                            None,
                        );
                    }
                }
            }
            pen += metrics.advance_width;
        }
    }

    let mut pen = x;
    for (metrics, bitmap) in &glyphs {
        if metrics.width > 0 && metrics.height > 0 {
            let gx = (pen + metrics.xmin as f32).round() as i32;
            let gy = (baseline - metrics.ymin as f32 - metrics.height as f32).round() as i32;
            if let Some(glyph) = glyph_pixmap(bitmap, metrics.width, metrics.height, fill) {
                pix.draw_pixmap(
                    gx,
                    gy,
                    glyph.as_ref(),
                    &paint,
                    Transform::identity(),
                    None,
                );
            }
        }
        pen += metrics.advance_width;
    }
}

/// Draw the info panel at the pixmap origin. The result is cached per map, so
/// this runs once at startup instead of on every show/switch.
fn draw_panel(
    pix: &mut Pixmap,
    font: &Font,
    map: &MapDef,
    index: usize,
    total: usize,
    scale: f32,
) {
    let x = 0.0f32;
    let y = 0.0f32;
    let w = PANEL_W;
    let h = panel_height(map.legend.len());

    fill_rect(pix, x, y, w, h, rgba(0, 0, 0, 205));
    fill_rect(pix, x, y, 4.0, h, rgba(255, 196, 60, 230));
    stroke_rect(
        pix,
        x + 0.5,
        y + 0.5,
        w - 1.0,
        h - 1.0,
        rgba(255, 255, 255, 36),
        1.0,
    );

    let tx = x + 20.0;
    draw_text(
        pix,
        font,
        &map.name_cn,
        tx,
        y + 64.0,
        40.0,
        rgba(255, 255, 255, 255),
        rgba(0, 0, 0, 235),
        1.0,
    );
    draw_text(
        pix,
        font,
        &map.name_en,
        tx,
        y + 92.0,
        17.0,
        rgba(255, 196, 60, 255),
        rgba(0, 0, 0, 220),
        1.0,
    );
    fill_rect(
        pix,
        tx,
        y + 110.0,
        w - 40.0,
        1.0,
        rgba(255, 255, 255, 55),
    );

    let mut baseline = y + 146.0;
    for item in &map.legend {
        let cy = baseline - 8.0;
        match item.kind.as_str() {
            "vehicle1" => draw_vehicle(pix, tx + 12.0, cy, 10.5 * scale, vehicle1_color()),
            "vehicle2" => draw_vehicle(pix, tx + 12.0, cy, 10.5 * scale, vehicle2_color()),
            "garage" => draw_garage(pix, tx + 12.0, cy, 10.5 * scale, garage_color()),
            "secret" => draw_key(pix, tx + 12.0, cy, 10.5 * scale, secret_color()),
            _ => {}
        }
        let label = format!("{}  {}", item.label, item.count);
        draw_text(
            pix,
            font,
            &label,
            tx + 34.0,
            baseline,
            22.0,
            rgba(236, 239, 246, 255),
            rgba(0, 0, 0, 220),
            1.0,
        );
        baseline += 34.0;
    }

    let hint = format!("PgUp / PgDn 切换 · Home 显隐   {}/{}", index + 1, total);
    draw_text(
        pix,
        font,
        &hint,
        tx,
        y + h - 14.0,
        14.0,
        rgba(178, 186, 198, 255),
        rgba(0, 0, 0, 200),
        1.0,
    );
}

fn prerender_panels(font: &Font, maps: &[MapDef], scale: f32) -> Vec<Pixmap> {
    maps.iter()
        .enumerate()
        .map(|(index, map)| {
            let mut panel = Pixmap::new(PANEL_W as u32, panel_height(map.legend.len()) as u32)
                .expect("panel pixmap allocation failed");
            draw_panel(&mut panel, font, map, index, maps.len(), scale);
            panel
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Window plumbing
// ---------------------------------------------------------------------------

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn log_line(msg: &str) {
    let path = std::env::temp_dir().join("pubg-markup.log");
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(file, "[{secs}] {msg}");
    }
}

fn show_error(msg: &str) {
    let text = wide(msg);
    let title = wide("PUBG Markup");
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn init_log() {
    let path = std::env::temp_dir().join("pubg-markup.log");
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() > 1_000_000 {
            let _ = fs::write(&path, b"");
        }
    }
}

fn hotkey_from_event(vk: u32, ctrl_down: bool, page_keys: bool) -> Option<i32> {
    match vk {
        x if x == VK_HOME as u32 => Some(ID_TOGGLE),
        x if x == VK_END as u32 => Some(if ctrl_down { ID_EXIT } else { ID_HIDE }),
        x if x == VK_PRIOR as u32 && page_keys => Some(ID_PREV),
        x if x == VK_NEXT as u32 && page_keys => Some(ID_NEXT),
        _ => None,
    }
}

fn watched_key_bit(vk: u32) -> Option<u32> {
    Some(match vk {
        x if x == VK_HOME as u32 => KEYBIT_HOME,
        x if x == VK_END as u32 => KEYBIT_END,
        x if x == VK_PRIOR as u32 => KEYBIT_PRIOR,
        x if x == VK_NEXT as u32 => KEYBIT_NEXT,
        _ => return None,
    })
}

fn ctrl_is_down() -> bool {
    unsafe { GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000 != 0 }
}

fn install_keyboard_hook() -> bool {
    unsafe {
        let hmod = GetModuleHandleW(ptr::null());
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_ll_hook), hmod, 0);
        if hook.is_null() {
            log_line(&format!(
                "SetWindowsHookExW failed: {}",
                std::io::Error::last_os_error()
            ));
            return false;
        }
        HOOK_HANDLE.store(hook, Ordering::SeqCst);
        HOOK_ACTIVE.store(true, Ordering::SeqCst);
        true
    }
}

fn uninstall_keyboard_hook() {
    let hook = HOOK_HANDLE.swap(ptr::null_mut(), Ordering::SeqCst);
    HOOK_ACTIVE.store(false, Ordering::SeqCst);
    if !hook.is_null() {
        unsafe {
            UnhookWindowsHookEx(hook);
        }
    }
}

unsafe extern "system" fn keyboard_ll_hook(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code == HC_ACTION as i32 && lparam != 0 {
        let info = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        if let Some(bit) = watched_key_bit(info.vkCode) {
            let down = wparam == WM_KEYDOWN as usize || wparam == WM_SYSKEYDOWN as usize;
            let up = wparam == WM_KEYUP as usize || wparam == WM_SYSKEYUP as usize;
            if down {
                let was_down = KEYS_DOWN.fetch_or(bit, Ordering::SeqCst) & bit != 0;
                if was_down {
                    if KEYS_GRABBED.load(Ordering::SeqCst) & bit != 0 {
                        return 1;
                    }
                } else {
                    let page_keys = PAGE_KEYS.load(Ordering::SeqCst);
                    if let Some(id) = hotkey_from_event(info.vkCode, ctrl_is_down(), page_keys) {
                        KEYS_GRABBED.fetch_or(bit, Ordering::SeqCst);
                        let hwnd = HOOK_HWND.load(Ordering::SeqCst);
                        if !hwnd.is_null() {
                            unsafe {
                                PostMessageW(hwnd, WM_HOTKEY, id as WPARAM, 0);
                            }
                        }
                        return 1;
                    }
                }
            } else if up {
                KEYS_DOWN.fetch_and(!bit, Ordering::SeqCst);
                let grabbed = KEYS_GRABBED.fetch_and(!bit, Ordering::SeqCst) & bit != 0;
                if grabbed {
                    return 1;
                }
            }
        }
    }
    unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => return HTTRANSPARENT as LRESULT,
        WM_ERASEBKGND => return 1,
        WM_HOTKEY => {
            APP.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    app.on_hotkey(wparam as i32);
                }
            });
            return 0;
        }
        WM_TIMER => {
            APP.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    app.on_timer();
                }
            });
            return 0;
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            APP.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    app.on_display_change();
                }
            });
            return 0;
        }
        WM_DESTROY => {
            uninstall_keyboard_hook();
            PostQuitMessage(0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn run() -> Result<(), String> {
    unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
            // Fallback for hosts where the per-monitor context is already fixed.
            let _ = SetProcessDPIAware();
        }
    }
    let mutex_name = wide("Local\\PubgMarkupOverlay");
    let _single_instance = unsafe { CreateMutexW(ptr::null(), 0, mutex_name.as_ptr()) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        log_line("another instance is already running; exiting");
        return Ok(());
    }

    let w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1);
    let h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1);
    log_line(&format!("starting: screen={w}x{h}"));

    let cfg = load_config();
    let maps = load_maps()?;
    let (font, font_path) = load_font()?;
    let scale = cfg.icon_scale.clamp(0.4, 3.0);
    let icons = IconSet::new(scale);
    log_line(&format!(
        "loaded {} maps, font={}, background={}",
        maps.len(),
        font_path,
        cfg.show_background
    ));

    // Text is only needed to build the six static panels. Rasterize them once,
    // then drop fontdue's glyph tables (tens of megabytes for a CJK face).
    let panels = prerender_panels(&font, &maps, scale);
    drop(font);
    log_line(&format!("panels pre-rendered ({} maps)", panels.len()));

    let class_name = wide("PubgMarkupOverlay");
    let window_title = wide("PUBG Markup Overlay");
    let hinstance = unsafe { GetModuleHandleW(ptr::null()) };
    if hinstance.is_null() {
        return Err("GetModuleHandleW failed".into());
    }

    let icon = unsafe {
        LoadImageW(
            hinstance,
            IDI_APP as *const u16,
            IMAGE_ICON,
            0,
            0,
            LR_DEFAULTSIZE | LR_SHARED,
        )
    };

    let mut wc: WNDCLASSW = unsafe { mem::zeroed() };
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = Some(wndproc);
    wc.hInstance = hinstance;
    wc.hIcon = icon;
    wc.lpszClassName = class_name.as_ptr();
    log_line("registering window class");
    if unsafe { RegisterClassW(&wc) } == 0 {
        return Err(format!(
            "RegisterClassW failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    log_line("window class registered");

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            window_title.as_ptr(),
            WS_POPUP,
            0,
            0,
            w,
            h,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        return Err(format!(
            "CreateWindowExW failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    if !icon.is_null() {
        unsafe {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, icon as LPARAM);
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, icon as LPARAM);
        }
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    log_line(&format!(
        "window created hwnd={hwnd:?} dpi={dpi} ({:.0}%)",
        dpi as f32 / 96.0 * 100.0
    ));

    let args: Vec<String> = std::env::args().collect();
    let mut current = 0usize;
    if let Some(pos) = args.iter().position(|a| a == "--map") {
        if let Some(id) = args.get(pos + 1) {
            if let Some(idx) = maps.iter().position(|m| &m.id == id) {
                current = idx;
            } else {
                log_line(&format!("unknown --map id: {id}"));
            }
        }
    }

    let app = App::new(hwnd, w, h, maps, current, cfg, panels, icons);
    app.register_global_hotkeys();
    APP.with(|cell| {
        *cell.borrow_mut() = Some(app);
    });

    if args.iter().any(|a| a == "--show") {
        log_line("auto-show requested");
        APP.with(|cell| {
            if let Some(app) = cell.borrow_mut().as_mut() {
                app.show();
            }
        });
        log_line("auto-show finished");
    }

    log_line("entering message loop");
    let mut msg: MSG = unsafe { mem::zeroed() };
    loop {
        let ret = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
        if ret <= 0 {
            break;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    uninstall_keyboard_hook();
    Ok(())
}

fn main() {
    init_log();
    std::panic::set_hook(Box::new(|info| {
        log_line(&format!("panic: {info}"));
    }));
    if let Err(e) = run() {
        log_line(&format!("fatal: {e}"));
        show_error(&format!("启动失败：\n{e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_always_toggles_even_when_ctrl_is_held() {
        assert_eq!(
            hotkey_from_event(VK_HOME as u32, false, false),
            Some(ID_TOGGLE)
        );
        assert_eq!(
            hotkey_from_event(VK_HOME as u32, true, true),
            Some(ID_TOGGLE)
        );
    }

    #[test]
    fn end_hides_unless_ctrl_is_held() {
        assert_eq!(
            hotkey_from_event(VK_END as u32, false, false),
            Some(ID_HIDE)
        );
        assert_eq!(hotkey_from_event(VK_END as u32, true, false), Some(ID_EXIT));
    }

    #[test]
    fn page_keys_only_fire_while_overlay_is_visible() {
        assert_eq!(hotkey_from_event(VK_PRIOR as u32, false, false), None);
        assert_eq!(hotkey_from_event(VK_NEXT as u32, false, true), Some(ID_NEXT));
        assert_eq!(
            hotkey_from_event(VK_PRIOR as u32, true, true),
            Some(ID_PREV)
        );
    }

    #[test]
    fn unrelated_keys_are_ignored() {
        assert_eq!(hotkey_from_event(VK_SHIFT as u32, false, true), None);
        assert_eq!(hotkey_from_event(b'W' as u32, false, true), None);
    }
}

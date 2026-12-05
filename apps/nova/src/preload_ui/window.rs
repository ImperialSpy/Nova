//! The preload's window: the neural brain of [`crate::brain`] filling up from its centre
//! outwards as the preload goes, the percentage of the whole preload, the step with its count,
//! time and activity, the three steps, and Play now and Quit (with `NVRT_PRELOAD_CONTROLS=1`,
//! the load presets and pause too). A borderless window with rounded corners that fades in, and
//! out when the preload is over; it is dragged by anywhere but its buttons.
//!
//! The brain is drawn in software into a DIB section, the buttons into the same pixels, the text
//! over them with GDI, about 30 frames a second (none while minimized). Nothing of the graphics
//! card the pipelines are built on is used. `NVRT_PRELOAD_WINDOW=0`: no window, the progress in
//! the console only.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use super::{CHOICE, ENDED, HOVER, LOAD, Ordering, PAUSED, Progress, SAVED, STEPS, clock, control, lines, progress, tr, tr_format};
use crate::brain::{self, Brain, Canvas, Moment};
use crate::preload_gate::{self, Control};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    DEFAULT_CHARSET, DIB_RGB_COLORS, DeleteDC, DeleteObject, DrawTextW, EndPaint, GdiFlush, GetTextExtentPoint32W, HBITMAP, HDC,
    HFONT, InvalidateRect, PAINTSTRUCT, SRCCOPY, ScreenToClient, SelectObject, SetBkMode, SetTextCharacterExtra, SetTextColor,
    TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, SetThreadDpiAwarenessContext};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetSystemMetrics, HTCAPTION, HTCLIENT, IDC_ARROW, IDC_HAND, IsIconic, KillTimer, LWA_ALPHA, LoadCursorW, LoadIconW, MSG,
    PostQuitMessage, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SetCursor, SetForegroundWindow, SetLayeredWindowAttributes,
    SetTimer, ShowWindow, TranslateMessage, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONUP, WM_NCHITTEST, WM_PAINT,
    WM_SETCURSOR, WM_TIMER, WNDCLASSEXW, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_MINIMIZEBOX, WS_POPUP,
};

/// The layout's size, in layout pixels (one is `View::u` screen pixels).
const BASE_W: f32 = 1120.0;
const BASE_H: f32 = 630.0;
/// With the controls the window is this much taller: the load's line and a row of buttons.
const CONTROLS_H: f32 = 64.0;
/// Where the text column starts and ends.
const COLUMN: f32 = 582.0;
const COLUMN_END: f32 = BASE_W - 52.0;
/// The load presets in percent, left to right (the last is "no limit").
const PRESETS: [usize; 4] = [10, 50, 80, 100];
/// Where each step starts in the whole preload's percentage, and how much of it it is: the time
/// each step took in a measured first preload.
const STEP_START: [f32; 3] = [0.0, 0.05, 0.47];
const STEP_SPAN: [f32; 3] = [0.05, 0.42, 0.53];
/// How long the brain's last flare is shown once the library is saved, and the fades.
const FLARE: Duration = Duration::from_millis(1700);
const FADE_IN: f32 = 0.35;
const FADE_OUT: f32 = 0.3;

const DT_CENTER: u32 = 0x1;
const DT_VCENTER: u32 = 0x4;
const DT_SINGLELINE: u32 = 0x20;
const DT_NOPREFIX: u32 = 0x800;
const DT_PATH_ELLIPSIS: u32 = 0x4000;
const DT_END_ELLIPSIS: u32 = 0x8000;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;

/// A GDI colour (0x00BBGGRR).
const fn colorref(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

const WHITE: u32 = colorref(255, 255, 255);
const SOFT: u32 = colorref(200, 204, 226);
const DIM: u32 = colorref(112, 118, 150);
const CYAN: u32 = colorref(96, 228, 255);
const PINK: u32 = colorref(255, 92, 178);
const INK: u32 = colorref(8, 10, 24);

/// 0x00RRGGBB, as the DIB holds it.
fn rgb(r: f32, g: f32, b: f32) -> u32 {
    let c = |v: f32| (v.clamp(0.0, 255.0) + 0.5) as u32;
    (c(r) << 16) | (c(g) << 8) | c(b)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// How far the whole preload is, 0 to 1, from the step it is at and its count.
fn fraction(p: &Progress, saved: bool) -> f32 {
    if saved {
        return 1.0;
    }
    if p.step == 0 || p.step > STEPS.len() {
        return 0.0;
    }
    let i = p.step - 1;
    let f = if p.total > 0 { p.done.min(p.total) as f32 / p.total as f32 } else { 0.0 };
    STEP_START[i] + STEP_SPAN[i] * f
}

/// The fonts, by use.
struct Fonts {
    eyebrow: HFONT,
    percent: HFONT,
    percent_sign: HFONT,
    title: HFONT,
    body: HFONT,
    small: HFONT,
    steps: HFONT,
    button: HFONT,
    tiny: HFONT,
}

impl Fonts {
    fn all(&self) -> [HFONT; 9] {
        [self.eyebrow, self.percent, self.percent_sign, self.title, self.body, self.small, self.steps, self.button, self.tiny]
    }
}

/// Where the buttons are, in window pixels.
#[derive(Clone, Copy)]
struct Buttons {
    play: RECT,
    quit: RECT,
    presets: [RECT; 4],
    pause: RECT,
    /// The controls are shown.
    controls: bool,
}

impl Buttons {
    /// The button at a point of the window: 1 play now, 2 quit, 3 to 6 the load presets, 7 pause
    /// or resume, 0 none.
    fn at(&self, p: POINT) -> u8 {
        let inside = |r: &RECT| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
        if inside(&self.play) {
            1
        } else if inside(&self.quit) {
            2
        } else if !self.controls {
            0
        } else if let Some(i) = self.presets.iter().position(inside) {
            3 + i as u8
        } else if inside(&self.pause) {
            7
        } else {
            0
        }
    }
}

struct View {
    w: i32,
    h: i32,
    /// One layout pixel in window pixels.
    u: f32,
    /// What the controls add to the height, in layout pixels.
    extra: f32,
    dc: HDC,
    dib: HBITMAP,
    bits: *mut u32,
    backdrop: Vec<u32>,
    brain: Brain,
    canvas: Canvas,
    /// Where the brain's canvas sits in the window.
    at: (i32, i32),
    fonts: Fonts,
    buttons: Buttons,
    opened: Instant,
    /// The percentage shown, easing towards the real one.
    shown: f32,
    /// When the library was seen to be saved: the brain flares.
    saved_at: Option<Instant>,
    /// When the window began to fade out.
    leaving: Option<Instant>,
}

thread_local! {
    static VIEW: RefCell<Option<View>> = const { RefCell::new(None) };
}

/// Shows the window and returns once it is gone: the preload ended, or a choice was made.
/// Without a window it waits for the preload's end.
pub(super) fn show() {
    let wanted = !std::env::var_os("NVRT_PRELOAD_WINDOW").is_some_and(|v| v == "0");
    // SAFETY: a window of our own class on this thread, with its message loop; every GDI object
    // is made and freed on this thread.
    let made = wanted
        && unsafe {
            // Sharp at any display scale, for this thread's window only: the title's window,
            // made later in this process, keeps the process's own setting.
            let before = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let made = open_and_run();
            if !before.is_null() {
                SetThreadDpiAwarenessContext(before);
            }
            made
        };
    if !made {
        while !ENDED.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// # Safety
/// On the thread that runs the window.
unsafe fn open_and_run() -> bool {
    // SAFETY: as the function's own.
    unsafe {
        let dpi = GetDpiForSystem().max(96) as f32 / 96.0;
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let w = (BASE_W * dpi).min(sw as f32 * 0.66).round() as i32;
        let u = w as f32 / BASE_W;
        let extra = if preload_gate::enabled() { CONTROLS_H } else { 0.0 };
        let h = ((BASE_H + extra) * u).round() as i32;
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide_z("NovaPreload");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            // The program's own icon (the first in its resources, `build.rs`).
            hIcon: LoadIconW(instance, std::ptr::without_provenance(1)),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
        let title = wide_z(&format!("Nova: {}", tr("preload.title")));
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_LAYERED,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_MINIMIZEBOX,
            ((sw - w) / 2).max(0),
            ((sh - h) / 2).max(0),
            w,
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            println!("(The preload's window could not be made: {}. It goes on here.)", std::io::Error::last_os_error());
            return false;
        }
        let Some(view) = View::new(w, h, u, extra) else {
            DestroyWindow(hwnd);
            println!("(The preload's window could not be drawn. It goes on here.)");
            return false;
        };
        VIEW.with(|v| *v.borrow_mut() = Some(view));
        // Windows 11's rounded corners (DWMWA_WINDOW_CORNER_PREFERENCE = round); refused on 10.
        let round: u32 = 2;
        DwmSetWindowAttribute(hwnd, 33, (&raw const round).cast(), 4);
        SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
        tick(hwnd);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetTimer(hwnd, 1, 33, None);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        VIEW.with(|v| {
            if let Some(view) = v.borrow_mut().take() {
                view.free();
            }
        });
        true
    }
}

fn point(lparam: LPARAM) -> POINT {
    POINT { x: (lparam & 0xFFFF) as i16 as i32, y: (lparam >> 16 & 0xFFFF) as i16 as i32 }
}

fn button_at(p: POINT) -> u8 {
    VIEW.with(|v| v.borrow().as_ref().map_or(0, |view| view.buttons.at(p)))
}

/// A load preset or the pause button was pressed.
fn pressed_control(button: u8) {
    match button {
        3..=6 => control(Control::Limit(PRESETS[button as usize - 3])),
        _ if PAUSED.load(Ordering::Relaxed) => control(Control::Go),
        _ => control(Control::Pause),
    }
}

/// Play now (1) or Quit (2): the window goes at once.
///
/// # Safety
/// On the window's thread.
unsafe fn choose(hwnd: HWND, choice: u8) {
    CHOICE.store(choice, Ordering::Relaxed);
    // SAFETY: the window's own thread; WM_DESTROY ends the message loop.
    unsafe { DestroyWindow(hwnd) };
}

unsafe extern "system" fn proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: called by the system on the window's thread with its own arguments.
    unsafe {
        match message {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                VIEW.with(|v| {
                    if let Some(view) = v.borrow().as_ref() {
                        BitBlt(dc, 0, 0, view.w, view.h, view.dc, 0, 0, SRCCOPY);
                    }
                });
                EndPaint(hwnd, &ps);
                0
            }
            WM_TIMER => {
                tick(hwnd);
                0
            }
            WM_NCHITTEST => {
                // The buttons are buttons; anywhere else drags the window.
                let hit = DefWindowProcW(hwnd, message, wparam, lparam);
                if hit != HTCLIENT as LRESULT {
                    return hit;
                }
                let mut p = point(lparam);
                ScreenToClient(hwnd, &mut p);
                if button_at(p) != 0 { HTCLIENT as LRESULT } else { HTCAPTION as LRESULT }
            }
            WM_SETCURSOR => {
                if HOVER.load(Ordering::Relaxed) != 0 {
                    SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
                    1
                } else {
                    DefWindowProcW(hwnd, message, wparam, lparam)
                }
            }
            WM_LBUTTONUP => {
                match button_at(point(lparam)) {
                    0 => {}
                    // A load preset or pause: the window stays.
                    pressed @ 3.. => pressed_control(pressed),
                    pressed => choose(hwnd, pressed),
                }
                0
            }
            WM_KEYDOWN if wparam == VK_RETURN || wparam == VK_ESCAPE => {
                choose(hwnd, 1);
                0
            }
            // Alt+F4 or the taskbar's Close: Quit.
            WM_CLOSE => {
                choose(hwnd, 2);
                0
            }
            WM_DESTROY => {
                KillTimer(hwnd, 1);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

/// A frame: drawn and shown, the button under the pointer, and the window's fading in and out.
fn tick(hwnd: HWND) {
    let now = Instant::now();
    let (ended, saved) = (ENDED.load(Ordering::Relaxed), SAVED.load(Ordering::Relaxed));
    let mut destroy = false;
    VIEW.with(|v| {
        let mut v = v.borrow_mut();
        let Some(view) = v.as_mut() else { return };
        if saved && view.saved_at.is_none() {
            view.saved_at = Some(now);
        }
        // Once the preload is over: the brain's last flare (when the library was saved), then a
        // short fade.
        if ended && view.leaving.is_none() && view.saved_at.is_none_or(|t| now - t >= FLARE) {
            view.leaving = Some(now);
        }
        // SAFETY: the window's own thread.
        let minimized = unsafe {
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            ScreenToClient(hwnd, &mut p);
            HOVER.store(view.buttons.at(p), Ordering::Relaxed);
            IsIconic(hwnd) != 0
        };
        if !minimized {
            view.render(&progress(), now);
        }
        let fade_in = ((now - view.opened).as_secs_f32() / FADE_IN).min(1.0);
        let fade_out = view.leaving.map_or(1.0, |t| 1.0 - (now - t).as_secs_f32() / FADE_OUT);
        let alpha = (fade_in.min(fade_out).clamp(0.0, 1.0) * 255.0) as u8;
        // SAFETY: the window's own thread.
        unsafe {
            SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        destroy = fade_out <= 0.0;
    });
    if destroy {
        // SAFETY: the window's own thread; WM_DESTROY ends the message loop.
        unsafe { DestroyWindow(hwnd) };
    }
}

impl View {
    /// # Safety
    /// On the window's thread.
    unsafe fn new(w: i32, h: i32, u: f32, extra: f32) -> Option<View> {
        // SAFETY: GDI objects made here are freed in `free`.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits = std::ptr::null_mut();
            let dib = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if dib.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            SelectObject(dc, dib);
            SetBkMode(dc, TRANSPARENT as i32);
            let face = wide_z(if nvrt_core::i18n::chinese() { "Microsoft YaHei UI" } else { "Segoe UI" });
            let font = |px: f32, weight: i32| {
                CreateFontW(
                    -(px * u).round() as i32,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    u32::from(DEFAULT_CHARSET),
                    0,
                    0,
                    u32::from(CLEARTYPE_QUALITY),
                    0,
                    face.as_ptr(),
                )
            };
            let fonts = Fonts {
                eyebrow: font(13.0, 600),
                percent: font(112.0, 200),
                percent_sign: font(40.0, 300),
                title: font(27.0, 600),
                body: font(15.5, 400),
                small: font(13.0, 400),
                steps: font(13.0, 600),
                button: font(15.0, 600),
                tiny: font(11.5, 400),
            };
            // The brain on the left, in a square of most of the height.
            let side = (BASE_H * 0.88 * u) as usize;
            let canvas = Canvas::new(side, side);
            let centre = (w as f32 * 0.27, h as f32 * 0.5);
            let at = ((centre.0 - canvas.w as f32 / 2.0) as i32, (centre.1 - canvas.h as f32 / 2.0) as i32);
            let backdrop = backdrop(w, h, centre, side as f32);
            let r = |l: f32, t: f32, r: f32, b: f32| RECT {
                left: (l * u).round() as i32,
                top: (t * u).round() as i32,
                right: (r * u).round() as i32,
                bottom: (b * u).round() as i32,
            };
            let row = 528.0 + extra;
            let buttons = Buttons {
                play: r(COLUMN, row, COLUMN + 190.0, row + 42.0),
                quit: r(COLUMN + 204.0, row, COLUMN + 324.0, row + 42.0),
                presets: std::array::from_fn(|i| {
                    let left = COLUMN + 66.0 * i as f32;
                    r(left, 544.0, left + 58.0, 572.0)
                }),
                pause: r(COLUMN_END - 120.0, 544.0, COLUMN_END, 572.0),
                controls: extra > 0.0,
            };
            Some(View {
                w,
                h,
                u,
                extra,
                dc,
                dib,
                bits: bits.cast(),
                backdrop,
                brain: brain::build(),
                canvas,
                at,
                fonts,
                buttons,
                opened: Instant::now(),
                shown: 0.0,
                saved_at: None,
                leaving: None,
            })
        }
    }

    fn free(self) {
        // SAFETY: the objects `new` made, freed once.
        unsafe {
            for font in self.fonts.all() {
                DeleteObject(font);
            }
            DeleteDC(self.dc);
            DeleteObject(self.dib);
        }
    }

    /// A rectangle in window pixels from one in layout pixels.
    fn rect(&self, l: f32, t: f32, r: f32, b: f32) -> RECT {
        let u = self.u;
        RECT { left: (l * u).round() as i32, top: (t * u).round() as i32, right: (r * u).round() as i32, bottom: (b * u).round() as i32 }
    }

    fn render(&mut self, p: &Progress, now: Instant) {
        let t = (now - self.opened).as_secs_f32();
        let target = fraction(p, self.saved_at.is_some());
        // Ease towards the real progress, never back.
        self.shown = (self.shown + (target - self.shown) * 0.08).max(self.shown).min(1.0);
        if target >= 1.0 && self.shown > 0.995 {
            self.shown = 1.0;
        }
        let done = self.saved_at.map_or(0.0, |at| ((now - at).as_secs_f32() / 1.2).min(1.0));
        brain::draw(&self.brain, &mut self.canvas, &Moment { t, fill: self.shown, done });

        let (w, h) = (self.w as usize, self.h as usize);
        // SAFETY: the DIB is w x h pixels; GDI has finished with it (GdiFlush).
        let px = unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, w * h)
        };
        px.copy_from_slice(&self.backdrop);
        // The brain's light over the backdrop (screen blend), with its glow.
        let c = &self.canvas;
        for cy in 0..c.h {
            let y = self.at.1 + cy as i32;
            if y < 0 || y >= self.h {
                continue;
            }
            for cx in 0..c.w {
                let x = self.at.0 + cx as i32;
                if x < 0 || x >= self.w {
                    continue;
                }
                let l = c.light[cy * c.w + cx];
                let g = c.glow_at(cx, cy);
                let i = y as usize * w + x as usize;
                let b = px[i];
                let (br, bg, bb) = ((b >> 16 & 255) as f32, (b >> 8 & 255) as f32, (b & 255) as f32);
                let m = |v: f32| 1.0 - (-(v * 1.15)).exp();
                let (lr, lg, lb) = (m(l[0] + g[0] * 1.6), m(l[1] + g[1] * 1.6), m(l[2] + g[2] * 1.6));
                px[i] = rgb(br + (255.0 - br) * lr, bg + (255.0 - bg) * lg, bb + (255.0 - bb) * lb);
            }
        }
        // The whole preload as a thin line along the bottom edge, cyan to pink.
        let bar_h = (3.0 * self.u).ceil().max(2.0) as usize;
        let filled = (w as f32 * self.shown) as usize;
        for y in h - bar_h..h {
            for x in 0..w {
                let k = x as f32 / w as f32;
                px[y * w + x] = if x < filled { gradient(k) } else { rgb(26.0, 28.0, 46.0) };
            }
        }
        self.draw_buttons(px);
        self.text(p, now, t);
    }

    /// The buttons' shapes, into the pixels (their labels are text).
    fn draw_buttons(&self, px: &mut [u32]) {
        let hover = HOVER.load(Ordering::Relaxed);
        let (w, u) = (self.w as usize, self.u);
        let radius = 21.0 * u;
        let line = 1.5 * u.max(1.0);
        let hot = |on: bool| if on { 0.22 } else { 0.0 };
        let b = &self.buttons;
        pill(px, w, &b.play, radius, None, |_| lighter(rgb(255.0, 92.0, 178.0), hot(hover == 1)), 1.0);
        if hover == 2 {
            pill(px, w, &b.quit, radius, None, |_| rgb(255.0, 255.0, 255.0), 0.08);
        }
        pill(px, w, &b.quit, radius, Some(line), |_| rgb(112.0, 118.0, 150.0), 1.0);
        if b.controls {
            let (load, paused) = (LOAD.load(Ordering::Relaxed), PAUSED.load(Ordering::Relaxed));
            let small = 14.0 * u;
            for (i, r) in b.presets.iter().enumerate() {
                self.control_shape(px, r, small, load == PRESETS[i], hover as usize == 3 + i);
            }
            self.control_shape(px, &b.pause, small, paused, hover == 7);
        }
    }

    fn control_shape(&self, px: &mut [u32], r: &RECT, radius: f32, on: bool, hot: bool) {
        let w = self.w as usize;
        if on {
            pill(px, w, r, radius, None, |_| lighter(rgb(96.0, 228.0, 255.0), if hot { 0.22 } else { 0.0 }), 1.0);
        } else {
            if hot {
                pill(px, w, r, radius, None, |_| rgb(255.0, 255.0, 255.0), 0.08);
            }
            pill(px, w, r, radius, Some(1.5 * self.u.max(1.0)), |_| rgb(112.0, 118.0, 150.0), 1.0);
        }
    }

    fn text(&self, p: &Progress, now: Instant, t: f32) {
        let x0 = COLUMN;
        let end = COLUMN_END;
        let over = self.saved_at.is_some();
        let single = DT_SINGLELINE | DT_NOPREFIX;
        let (_, count, activity) = lines(p, now);

        // NOVA · what this is.
        let eyebrow_at = self.rect(x0, 74.0, end, 94.0);
        self.put(self.fonts.eyebrow, "NOVA", eyebrow_at, CYAN, 3, single);
        let nova_w = self.width(self.fonts.eyebrow, "NOVA", 3);
        let what = format!("   \u{00B7}   {}", tr("preload.title").to_uppercase());
        let rest = RECT { left: eyebrow_at.left + nova_w, ..eyebrow_at };
        self.put(self.fonts.eyebrow, &what, rest, if over { CYAN } else { PINK }, 3, single | DT_END_ELLIPSIS);

        // The percentage of the whole preload, big, with a small sign.
        let percent = format!("{}", (self.shown * 100.0).floor() as u32);
        let at = self.rect(x0 - 6.0, 84.0, end, 240.0);
        self.put(self.fonts.percent, &percent, at, WHITE, 0, single);
        let pw = self.width(self.fonts.percent, &percent, 0);
        let sign = RECT { left: at.left + pw + (6.0 * self.u) as i32, top: self.rect(0.0, 152.0, 0.0, 0.0).top, ..at };
        self.put(self.fonts.percent_sign, "%", sign, SOFT, 0, single);

        // The step, its count, its time, and what it is doing.
        let title = if over {
            tr("preload.ready").to_owned()
        } else if p.step == 0 {
            tr("preload.progress.starting").to_owned()
        } else {
            tr(STEPS[p.step - 1]).to_owned()
        };
        self.put(self.fonts.title, &title, self.rect(x0, 236.0, end, 274.0), WHITE, 0, single | DT_END_ELLIPSIS);
        self.put(self.fonts.body, &count, self.rect(x0, 280.0, end, 302.0), SOFT, 0, single | DT_END_ELLIPSIS);
        let mut time = Vec::new();
        if let Some(began) = p.step_since.filter(|_| !over) {
            time.push(tr_format("preload.progress.step_time", &[&"", &clock(now.duration_since(began).as_secs())]).trim().to_owned());
        }
        let resume = super::RESUME.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !resume.is_empty() {
            time.push(resume);
        }
        let time = time.join("   \u{00B7}   ");
        self.put(self.fonts.body, &time, self.rect(x0, 304.0, end, 326.0), DIM, 0, single | DT_END_ELLIPSIS);
        if !over {
            self.put(self.fonts.small, &activity, self.rect(x0, 330.0, end, 350.0), DIM, 0, single | DT_END_ELLIPSIS);
        }

        // The three steps: done ones pink, this one pulsing white, the rest dim.
        for (i, key) in STEPS.iter().enumerate() {
            let n = i + 1;
            let y = 372.0 + 28.0 * i as f32;
            let (mark, color) = if over || n < p.step {
                ("\u{25CF}", PINK)
            } else if n == p.step {
                let k = 0.6 + 0.4 * (t * 4.0).sin().abs();
                let v = (150.0 + 105.0 * k) as u8;
                ("\u{25CF}", colorref(v, v, v))
            } else {
                ("\u{25CB}", DIM)
            };
            self.put(self.fonts.steps, mark, self.rect(x0, y, x0 + 24.0, y + 20.0), color, 0, single);
            let name = format!("{n:02}   {}", tr(key).to_uppercase());
            self.put(self.fonts.steps, &name, self.rect(x0 + 26.0, y, end, y + 20.0), color, 2, single | DT_END_ELLIPSIS);
        }

        // What Play now keeps.
        let hint = super::play_hint(p, crate::warm::save_every_from(std::env::var("NVRT_PRELOAD_SAVE_EVERY").ok().as_deref()).is_some());
        self.put(self.fonts.small, tr("preload.description"), self.rect(x0, 466.0, end, 486.0), DIM, 0, single | DT_END_ELLIPSIS);
        self.put(self.fonts.small, tr(hint), self.rect(x0, 486.0, end, 506.0), DIM, 0, single | DT_END_ELLIPSIS);

        let b = &self.buttons;
        if b.controls {
            let (load, paused) = (LOAD.load(Ordering::Relaxed), PAUSED.load(Ordering::Relaxed));
            let now = if paused {
                tr_format("preload.load_paused", &[&load])
            } else if load >= 100 {
                tr("preload.load_max").to_string()
            } else {
                tr_format("preload.load_now", &[&load])
            };
            self.put(self.fonts.small, &now, self.rect(x0, 518.0, end, 538.0), SOFT, 0, single | DT_END_ELLIPSIS);
            for (r, preset) in b.presets.iter().zip(PRESETS) {
                let label = if preset >= 100 { tr("preload.load_max_button").to_string() } else { format!("{preset} %") };
                let on = load == preset;
                self.put(self.fonts.small, &label, *r, if on { INK } else { SOFT }, 0, single | DT_CENTER | DT_VCENTER);
            }
            let label = tr(if paused { "preload.resume_button" } else { "preload.pause" });
            self.put(self.fonts.small, label, b.pause, if paused { INK } else { SOFT }, 0, single | DT_CENTER | DT_VCENTER);
        }
        self.label(tr("preload.play_now"), b.play, INK);
        self.label(tr("preload.quit"), b.quit, SOFT);

        // The log, for a report.
        let log = super::LOG_PATH.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !log.is_empty() {
            let y = 590.0 + self.extra;
            let shown = tr_format("preload.log", &[&log]);
            self.put(self.fonts.tiny, &shown, self.rect(x0, y, end, y + 18.0), DIM, 0, single | DT_PATH_ELLIPSIS);
        }
    }

    /// A button's label, centred, without the shadow.
    fn label(&self, s: &str, r: RECT, color: u32) {
        let text = wide(s);
        let mut at = r;
        // SAFETY: the memory DC of this view, on its thread.
        unsafe {
            SelectObject(self.dc, self.fonts.button);
            SetTextCharacterExtra(self.dc, 0);
            SetTextColor(self.dc, color);
            DrawTextW(self.dc, text.as_ptr(), text.len() as i32, &mut at, DT_SINGLELINE | DT_NOPREFIX | DT_CENTER | DT_VCENTER);
        }
    }

    /// Text in `r`, with a soft shadow; `spacing`: extra layout pixels between letters.
    fn put(&self, font: HFONT, s: &str, r: RECT, color: u32, spacing: i32, format: u32) {
        if s.is_empty() {
            return;
        }
        let text = wide(s);
        let extra = (spacing as f32 * self.u).round() as i32;
        let shadow = self.u.max(1.0).round() as i32;
        // SAFETY: the memory DC of this view, on its thread.
        unsafe {
            SelectObject(self.dc, font);
            SetTextCharacterExtra(self.dc, extra);
            if color != INK {
                let mut under = RECT { left: r.left + shadow, top: r.top + shadow, right: r.right + shadow, bottom: r.bottom + shadow };
                SetTextColor(self.dc, colorref(4, 4, 12));
                DrawTextW(self.dc, text.as_ptr(), text.len() as i32, &mut under, format);
            }
            let mut at = r;
            SetTextColor(self.dc, color);
            DrawTextW(self.dc, text.as_ptr(), text.len() as i32, &mut at, format);
        }
    }

    fn width(&self, font: HFONT, s: &str, spacing: i32) -> i32 {
        let text = wide(s);
        let mut size = SIZE { cx: 0, cy: 0 };
        // SAFETY: the memory DC of this view, on its thread.
        unsafe {
            SelectObject(self.dc, font);
            SetTextCharacterExtra(self.dc, (spacing as f32 * self.u).round() as i32);
            GetTextExtentPoint32W(self.dc, text.as_ptr(), text.len() as i32, &mut size);
        }
        size.cx
    }
}

/// Cyan to pink across `k` from 0 to 1, as the DIB holds it.
fn gradient(k: f32) -> u32 {
    rgb(56.0 + 199.0 * k, 235.0 - 143.0 * k, 255.0 - 72.0 * k)
}

/// `c` moved `by` (0 to 1) towards white.
fn lighter(c: u32, by: f32) -> u32 {
    let ch = |s: u32| (c >> s & 255) as f32;
    let up = |v: f32| v + (255.0 - v) * by;
    rgb(up(ch(16)), up(ch(8)), up(ch(0)))
}

/// A rounded rectangle blended into the pixels, smooth at its edge: filled, or with `outline` its
/// line's width. `colour` is given how far across it a pixel is (0 to 1).
fn pill(px: &mut [u32], w: usize, r: &RECT, radius: f32, outline: Option<f32>, colour: impl Fn(f32) -> u32, alpha: f32) {
    let h = px.len() / w;
    let (left, top) = (r.left.max(0) as usize, r.top.max(0) as usize);
    let (right, bottom) = ((r.right.max(0) as usize).min(w), (r.bottom.max(0) as usize).min(h));
    let (cx, cy) = ((r.left + r.right) as f32 * 0.5, (r.top + r.bottom) as f32 * 0.5);
    let (hw, hh) = ((r.right - r.left) as f32 * 0.5, (r.bottom - r.top) as f32 * 0.5);
    let radius = radius.min(hw).min(hh);
    let span = (r.right - r.left).max(1) as f32;
    for y in top..bottom {
        for x in left..right {
            // The signed distance to the rounded edge: below 0 inside.
            let qx = (x as f32 + 0.5 - cx).abs() - (hw - radius);
            let qy = (y as f32 + 0.5 - cy).abs() - (hh - radius);
            let d = (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - radius;
            let mut cover = (0.5 - d).clamp(0.0, 1.0);
            if let Some(line) = outline {
                cover *= (d + line + 0.5).clamp(0.0, 1.0);
            }
            let a = cover * alpha;
            if a <= 0.0 {
                continue;
            }
            let c = colour((x as f32 - r.left as f32) / span);
            let b = px[y * w + x];
            let mix = |s: u32| (b >> s & 255) as f32 * (1.0 - a) + (c >> s & 255) as f32 * a;
            px[y * w + x] = rgb(mix(16), mix(8), mix(0));
        }
    }
}

/// The window's still background: deep blue going to violet, a soft glow behind the brain, a
/// vignette, and faint dust.
fn backdrop(w: i32, h: i32, centre: (f32, f32), side: f32) -> Vec<u32> {
    let (w, h) = (w as usize, h as usize);
    let mut px = vec![0u32; w * h];
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut dust = vec![0.0f32; w * h];
    for _ in 0..(w * h / 2600) {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let i = (seed % (w * h) as u64) as usize;
        dust[i] = 4.0 + (seed >> 50) as f32 / (1u64 << 14) as f32 * 22.0;
    }
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
            let k = (fx * 0.6 + fy * 0.4).clamp(0.0, 1.0);
            let (mut r, mut g, mut b) = (7.0 + 13.0 * k, 9.0 + 2.0 * k, 22.0 + 14.0 * k);
            let d = (((x as f32 - centre.0) / side).powi(2) + ((y as f32 - centre.1) / side).powi(2)).sqrt();
            let glow = (1.0 - d / 0.62).max(0.0).powi(2);
            r += 30.0 * glow;
            g += 12.0 * glow;
            b += 52.0 * glow;
            let vx = fx - 0.5;
            let vy = fy - 0.5;
            let vignette = 1.0 - 0.55 * (vx * vx + vy * vy).min(0.5);
            let s = dust[y * w + x];
            px[y * w + x] = rgb(r * vignette + s * 0.8, g * vignette + s * 0.85, b * vignette + s);
        }
    }
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_percentage_goes_through_the_steps_and_ends_at_the_save() {
        let at = |step, done, total| fraction(&Progress { step, done, total, ..Progress::NEW }, false);
        assert_eq!(at(0, 0, 0), 0.0);
        assert_eq!(at(1, 0, 0), 0.0);
        assert!((at(1, 50, 100) - 0.025).abs() < 1e-6);
        assert!((at(2, 0, 100) - 0.05).abs() < 1e-6);
        assert!((at(3, 100, 100) - 1.0).abs() < 1e-6);
        // A count past its total does not go past the step.
        assert!((at(2, 150, 100) - 0.47).abs() < 1e-6);
        assert_eq!(fraction(&Progress { step: 3, done: 1, total: 100, ..Progress::NEW }, true), 1.0);
    }

    #[test]
    fn the_buttons_are_found_where_they_are_drawn() {
        let r = |l, t, rr, b| RECT { left: l, top: t, right: rr, bottom: b };
        let mut b = Buttons {
            play: r(0, 0, 10, 10),
            quit: r(20, 0, 30, 10),
            presets: [r(0, 20, 5, 25), r(6, 20, 10, 25), r(11, 20, 15, 25), r(16, 20, 20, 25)],
            pause: r(30, 20, 40, 25),
            controls: false,
        };
        assert_eq!(b.at(POINT { x: 5, y: 5 }), 1);
        assert_eq!(b.at(POINT { x: 25, y: 5 }), 2);
        assert_eq!(b.at(POINT { x: 15, y: 5 }), 0);
        assert_eq!(b.at(POINT { x: 7, y: 22 }), 0);
        b.controls = true;
        assert_eq!(b.at(POINT { x: 7, y: 22 }), 4);
        assert_eq!(b.at(POINT { x: 35, y: 22 }), 7);
    }
}

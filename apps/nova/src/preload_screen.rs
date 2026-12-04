//! `nova preload`'s window: the neural brain of [`crate::brain`] filling up from its centre
//! outwards as the preload goes, the percentage of the whole, the step it is at and how far into
//! it, and a Skip that ends the preload (what it did is kept) so the game starts at once. Every
//! launcher's preload shows it: `nova play`'s first start and F1's PRELOAD SHADERS,
//! `play-foxhound.ps1` (Play-Nova.cmd) and `play-nvidia.ps1`. `NVRT_PRELOAD_WINDOW=0`: the
//! console alone, as before.
//!
//! A window of plain GDI on a thread of its own: the brain is drawn in software (`brain`) into a
//! DIB section, the text over it with GDI, at about 30 frames a second. Nothing here holds the
//! preload up: when the window cannot be made, the preload goes on in the console.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BeginPaint, BitBlt, CLEARTYPE_QUALITY, CreateCompatibleDC, CreateDIBSection,
    CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint, GdiFlush, GetTextExtentPoint32W,
    HBITMAP, HDC, HFONT, InvalidateRect, PAINTSTRUCT, SRCCOPY, ScreenToClient, SelectObject, SetBkMode,
    SetTextCharacterExtra, SetTextColor, TRANSPARENT, TextOutW,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, SetProcessDpiAwarenessContext};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetSystemMetrics, HTCAPTION, HTCLIENT, IDC_ARROW, IDC_HAND, IDYES, LWA_ALPHA, LoadCursorW, MB_ICONQUESTION, MB_YESNO,
    MSG, MessageBoxW, PostQuitMessage, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SetCursor, SetForegroundWindow,
    SetLayeredWindowAttributes, SetTimer, ShowWindow, TranslateMessage, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONUP, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_TIMER, WNDCLASSEXW, WS_EX_APPWINDOW, WS_EX_LAYERED,
    WS_MINIMIZEBOX, WS_POPUP,
};

use crate::brain::{self, Brain, Canvas, Moment};
use crate::progress::{self, Snapshot};

/// The exit code of a preload ended by Skip: the launchers start the game after it.
pub const SKIPPED: i32 = 3;

/// The main thread asks the window to go (after its last moments, when the preload is done).
static CLOSE: AtomicBool = AtomicBool::new(false);
/// A Skip is being asked about (one question at a time).
static ASKING: AtomicBool = AtomicBool::new(false);
/// The job this process and the pipeline processes it starts are in: Skip ends them together.
static JOB: AtomicIsize = AtomicIsize::new(0);

/// The open window; [`Screen::close`] when the preload is over.
pub struct Screen {
    thread: JoinHandle<()>,
}

impl Screen {
    /// The preload is over (`progress::finish` said how): the window shows it for a moment and
    /// goes.
    pub fn close(self) {
        CLOSE.store(true, Ordering::Release);
        let _ = self.thread.join();
    }
}

/// Opens the window, unless `NVRT_PRELOAD_WINDOW=0` or there is no desktop to open it on.
pub fn open() -> Option<Screen> {
    if std::env::var_os("NVRT_PRELOAD_WINDOW").is_some_and(|v| v == "0") {
        return None;
    }
    join_job();
    let (made, opened) = mpsc::channel();
    let thread = std::thread::Builder::new().name("preload window".into()).spawn(move || run(made)).ok()?;
    match opened.recv_timeout(Duration::from_secs(5)) {
        Ok(true) => Some(Screen { thread }),
        _ => {
            println!("No preload window here; the preload's progress is below.");
            None
        }
    }
}

/// Puts this process in a job that ends with it: the pipeline processes `warm` starts are in it
/// too, so Skip (and a preload that ends any other way) leaves none of them running.
fn join_job() {
    // SAFETY: plain Win32 calls on a handle this function owns until it is stored.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if set != 0 && AssignProcessToJobObject(job, GetCurrentProcess()) != 0 {
            JOB.store(job as isize, Ordering::Release);
        } else {
            windows_sys::Win32::Foundation::CloseHandle(job);
        }
    }
}

/// Skip: asked once more, then the preload ends with [`SKIPPED`] (the processes it started with
/// it). Not once the preload is over.
fn skip(hwnd: HWND) {
    if progress::snapshot().step >= progress::DONE || ASKING.swap(true, Ordering::AcqRel) {
        return;
    }
    let text = wide_z("Stop the preload and start the game now?\n\nWhat is done so far is kept: the next preload goes on from there.");
    let caption = wide_z("Nova");
    // SAFETY: a modal question on the window's own thread.
    let yes = unsafe { MessageBoxW(hwnd, text.as_ptr(), caption.as_ptr(), MB_YESNO | MB_ICONQUESTION) } == IDYES;
    ASKING.store(false, Ordering::Release);
    if !yes || progress::snapshot().step >= progress::DONE {
        return;
    }
    println!("Preload skipped: what it did is kept, and the next preload goes on from there.");
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let job = JOB.load(Ordering::Acquire);
    if job != 0 {
        // SAFETY: the job made in `join_job`; this process is in it, so this does not return.
        unsafe { TerminateJobObject(job as HANDLE, SKIPPED as u32) };
    }
    std::process::exit(SKIPPED);
}

/// `nova preload-screen`: the window over a made-up preload of `seconds`, to look at it.
pub fn demo(seconds: u64) {
    let Some(screen) = open() else { return };
    let total = Duration::from_secs(seconds.max(6));
    let began = Instant::now();
    // The counts and the time each step took in a measured first preload (`progress::WEIGHTS`).
    let (shaders, pipelines, stored) = (25_789, 3_905, 9_694);
    let (first, second) = (0.05, 0.47);
    let mut step = 0;
    while began.elapsed() < total {
        let f = began.elapsed().as_secs_f64() / total.as_secs_f64();
        let now = if f < first { 1 } else if f < second { 2 } else { 3 };
        if now != step {
            step = now;
            progress::step(step, match step {
                1 => None,
                2 => Some(pipelines),
                _ => Some(stored),
            });
        }
        match step {
            1 => {
                let p = f / first;
                progress::part(p);
                progress::count((p * shaders as f64) as usize);
            }
            2 => progress::count(((f - first) / (second - first) * pipelines as f64) as usize),
            _ => progress::count(((f - second) / (1.0 - second) * stored as f64) as usize),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    progress::finish(true);
    screen.close();
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// 0x00RRGGBB, as the DIB holds it.
fn rgb(r: f32, g: f32, b: f32) -> u32 {
    let c = |v: f32| (v.clamp(0.0, 255.0) + 0.5) as u32;
    (c(r) << 16) | (c(g) << 8) | c(b)
}

/// A GDI colour (0x00BBGGRR).
const fn colorref(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

const WHITE: u32 = colorref(255, 255, 255);
const SOFT: u32 = colorref(200, 204, 226);
const DIM: u32 = colorref(112, 118, 150);
const CYAN: u32 = colorref(96, 228, 255);
const PINK: u32 = colorref(255, 92, 178);
const ORANGE: u32 = colorref(255, 170, 80);

/// The fonts, by use.
struct Fonts {
    eyebrow: HFONT,
    percent: HFONT,
    percent_sign: HFONT,
    title: HFONT,
    stats: HFONT,
    steps: HFONT,
    skip: HFONT,
}

struct View {
    hwnd: HWND,
    w: i32,
    h: i32,
    /// One layout pixel (the window is 1120 of them wide).
    u: f32,
    dc: HDC,
    dib: HBITMAP,
    bits: *mut u32,
    backdrop: Vec<u32>,
    brain: Brain,
    canvas: Canvas,
    /// Where the brain's canvas sits in the window.
    at: (i32, i32),
    fonts: Fonts,
    opened: Instant,
    /// The percentage shown, easing towards the real one.
    shown: f32,
    /// When the preload was seen to be over.
    over_at: Option<Instant>,
    /// When the window began to fade out.
    leaving: Option<Instant>,
    skip_rect: Option<RECT>,
    hover: bool,
}

thread_local! {
    static VIEW: RefCell<Option<View>> = const { RefCell::new(None) };
}

fn run(made: mpsc::Sender<bool>) {
    // SAFETY: the window's whole life is on this thread; every handle is made and freed here.
    unsafe {
        // Sharp at any display scale (this process has no other window).
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let dpi = GetDpiForSystem().max(96) as f32 / 96.0;
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let w = ((1120.0 * dpi).min(sw as f32 * 0.66)).round() as i32;
        let h = (w as f32 * 9.0 / 16.0).round() as i32;
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide_z("NovaPreloadWindow");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
        let title = wide_z("Nova: preloading shaders");
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_LAYERED,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_MINIMIZEBOX,
            (sw - w) / 2,
            (sh - h) / 2,
            w,
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            let _ = made.send(false);
            return;
        }
        let Some(view) = View::new(hwnd, w, h) else {
            DestroyWindow(hwnd);
            let _ = made.send(false);
            return;
        };
        VIEW.with(|v| *v.borrow_mut() = Some(view));
        // Windows 11's rounded corners (DWMWA_WINDOW_CORNER_PREFERENCE = round); refused on 10.
        let round: u32 = 2;
        DwmSetWindowAttribute(hwnd, 33, (&raw const round).cast(), 4);
        SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
        tick(hwnd);
        ShowWindow(hwnd, SW_SHOW);
        // In front when it opens, not after: a long preload leaves the PC free for other things.
        SetForegroundWindow(hwnd);
        SetTimer(hwnd, 1, 33, None);
        let _ = made.send(true);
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
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: called by the system on the window's thread with its own arguments.
    unsafe {
        match msg {
            WM_TIMER => {
                tick(hwnd);
                0
            }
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
            WM_ERASEBKGND => 1,
            WM_NCHITTEST => {
                // Skip is a button; anywhere else drags the window.
                let hit = DefWindowProcW(hwnd, msg, wparam, lparam);
                if hit != HTCLIENT as LRESULT {
                    return hit;
                }
                let mut p = POINT { x: (lparam & 0xffff) as i16 as i32, y: ((lparam >> 16) & 0xffff) as i16 as i32 };
                ScreenToClient(hwnd, &mut p);
                if over_skip(p) { HTCLIENT as LRESULT } else { HTCAPTION as LRESULT }
            }
            WM_SETCURSOR => {
                if VIEW.with(|v| v.borrow().as_ref().is_some_and(|view| view.hover)) {
                    SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
                    1
                } else {
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
            }
            WM_LBUTTONUP => {
                let p = POINT { x: (lparam & 0xffff) as i16 as i32, y: ((lparam >> 16) & 0xffff) as i16 as i32 };
                if over_skip(p) {
                    skip(hwnd);
                }
                0
            }
            WM_KEYDOWN if wparam == 0x1B => {
                skip(hwnd);
                0
            }
            // Alt+F4 or the taskbar's Close: the same question as Skip.
            WM_CLOSE => {
                skip(hwnd);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn over_skip(p: POINT) -> bool {
    VIEW.with(|v| {
        v.borrow()
            .as_ref()
            .and_then(|view| view.skip_rect)
            .is_some_and(|r| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom)
    })
}

/// A frame: drawn, shown, and the window's fading in and out.
fn tick(hwnd: HWND) {
    let mut destroy = false;
    VIEW.with(|v| {
        let mut v = v.borrow_mut();
        let Some(view) = v.as_mut() else { return };
        let now = Instant::now();
        let snap = progress::snapshot();
        let over = snap.step >= progress::DONE;
        if over && view.over_at.is_none() {
            view.over_at = Some(now);
        }
        // Once over and asked to go: the brain's last flare (when done), then a short fade.
        if view.leaving.is_none() && CLOSE.load(Ordering::Acquire) {
            let shown_long_enough = match (snap.step, view.over_at) {
                (progress::DONE, Some(t)) => now - t >= Duration::from_millis(1700),
                _ => true,
            };
            if shown_long_enough {
                view.leaving = Some(now);
            }
        }
        // SAFETY: the window's own thread.
        unsafe {
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            ScreenToClient(hwnd, &mut p);
            view.hover = view.skip_rect.is_some_and(|r| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom);
        }
        view.render(&snap, now);
        let fade_in = ((now - view.opened).as_secs_f32() / 0.35).min(1.0);
        let fade_out = view.leaving.map_or(1.0, |t| 1.0 - (now - t).as_secs_f32() / 0.3);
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
    unsafe fn new(hwnd: HWND, w: i32, h: i32) -> Option<View> {
        // SAFETY: GDI objects made here are freed in `free`.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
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
            let u = w as f32 / 1120.0;
            let font = |px: f32, weight: i32, face: &str| {
                let face = wide_z(face);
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
                eyebrow: font(13.0, 600, "Segoe UI"),
                percent: font(112.0, 200, "Segoe UI"),
                percent_sign: font(40.0, 300, "Segoe UI"),
                title: font(27.0, 600, "Segoe UI"),
                stats: font(15.5, 400, "Segoe UI"),
                steps: font(13.0, 600, "Segoe UI"),
                skip: font(15.0, 600, "Segoe UI"),
            };
            // The brain on the left, in a square of most of the height.
            let side = (h as f32 * 0.90) as usize;
            let canvas = Canvas::new(side, side);
            let centre = (w as f32 * 0.295, h as f32 * 0.5);
            let at = ((centre.0 - canvas.w as f32 / 2.0) as i32, (centre.1 - canvas.h as f32 / 2.0) as i32);
            let backdrop = backdrop(w, h, centre, side as f32);
            Some(View {
                hwnd,
                w,
                h,
                u,
                dc,
                dib,
                bits: bits.cast(),
                backdrop,
                brain: brain::build(),
                canvas,
                at,
                fonts,
                opened: Instant::now(),
                shown: 0.0,
                over_at: None,
                leaving: None,
                skip_rect: None,
                hover: false,
            })
        }
    }

    fn free(self) {
        // SAFETY: the objects `new` made, freed once.
        unsafe {
            let f = &self.fonts;
            for font in [f.eyebrow, f.percent, f.percent_sign, f.title, f.stats, f.steps, f.skip] {
                DeleteObject(font);
            }
            DeleteDC(self.dc);
            DeleteObject(self.dib);
        }
        let _ = self.hwnd;
    }

    fn render(&mut self, snap: &Snapshot, now: Instant) {
        let t = (now - self.opened).as_secs_f32();
        let target = snap.overall() as f32;
        // Ease towards the real progress, never back.
        self.shown = (self.shown + (target - self.shown) * 0.08).max(self.shown).min(1.0);
        if target >= 1.0 && self.shown > 0.995 {
            self.shown = 1.0;
        }
        let done = match (snap.step, self.over_at) {
            (progress::DONE, Some(at)) => ((now - at).as_secs_f32() / 1.2).min(1.0),
            _ => 0.0,
        };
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
                px[y * w + x] = if x < filled {
                    rgb(56.0 + 199.0 * k, 235.0 - 143.0 * k, 255.0 - 72.0 * k)
                } else {
                    rgb(26.0, 28.0, 46.0)
                };
            }
        }
        self.text(snap, t);
    }

    fn text(&mut self, snap: &Snapshot, t: f32) {
        let u = self.u;
        let x0 = (self.w as f32 * 0.585) as i32;
        let y = |v: f32| (v * u) as i32;
        let over = snap.step >= progress::DONE;

        let (eyebrow, title) = match snap.step {
            progress::DONE => ("SHADERS READY", "Starting the game".to_owned()),
            progress::FAILED => ("PRELOAD STOPPED", "Starting the game".to_owned()),
            progress::SHADERS => ("PRELOADING SHADERS", "Translating the shaders".to_owned()),
            progress::PIPELINES => ("PRELOADING SHADERS", "Building the pipelines".to_owned()),
            progress::LIBRARY => ("PRELOADING SHADERS", "Storing the pipeline library".to_owned()),
            _ => ("PRELOADING SHADERS", "Getting ready".to_owned()),
        };
        self.put(self.fonts.eyebrow, "NOVA", x0, y(118.0), CYAN, 3);
        let nova_w = self.width(self.fonts.eyebrow, "NOVA", 3);
        self.put(self.fonts.eyebrow, &format!("   \u{00B7}   {eyebrow}"), x0 + nova_w, y(118.0), if over { CYAN } else { PINK }, 3);

        // The percentage of the whole, big, with a small sign.
        let percent = format!("{}", (self.shown * 100.0).floor() as u32);
        self.put(self.fonts.percent, &percent, x0 - y(6.0), y(128.0), WHITE, 0);
        let pw = self.width(self.fonts.percent, &percent, 0);
        self.put(self.fonts.percent_sign, "%", x0 - y(6.0) + pw + y(6.0), y(196.0), SOFT, 0);

        self.put(self.fonts.title, &title, x0, y(282.0), WHITE, 0);
        let (first, second) = stats(snap, (Instant::now() - self.opened).as_secs_f64());
        self.put(self.fonts.stats, &first, x0, y(324.0), SOFT, 0);
        self.put(self.fonts.stats, &second, x0, y(348.0), DIM, 0);

        // The three steps: done ones pink, this one pulsing white, the rest dim.
        let names = ["01   TRANSLATE THE SHADERS", "02   BUILD THE PIPELINES", "03   STORE THE PIPELINE LIBRARY"];
        for (i, name) in names.iter().enumerate() {
            let n = i as u8 + 1;
            let yy = y(404.0 + 30.0 * i as f32);
            let (mark, color) = if over || n < snap.step {
                ("\u{25CF}", PINK)
            } else if n == snap.step {
                let k = 0.6 + 0.4 * (t * 4.0).sin().abs();
                let v = (150.0 + 105.0 * k) as u8;
                ("\u{25CF}", colorref(v, v, v))
            } else {
                ("\u{25CB}", DIM)
            };
            self.put(self.fonts.steps, mark, x0, yy, color, 0);
            self.put(self.fonts.steps, name, x0 + y(26.0), yy, color, 2);
        }

        // Skip, while the preload runs, with what it does on the line above it.
        self.skip_rect = None;
        let bottom = self.h - y(64.0);
        if !over {
            let label = "Skip and start the game  \u{203A}";
            let lw = self.width(self.fonts.skip, label, 0);
            let color = if self.hover { ORANGE } else { PINK };
            self.put(self.fonts.skip, label, x0, bottom, color, 0);
            self.skip_rect = Some(RECT { left: x0 - y(12.0), top: bottom - y(10.0), right: x0 + lw + y(12.0), bottom: bottom + y(30.0) });
            self.put(self.fonts.stats, "Skip or Esc starts the game now; what is done is kept.", x0, bottom - y(30.0), DIM, 0);
        } else {
            self.put(self.fonts.stats, "This window closes on its own.", x0, bottom, DIM, 0);
        }
    }

    /// Text at (x, y), with a soft shadow; `spacing`: extra pixels between letters (in layout
    /// pixels).
    fn put(&self, font: HFONT, s: &str, x: i32, y: i32, color: u32, spacing: i32) {
        let text = wide(s);
        let extra = (spacing as f32 * self.u).round() as i32;
        let shadow = (self.u.max(1.0)).round() as i32;
        // SAFETY: the memory DC of this view, on its thread.
        unsafe {
            SelectObject(self.dc, font);
            SetTextCharacterExtra(self.dc, extra);
            SetTextColor(self.dc, colorref(4, 4, 12));
            TextOutW(self.dc, x + shadow, y + shadow, text.as_ptr(), text.len() as i32);
            SetTextColor(self.dc, color);
            TextOutW(self.dc, x, y, text.as_ptr(), text.len() as i32);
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

/// The two lines under the step's title: how many of how many, then time left and elapsed.
fn stats(snap: &Snapshot, elapsed: f64) -> (String, String) {
    let first = match snap.step {
        progress::SHADERS => format!("{} shaders translated", thousands(snap.count)),
        progress::PIPELINES => match snap.total {
            None => "Counting the pipelines".to_owned(),
            Some(0) => "None new to build".to_owned(),
            Some(t) => {
                let failed = if snap.problems > 0 { format!("   \u{00B7}   {} failed", thousands(snap.problems)) } else { String::new() };
                format!("{} of {} pipelines{failed}", thousands(snap.count), thousands(t))
            }
        },
        progress::LIBRARY => match snap.total {
            None | Some(0) => "Nothing to store".to_owned(),
            Some(t) => format!("{} of {} stored", thousands(snap.count), thousands(t)),
        },
        progress::DONE => "Every shader is ready: no stops to make them while you play.".to_owned(),
        progress::FAILED => "What it did is kept; the console says why it stopped.".to_owned(),
        _ => "Looking at what is there".to_owned(),
    };
    let clock = format!("{}:{:02} elapsed", (elapsed / 60.0) as u64, (elapsed % 60.0) as u64);
    let second = match snap.part {
        Some(p) if snap.step < progress::DONE && (0.01..1.0).contains(&p) && snap.step_secs >= 8.0 => {
            format!("{} in this step   \u{00B7}   {clock}", left(snap.step_secs * (1.0 - p) / p))
        }
        _ => clock,
    };
    (first, second)
}

fn left(s: f64) -> String {
    if s < 45.0 {
        "Less than a minute left".to_owned()
    } else if s < 90.0 {
        "About a minute left".to_owned()
    } else if s < 5400.0 {
        format!("About {} min left", (s / 60.0).round())
    } else {
        format!("About {:.1} h left", s / 3600.0)
    }
}

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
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
    fn counts_have_thousands_marks() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(24_064), "24,064");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn the_lines_say_the_step_and_what_is_left() {
        let snap = Snapshot { step: progress::PIPELINES, count: 1200, total: Some(4800), problems: 2, part: Some(0.25), step_secs: 60.0 };
        let (a, b) = stats(&snap, 125.0);
        assert_eq!(a, "1,200 of 4,800 pipelines   \u{00B7}   2 failed");
        assert_eq!(b, "About 3 min left in this step   \u{00B7}   2:05 elapsed");
        let early = Snapshot { step_secs: 3.0, ..snap };
        assert_eq!(stats(&early, 5.0).1, "0:05 elapsed");
        let counting = Snapshot { total: None, part: None, ..snap };
        assert_eq!(stats(&counting, 5.0).0, "Counting the pipelines");
    }
}

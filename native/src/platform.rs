use crate::{
    app::{App, Cursor},
    draw::Canvas,
};
use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, AtomicPtr, Ordering},
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*},
    System::{Com::*, DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*},
    UI::{
        HiDpi::*,
        Input::{Ime::*, KeyboardAndMouse::*},
        Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, HDROP},
        WindowsAndMessaging::*,
    },
};
thread_local! {
    static HOST:RefCell<Option<Host>>=const{RefCell::new(None)};
    static WINDOW:Cell<HWND>=const{Cell::new(null_mut())};
}
// Workers may start before the first frame. Coalesce their notifications
// and drain them only in the outer message loop. Even if a modal Windows
// dialog consumes WM_APP, the flag survives until the UI can borrow App.
static SERVICE_WINDOW: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(null_mut());
static SERVICE_PENDING: AtomicBool = AtomicBool::new(false);

pub fn notify_service() {
    let hwnd = SERVICE_WINDOW.load(Ordering::Acquire);
    if !hwnd.is_null() && !SERVICE_PENDING.swap(true, Ordering::AcqRel) {
        unsafe {
            PostMessageW(hwnd, WM_APP, 0, 0);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn documents() -> Result<std::path::PathBuf, String> {
    use windows_sys::Win32::UI::Shell::{FOLDERID_Documents, SHGetKnownFolderPath};

    if cfg!(test) || std::env::var_os("STRATANOTE_TEST_VAULT").is_some() {
        let documents = crate::storage::config_dir()?.join("Documents");
        std::fs::create_dir_all(&documents).map_err(|e| e.to_string())?;
        return Ok(documents);
    }
    // Use the user's actual Documents location, including Windows folder redirection.
    unsafe {
        let mut ptr = null_mut();
        let hr = SHGetKnownFolderPath(&FOLDERID_Documents, 0, null_mut(), &mut ptr);
        let path = if hr >= 0 && !ptr.is_null() {
            windows::core::PWSTR(ptr).to_string().ok()
        } else {
            None
        };
        CoTaskMemFree(ptr.cast());
        path.map(std::path::PathBuf::from)
            .ok_or_else(|| "Documents is unavailable. Use Open folder to choose a location.".into())
    }
}

// A stdio session has no desktop window to own the clipboard.
#[cfg(test)]
pub(crate) fn copy_invitation(text: &str) -> bool {
    text.ends_with("/#invite=synthetic")
}

#[cfg(not(test))]
pub(crate) fn copy_invitation(text: &str) -> bool {
    unsafe {
        let hwnd = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        );
        if hwnd.is_null() {
            return false;
        }
        let old = WINDOW.with(|w| w.replace(hwnd));
        let copied = copy_text(text);
        WINDOW.with(|w| w.set(old));
        DestroyWindow(hwnd);
        copied
    }
}
pub fn copy(text: &str) {
    let _ = copy_text(text);
}
fn copy_text(text: &str) -> bool {
    let data = wide(text);
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2);
        if mem.is_null() {
            return false;
        }
        let p = GlobalLock(mem) as *mut u16;
        if p.is_null() {
            GlobalFree(mem);
            return false;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        GlobalUnlock(mem);
        if OpenClipboard(WINDOW.with(Cell::get)) == 0 {
            GlobalFree(mem);
            return false;
        }
        let ok = EmptyClipboard() != 0 && !SetClipboardData(13, mem).is_null();
        if !ok {
            GlobalFree(mem);
        }
        CloseClipboard();
        ok
    }
}
pub fn clipboard() -> String {
    unsafe {
        if OpenClipboard(WINDOW.with(Cell::get)) == 0 {
            return String::new();
        }
        let h = GetClipboardData(13);
        let mut text = String::new();
        if !h.is_null() {
            let p = GlobalLock(h) as *const u16;
            if !p.is_null() {
                let data = std::slice::from_raw_parts(p, GlobalSize(h) / 2);
                text = String::from_utf16_lossy(
                    &data[..data.iter().position(|c| *c == 0).unwrap_or(data.len())],
                );
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
        text
    }
}
pub fn image_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 * 1024 * 1024);
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits
}

pub fn clipboard_bitmap() -> Result<Option<image::DynamicImage>, String> {
    use windows_sys::Win32::System::{
        DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard},
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
    };
    const CF_DIB: u32 = 8;
    // The clipboard owns this allocation. Copy only the bounded DIB while
    // locked, then release the clipboard before any decoding or network I/O.
    let bytes = unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err("Clipboard busy. Try again.".into());
        }
        let handle = GetClipboardData(CF_DIB);
        if handle.is_null() {
            CloseClipboard();
            return Ok(None);
        }
        let size = if handle.is_null() {
            0
        } else {
            GlobalSize(handle)
        };
        let mut bytes = Vec::new();
        if (1..=128 * 1024 * 1024).contains(&size) {
            let pointer = GlobalLock(handle).cast::<u8>();
            if !pointer.is_null() {
                bytes.extend_from_slice(std::slice::from_raw_parts(pointer, size));
                GlobalUnlock(handle);
            }
        }
        CloseClipboard();
        bytes
    };
    if bytes.is_empty() {
        return Err("Choose a smaller clipboard image.".into());
    }
    decode_bitmap(&bytes).map(Some)
}

pub fn decode_bitmap(bytes: &[u8]) -> Result<image::DynamicImage, String> {
    use image::{codecs::bmp::BmpDecoder, ImageDecoder};
    let invalid = "Choose a smaller clipboard image.";
    let mut decoder = BmpDecoder::new_without_file_header(std::io::Cursor::new(bytes))
        .map_err(|_| "Cannot read this clipboard image.")?;
    let limits = image_limits();
    if decoder.total_bytes() > limits.max_alloc.unwrap_or_default() {
        return Err(invalid.into());
    }
    decoder.set_limits(limits).map_err(|_| invalid)?;
    let image = image::DynamicImage::from_decoder(decoder).map_err(|_| invalid)?;
    Ok(image)
}

pub fn quit() {
    WINDOW.with(|w| unsafe {
        PostMessageW(w.get(), WM_CLOSE, 0, 0);
    })
}
pub fn wake() {
    WINDOW.with(|w| unsafe {
        if !w.get().is_null() {
            InvalidateRect(w.get(), null(), 0);
        }
    })
}
// The shell owns the HDROP until this handler releases it. Copy the paths
// before opening files, including when an item is rejected.
struct FileDrop(HDROP);
impl Drop for FileDrop {
    fn drop(&mut self) {
        unsafe {
            DragFinish(self.0);
        }
    }
}
impl FileDrop {
    fn paths(&self) -> Result<Vec<std::path::PathBuf>, String> {
        use std::os::windows::ffi::OsStringExt;
        let count = unsafe { DragQueryFileW(self.0, u32::MAX, null_mut(), 0) };
        if !(1..=16).contains(&count) {
            return Err("Drop up to 16 photos at once.".into());
        }
        let mut paths = Vec::new();
        for i in 0..count {
            let n = unsafe { DragQueryFileW(self.0, i, null_mut(), 0) };
            if n == 0 || n > 32767 {
                return Err("Could not read the dropped file name.".into());
            }
            let mut buf = vec![0u16; n as usize + 1];
            if unsafe { DragQueryFileW(self.0, i, buf.as_mut_ptr(), n + 1) } != n {
                return Err("Could not read the dropped file name.".into());
            }
            paths.push(std::ffi::OsString::from_wide(&buf[..n as usize]).into());
        }
        Ok(paths)
    }
}
#[cfg(test)]
#[test]
fn native_shell_drop_returns_unicode_paths_in_order_and_client_position() {
    let names = "C:\\Pictures\\α.png\0C:\\Folder B\\shot.jpg\0\0"
        .encode_utf16()
        .collect::<Vec<_>>();
    unsafe {
        // DROPFILES has five 32-bit fields followed by the UTF-16 path list.
        let handle = GlobalAlloc(GMEM_MOVEABLE, 20 + names.len() * 2);
        assert!(!handle.is_null());
        let ptr = GlobalLock(handle).cast::<u32>();
        assert!(!ptr.is_null());
        std::ptr::copy_nonoverlapping([20u32, 960, 420, 0, 1].as_ptr(), ptr, 5);
        std::ptr::copy_nonoverlapping(names.as_ptr(), ptr.add(5).cast::<u16>(), names.len());
        GlobalUnlock(handle);
        let drop = FileDrop(handle);
        let mut point = POINT::default();
        assert_ne!(DragQueryPoint(drop.0, &mut point), 0);
        assert_eq!((point.x, point.y), (960, 420));
        let paths = drop.paths().unwrap();
        assert_eq!(paths[0], std::path::Path::new(r"C:\Pictures\α.png"));
        assert_eq!(paths[1], std::path::Path::new(r"C:\Folder B\shot.jpg"));
    }
}

struct Host {
    app: App,
    canvas: Canvas,
    dpi: f32,
    w: i32,
    h: i32,
    high: Option<u16>,
    theme: u8,
    frames: u32,
    waiting: Option<Instant>,
    index_ms: f64,
    bench: Option<(Instant, String, Option<f64>)>,
    test: bool,
}
fn pair(lp: LPARAM) -> (i32, i32) {
    (lp as i16 as i32, (lp >> 16) as i16 as i32)
}
unsafe fn ctrl() -> bool {
    GetKeyState(VK_CONTROL as i32) < 0
}
unsafe fn shift() -> bool {
    GetKeyState(VK_SHIFT as i32) < 0
}
fn client(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    unsafe { GetClientRect(hwnd, &mut r) };
    (r.right, r.bottom)
}
impl Host {
    fn scale(&self) -> f32 {
        self.dpi / 96.
    }
    fn size(&mut self, hwnd: HWND) {
        let (w, h) = client(hwnd);
        if w <= 0 || h <= 0 {
            return;
        }
        self.w = w;
        self.h = h;
        self.canvas.resize(w as u32, h as u32, self.dpi);
        self.app
            .size(w as f32 / self.scale(), h as f32 / self.scale());
    }
    fn title(&self, hwnd: HWND, title: &str) {
        unsafe {
            SetWindowTextW(hwnd, wide(title).as_ptr());
        }
    }
    fn apply_theme(&mut self, hwnd: HWND) {
        let id = self.app.theme().id;
        if self.theme != id {
            self.theme = id;
            let dark = (id != 2) as i32;
            unsafe {
                DwmSetWindowAttribute(hwnd, 20, &dark as *const _ as _, 4);
            }
        }
    }
    fn paint(&mut self, hwnd: HWND, dc: Option<isize>) {
        let bg = self.app.theme().bg;
        if let Some(hdc) = dc {
            if self.canvas.begin_dc(hdc, self.w, self.h, bg) {
                self.app.draw(&self.canvas);
                self.canvas.end_dc();
            }
            return;
        }
        self.canvas.begin(bg);
        self.app.draw(&self.canvas);
        if !self.canvas.end() {
            wake();
            return;
        }
        self.frames = self.frames.saturating_add(1);
        if self.test && self.frames == 1 {
            self.title(
                hwnd,
                &format!(
                    "Stratanote ready {} {} {:.0}dpi",
                    self.app.count(),
                    self.canvas.font_family(),
                    self.dpi
                ),
            );
            if self.app.scene == "bench" {
                self.waiting = Some(Instant::now())
            }
        }
        if !self.app.indexing() {
            if let Some(first_paint) = self.waiting.take() {
                self.index_ms = first_paint.elapsed().as_secs_f64() * 1000.;
                self.frames = 1;
                let results = self.app.bench_search();
                let now = Instant::now();
                self.app.graph_mode(true);
                self.bench = Some((now, results, None));
                wake()
            }
        }
        if let Some((start, search, first)) = &mut self.bench {
            if self.frames == 2 {
                wake()
            }
            if self.frames >= 3 && first.is_none() {
                *first = Some(start.elapsed().as_secs_f64() * 1000.0);
            }
            if first.is_some() && !self.app.graph.moving() {
                let result = format!(
                    "Stratanote ready {} {} graph two frames/settled {:.1}/{:.1} nodes/edges {:?} index after first {:.1}",
                    self.app.count(),
                    search,
                    first.unwrap(),
                    start.elapsed().as_secs_f64() * 1000.,
                    self.app.graph.counts(),self.index_ms
                );
                self.bench = None;
                self.title(hwnd, &result)
            }
        }
    }
    unsafe fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let (px, py) = pair(lp);
        let s = self.scale();
        let (x, y) = (px as f32 / s, py as f32 / s);
        let mut redraw = true;
        match msg {
            WM_CAPTURECHANGED | WM_CANCELMODE => self.app.cancel_drag(),
            WM_PRINTCLIENT | WM_PRINT => {
                self.paint(hwnd, Some(wp as isize));
                return Some(0);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                self.paint(hwnd, None);
                EndPaint(hwnd, &ps);
                redraw = false;
            }
            WM_SIZE => {
                if wp == SIZE_MINIMIZED as usize {
                    self.app.hidden = true;
                    redraw = false
                } else {
                    self.app.hidden = false;
                    self.size(hwnd)
                }
            }
            WM_DPICHANGED => {
                self.dpi = (wp & 65535) as f32;
                let r = &*(lp as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                self.size(hwnd);
            }
            WM_TIMER => {
                redraw = self.app.tick() | self.canvas.hover_animating();
            }
            WM_SETFOCUS => self.app.focus_window(true),
            WM_KILLFOCUS => self.app.focus_window(false),
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN => {
                if msg != WM_RBUTTONDOWN {
                    SetCapture(hwnd);
                }
                self.app.down(
                    x,
                    y,
                    shift(),
                    msg == WM_LBUTTONDBLCLK,
                    msg == WM_RBUTTONDOWN,
                );
            }
            WM_LBUTTONUP => {
                self.app.up(x, y);
                ReleaseCapture();
            }
            WM_MOUSEMOVE => {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                // The OS pointer never enters an offscreen test window. Let
                // the harness deliver leave events with the synthetic moves.
                if !self.test {
                    TrackMouseEvent(&mut track);
                }
                redraw = self.app.motion(x, y, wp & 1 != 0);
                self.cursor();
            }
            0x02a3 => redraw = self.app.motion(-100., -100., false),
            WM_SETCURSOR if lp & 65535 == HTCLIENT as isize => {
                self.cursor();
                return Some(1);
            }
            WM_MOUSEWHEEL => {
                let mut p = POINT { x: px, y: py };
                ScreenToClient(hwnd, &mut p);
                self.app
                    .wheel(p.x as f32 / s, p.y as f32 / s, (wp >> 16) as i16 as f32);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let ctrl = ctrl() || (self.test && lp & 0x10000000 != 0);
                let alt = GetKeyState(VK_MENU as i32) < 0;
                if msg == WM_SYSKEYDOWN && !ctrl {
                    return None;
                }
                self.app.key(
                    wp as u32,
                    ctrl,
                    shift() || (self.test && lp & 0x20000000 != 0),
                    alt,
                );
            }
            WM_CHAR => {
                let ch = wp as u16;
                if (0xd800..=0xdbff).contains(&ch) {
                    self.high = Some(ch);
                    return Some(0);
                }
                if ch < 32 || ch == 127 || (ctrl() && GetKeyState(VK_MENU as i32) >= 0) {
                    return Some(0);
                }
                let text = if let Some(hi) = self.high.take() {
                    String::from_utf16_lossy(&[hi, ch])
                } else {
                    String::from_utf16_lossy(&[ch])
                };
                self.app.insert(&text);
            }
            WM_IME_STARTCOMPOSITION => {
                let ctx = ImmGetContext(hwnd);
                if !ctx.is_null() {
                    let r = self.app.caret();
                    let pos = COMPOSITIONFORM {
                        dwStyle: CFS_POINT,
                        ptCurrentPos: POINT {
                            x: (r.x * s) as i32,
                            y: (r.y * s) as i32,
                        },
                        ..Default::default()
                    };
                    ImmSetCompositionWindow(ctx, &pos);
                    ImmReleaseContext(hwnd, ctx);
                }
                return None;
            }
            WM_QUERYENDSESSION => return Some(self.app.save_on_exit() as isize),
            WM_CLOSE => {
                if self.app.close() {
                    DestroyWindow(hwnd);
                    return Some(0);
                }
            }
            _ => return None,
        }
        self.apply_theme(hwnd);
        if redraw {
            wake();
        }
        Some(0)
    }
    unsafe fn cursor(&self) {
        let ptr = match self.app.cursor() {
            Cursor::Hand => IDC_HAND,
            Cursor::Text => IDC_IBEAM,
            Cursor::Resize => IDC_SIZEWE,
            Cursor::Arrow => IDC_ARROW,
        };
        SetCursor(LoadCursorW(null_mut(), ptr));
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_DROPFILES => {
            let files = FileDrop(wp as HDROP);
            let mut point = POINT::default();
            if DragQueryPoint(files.0, &mut point) != 0 {
                let paths = files.paths();
                drop(files);
                HOST.with(|h| {
                    if let Ok(mut state) = h.try_borrow_mut() {
                        if let Some(host) = state.as_mut() {
                            let scale = host.scale();
                            host.app.drop_photos(
                                paths,
                                point.x as f32 / scale,
                                point.y as f32 / scale,
                            );
                            wake();
                        }
                    }
                });
            }
            return 0;
        }
        WM_DESTROY => {
            SERVICE_WINDOW.store(null_mut(), Ordering::Release);
            PostQuitMessage(0);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_GETMINMAXINFO => {
            let s = GetDpiForWindow(hwnd) as f32 / 96.;
            (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT {
                x: (760. * s) as i32,
                y: (480. * s) as i32,
            };
            return 0;
        }
        _ => (),
    }
    // A synchronous Windows dialog or a focus change can pump messages.
    // Don't reenter the Rust UI while a command is mutating its state.
    let handled = HOST.with(|h| {
        if let Ok(mut state) = h.try_borrow_mut() {
            state.as_mut()?.handle(hwnd, msg, wp, lp)
        } else if matches!(msg, WM_CLOSE | WM_TIMER | WM_KEYDOWN | WM_CHAR) {
            Some(0)
        } else {
            None
        }
    });
    handled.unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
}
pub fn run() {
    unsafe {
        let _ = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32);
        if let Err(e) = start() {
            if std::env::var_os("STRATANOTE_TEST_VAULT").is_none() {
                MessageBoxW(
                    null_mut(),
                    wide(&e).as_ptr(),
                    wide("Stratanote").as_ptr(),
                    MB_OK,
                );
            }
        }
        HOST.with(|h| h.borrow_mut().take());
        CoUninitialize();
    }
}
unsafe fn start() -> Result<(), String> {
    let test = std::env::var_os("STRATANOTE_TEST_VAULT").is_some();
    let base = crate::storage::config_dir()?;
    std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(base.join("desktop.lock"))
        .map_err(|e| e.to_string())?;
    if lock.try_lock().is_err() {
        if !test {
            let other = FindWindowW(
                wide("StratanoteNative").as_ptr(),
                wide("Stratanote").as_ptr(),
            );
            if !other.is_null() {
                if IsIconic(other) != 0 {
                    ShowWindow(other, SW_RESTORE);
                }
                SetForegroundWindow(other);
                return Ok(());
            }
        }
        return Err("Another Stratanote window is using these settings.".into());
    }
    let instance = GetModuleHandleW(null());
    let class = wide("StratanoteNative");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        lpszClassName: class.as_ptr(),
        hInstance: instance,
        style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
        hIcon: LoadIconW(instance, 1usize as _),
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 {
        return Err("Could not register Stratanote window.".into());
    }
    let (x, y, ex) = if test {
        (-12000, -12000, WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW)
    } else {
        (CW_USEDEFAULT, CW_USEDEFAULT, 0)
    };
    let hwnd = CreateWindowExW(
        ex,
        class.as_ptr(),
        wide("Stratanote").as_ptr(),
        WS_OVERLAPPEDWINDOW,
        x,
        y,
        1100,
        750,
        null_mut(),
        null_mut(),
        instance,
        null(),
    );
    if hwnd.is_null() {
        return Err("Could not open a Windows desktop window.".into());
    }
    WINDOW.with(|w| w.set(hwnd));
    DragAcceptFiles(hwnd, 1);
    SERVICE_WINDOW.store(hwnd, Ordering::Release);
    let dpi = GetDpiForWindow(hwnd) as f32;
    let mut bounds = RECT {
        left: 0,
        top: 0,
        right: (1360. * dpi / 96.) as i32,
        bottom: (820. * dpi / 96.) as i32,
    };
    AdjustWindowRectExForDpi(&mut bounds, WS_OVERLAPPEDWINDOW, 0, ex, dpi as u32);
    let mut target_w = bounds.right - bounds.left;
    let mut target_h = bounds.bottom - bounds.top;
    if !test {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) != 0 {
            target_w = target_w.min(info.rcWork.right - info.rcWork.left);
            target_h = target_h.min(info.rcWork.bottom - info.rcWork.top);
            SetWindowPos(
                hwnd,
                null_mut(),
                info.rcWork.left + (info.rcWork.right - info.rcWork.left - target_w) / 2,
                info.rcWork.top + (info.rcWork.bottom - info.rcWork.top - target_h) / 2,
                target_w,
                target_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    } else {
        SetWindowPos(
            hwnd,
            null_mut(),
            x,
            y,
            target_w,
            target_h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    // Reading the vault is independent of creating the Direct2D device. Keep
    // window and COM objects on this thread while preparing the initial index.
    let workspace = std::thread::spawn(move || App::new(test));
    let canvas = Canvas::new(hwnd as isize, dpi)?;
    let mut host = Host {
        app: workspace
            .join()
            .map_err(|_| "Could not initialize the workspace.")?,
        canvas,
        dpi,
        w: 0,
        h: 0,
        frames: 0,
        waiting: None,
        index_ms: 0.,
        theme: 255,
        high: None,
        bench: None,
        test,
    };
    host.size(hwnd);
    host.apply_theme(hwnd);
    HOST.with(|s| *s.borrow_mut() = Some(host));
    ShowWindow(
        hwnd,
        if test {
            SW_SHOWNOACTIVATE
        } else {
            SW_SHOWNORMAL
        },
    );
    if test {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    UpdateWindow(hwnd);
    let mut message = MSG::default();
    let mut scheduled = None;
    loop {
        if SERVICE_PENDING.swap(false, Ordering::AcqRel)
            && HOST.with(|s| s.borrow_mut().as_mut().is_some_and(|host| host.app.poll()))
        {
            wake();
        }
        let next = HOST.with(|s| {
            s.borrow().as_ref().and_then(|host| {
                if !host.app.hidden && host.canvas.hover_animating() {
                    Some(16)
                } else {
                    host.app.interval()
                }
            })
        });
        if next != scheduled {
            KillTimer(hwnd, 1);
            if let Some(ms) = next {
                SetTimer(hwnd, 1, ms, None);
            }
            scheduled = next;
        }
        if GetMessageW(&mut message, null_mut(), 0, 0) <= 0 {
            break;
        }
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }
    Ok(())
}

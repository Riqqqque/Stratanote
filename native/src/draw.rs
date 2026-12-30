//! Windows display and offscreen rendering. All public positions are DIPs.
//! The window thread owns the factories, device targets and their caches.
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    os::windows::ffi::OsStrExt,
    time::Instant,
};
use windows::{
    core::{w, Interface, Result as WinResult, PCWSTR},
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::HDC,
        },
    },
};
use windows_numerics::Vector2;

pub type Color = u32;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        self.x <= x && x < self.x + self.w && self.y <= y && y < self.y + self.h
    }

    pub(crate) fn inset(self, x: f32, y: f32) -> Self {
        let x = x.min(self.w.max(0.) * 0.5);
        let y = y.min(self.h.max(0.) * 0.5);
        Self::new(self.x + x, self.y + y, self.w - 2. * x, self.h - 2. * y)
    }

    fn bounds(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w.max(0.0),
            bottom: self.y + self.h.max(0.0),
        }
    }

    fn rounded(self, radius: f32) -> D2D1_ROUNDED_RECT {
        let radius = radius.min(self.w.min(self.h) * 0.5).max(0.0);
        D2D1_ROUNDED_RECT {
            rect: self.bounds(),
            radiusX: radius,
            radiusY: radius,
        }
    }
}

struct Hover {
    bounds: Rect,
    start: Instant,
    from: f32,
    hot: bool,
    seen: bool,
    moving: bool,
}

impl Hover {
    fn sample(&self, now: Instant) -> (f32, bool) {
        let duration = if self.hot { 0.19 } else { 0.14 };
        let t = (now - self.start).as_secs_f32() / duration;
        if t >= 1. {
            return (if self.hot { 1. } else { 0. }, false);
        }
        // Reverse from the current position, even during a fast pointer sweep.
        let remaining = 1. - t;
        let level = if self.hot {
            let rise = 1. + remaining * remaining * (2. - 3. * remaining);
            self.from + (1. - self.from) * rise
        } else {
            self.from * remaining * remaining * (1. + 2. * t)
        };
        (level, true)
    }
}

// Always leave room for the peak of the pop. Keep partial rows and outlines
// inside the original hit area even at fractional scaling.
fn button_bounds(r: Rect, level: f32) -> Rect {
    let pad = 2.25_f32.min(r.h.max(0.) * 0.12);
    let mut visual = r.inset((1. - level).max(0.), pad);
    visual.y -= pad * (level / 1.14).clamp(0., 1.);
    visual
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub id: u8,
    pub bg: Color,
    pub side: Color,
    pub panel: Color,
    pub input: Color,
    pub ink: Color,
    pub strong: Color,
    pub sub: Color,
    pub dim: Color,
    pub line: Color,
    pub accent: Color,
    pub fill: Color,
    pub hover: Color,
    pub selected: Color,
}

impl Theme {
    pub const fn new(id: u8) -> Self {
        match id {
            1 => Self {
                id,
                bg: 0x1e1e1e,
                side: 0x191919,
                panel: 0x292929,
                input: 0x181818,
                ink: 0xdadada,
                strong: 0xeeeeee,
                sub: 0xbdbdbd,
                dim: 0xaaaaaa,
                line: 0x363636,
                accent: 0xb69aff,
                fill: 0x7654c6,
                hover: 0x383838,
                selected: 0x483961,
            },
            2 => Self {
                id,
                bg: 0xfffefa,
                side: 0xf3f3f0,
                panel: 0xffffff,
                input: 0xfcfcfb,
                ink: 0x303743,
                strong: 0x171e27,
                sub: 0x464f5b,
                dim: 0x5c6470,
                line: 0xdcdeda,
                accent: 0x6140ad,
                fill: 0x6344ae,
                hover: 0xe6e7e5,
                selected: 0xe4def7,
            },
            0 => Self {
                id: 0,
                bg: 0x000000,
                side: 0x000000,
                panel: 0x111111,
                input: 0x0a0a0a,
                ink: 0xe1e3e8,
                strong: 0xf1f3f7,
                sub: 0xc5c6ca,
                dim: 0xa3a3a3,
                line: 0x171717,
                accent: 0x60a5fa,
                fill: 0x245ed2,
                hover: 0x141414,
                selected: 0x1c1c1d,
            },
            _ => Self::new(1),
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::new(1)
    }
}

fn color(c: Color, opacity: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((c >> 16) & 255) as f32 / 255.0,
        g: ((c >> 8) & 255) as f32 / 255.0,
        b: (c & 255) as f32 / 255.0,
        a: opacity.clamp(0.0, 1.0),
    }
}

fn point(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

fn pixel_format(alpha: D2D1_ALPHA_MODE) -> D2D1_PIXEL_FORMAT {
    D2D1_PIXEL_FORMAT {
        format: DXGI_FORMAT_B8G8R8A8_UNORM,
        alphaMode: alpha,
    }
}

type BitmapKey = (u64, u32, u32);
const BITMAP_BUDGET: usize = 16 * 1024 * 1024;

// Track large previews separately so scrolling through a long note cannot
// evict every toolbar icon or leave hundreds of photos resident.
#[derive(Default)]
struct PreviewBudget(VecDeque<BitmapKey>);

impl PreviewBudget {
    fn touch(&mut self, key: BitmapKey, mut evict: impl FnMut(BitmapKey)) {
        let size = |(_, w, h): BitmapKey| w as usize * h as usize * 4;
        if size(key) <= 64 * 64 * 4 {
            return;
        }
        self.0.retain(|&k| k != key);
        self.0.push_back(key);
        let mut bytes: usize = self.0.iter().copied().map(size).sum();
        while self.0.len() > 12 || bytes > BITMAP_BUDGET {
            let old = self.0.pop_front().unwrap();
            bytes -= size(old);
            evict(old);
        }
    }
}

// Brushes and bitmaps belong to just one target. The print path must not
// borrow objects created by the display driver, even on the same monitor.
struct Surface {
    target: ID2D1RenderTarget,
    ink: ID2D1SolidColorBrush,
    current: Cell<Option<Color>>,
    clips: Cell<usize>,
    images: RefCell<HashMap<BitmapKey, ID2D1Bitmap>>,
    previews: RefCell<PreviewBudget>,
}

impl Surface {
    fn new(target: ID2D1RenderTarget) -> WinResult<Self> {
        let ink = unsafe { target.CreateSolidColorBrush(&color(0, 1.0), None)? };
        Ok(Self {
            target,
            ink,
            current: Cell::new(Some(0)),
            clips: Cell::new(0),
            images: RefCell::new(HashMap::new()),
            previews: RefCell::default(),
        })
    }

    fn brush(&self, c: Color) -> &ID2D1SolidColorBrush {
        if self.current.get() != Some(c) {
            unsafe {
                self.ink.SetColor(&color(c, 1.0));
            }
            self.current.set(Some(c));
        }
        &self.ink
    }

    fn begin(&self, bg: Color) {
        unsafe {
            self.target.BeginDraw();
            self.target.Clear(Some(&color(bg, 1.0)));
        }
    }

    fn pop(&self) {
        if let Some(n) = self.clips.get().checked_sub(1) {
            unsafe { self.target.PopAxisAlignedClip() };
            self.clips.set(n);
        }
    }

    fn end(&self) -> bool {
        while self.clips.get() > 0 {
            self.pop()
        }
        unsafe { self.target.EndDraw(None, None).is_ok() }
    }
}

fn properties(dpi: f32, kind: D2D1_RENDER_TARGET_TYPE) -> D2D1_RENDER_TARGET_PROPERTIES {
    D2D1_RENDER_TARGET_PROPERTIES {
        r#type: kind,
        pixelFormat: pixel_format(D2D1_ALPHA_MODE_IGNORE),
        dpiX: dpi,
        dpiY: dpi,
        ..Default::default()
    }
}

struct Display {
    window: ID2D1HwndRenderTarget,
    surface: Surface,
}

impl Display {
    fn create(factory: &ID2D1Factory, hwnd: HWND, size: D2D_SIZE_U, dpi: f32) -> WinResult<Self> {
        let props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: size,
            presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
        };
        unsafe {
            let window = factory
                .CreateHwndRenderTarget(&properties(dpi, D2D1_RENDER_TARGET_TYPE_DEFAULT), &props)
                .or_else(|_| {
                    factory.CreateHwndRenderTarget(
                        &properties(dpi, D2D1_RENDER_TARGET_TYPE_SOFTWARE),
                        &props,
                    )
                })?;
            let surface = Surface::new(window.cast()?)?;
            Ok(Self { window, surface })
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Style {
    size: u32,
    weight: u16,
    italic: bool,
    mono: bool,
}

impl Style {
    fn new(size: f32, weight: u16, italic: bool, mono: bool) -> Self {
        Self {
            size: size.to_bits(),
            weight,
            italic,
            mono,
        }
    }
}

#[derive(Clone)]
struct Layout {
    shape: IDWriteTextLayout,
    width: f32,
    height: f32,
}

impl Layout {
    fn advances(&self, text: &str) -> Vec<(usize, f32)> {
        // A cluster consumes at least one UTF-16 code unit. UTF-8 byte
        // length is a safe upper bound, including supplementary characters.
        let mut clusters = vec![DWRITE_CLUSTER_METRICS::default(); text.len()];
        let mut count = 0u32;
        if unsafe {
            self.shape
                .GetClusterMetrics(Some(&mut clusters), &mut count)
        }
        .is_err()
        {
            return Vec::new();
        }
        cluster_offsets(text, &clusters[..count as usize])
    }
}

fn cluster_offsets(text: &str, clusters: &[DWRITE_CLUSTER_METRICS]) -> Vec<(usize, f32)> {
    let mut out = Vec::with_capacity(clusters.len());
    let mut chars = text.chars();
    let (mut offset, mut advance) = (0, 0.0);
    for cluster in clusters {
        let mut units = usize::from(cluster.length);
        while units > 0 {
            let Some(c) = chars.next() else {
                return Vec::new();
            };
            let Some(left) = units.checked_sub(c.len_utf16()) else {
                return Vec::new();
            };
            units = left;
            offset += c.len_utf8();
        }
        advance += cluster.width;
        out.push((offset, advance));
    }
    out
}

struct Typeface {
    format: IDWriteTextFormat,
    layouts: HashMap<Box<str>, (u64, Layout)>,
}

struct Fonts {
    factory: IDWriteFactory,
    collection: Option<IDWriteFontCollection>,
    family: String,
    faces: HashMap<Style, Typeface>,
    stamp: u64,
    count: usize,
}

fn inter(factory: &IDWriteFactory) -> Option<(IDWriteFontCollection, String)> {
    let path = std::env::current_exe()
        .ok()?
        .parent()?
        .join("fonts/Inter.ttf");
    if !path.is_file() {
        return None;
    }
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let file = factory
            .CreateFontFileReference(PCWSTR(path.as_ptr()), None)
            .ok()?;
        let factory: IDWriteFactory5 = factory.cast().ok()?;
        let builder = factory.CreateFontSetBuilder().ok()?;
        builder.AddFontFile(&file).ok()?;
        let set = builder.CreateFontSet().ok()?;
        let collection: IDWriteFontCollection = factory
            .CreateFontCollectionFromFontSet(&set)
            .ok()?
            .cast()
            .ok()?;
        // Read the font's own family name. Static and variable distributions
        // of Inter do not necessarily use the same family string.
        let names = collection.GetFontFamily(0).ok()?.GetFamilyNames().ok()?;
        let len = names.GetStringLength(0).ok()? as usize;
        let mut name = vec![0; len + 1];
        names.GetString(0, &mut name).ok()?;
        Some((collection, String::from_utf16(&name[..len]).ok()?))
    }
}

impl Fonts {
    fn new() -> WinResult<Self> {
        let factory = unsafe { DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED)? };
        let (collection, family) = match inter(&factory) {
            Some((collection, name)) => (Some(collection), name),
            None => (None, "Segoe UI".into()),
        };
        Ok(Self {
            factory,
            collection,
            family,
            faces: HashMap::new(),
            stamp: 0,
            count: 0,
        })
    }

    fn format(&self, style: Style) -> WinResult<IDWriteTextFormat> {
        let name = if style.mono { "Consolas" } else { &self.family };
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let fonts = if style.mono {
            None
        } else {
            self.collection.as_ref()
        };
        let slant = if style.italic {
            DWRITE_FONT_STYLE_ITALIC
        } else {
            DWRITE_FONT_STYLE_NORMAL
        };
        unsafe {
            let format = self.factory.CreateTextFormat(
                PCWSTR(name.as_ptr()),
                fonts,
                DWRITE_FONT_WEIGHT(style.weight.into()),
                slant,
                DWRITE_FONT_STRETCH_NORMAL,
                f32::from_bits(style.size),
                w!("en-US"),
            )?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            Ok(format)
        }
    }

    fn shape(&mut self, text: &str, style: Style) -> Option<Layout> {
        if text.is_empty() || text.len() > u32::MAX as usize {
            return None;
        }
        self.stamp = self.stamp.wrapping_add(1);
        if let Some(face) = self.faces.get_mut(&style) {
            if let Some((stamp, layout)) = face.layouts.get_mut(text) {
                *stamp = self.stamp;
                return Some(layout.clone());
            }
        } else {
            let format = self.format(style).ok()?;
            if self.faces.len() >= 64 {
                self.faces.clear();
                self.count = 0;
            }
            self.faces.insert(
                style,
                Typeface {
                    format,
                    layouts: HashMap::new(),
                },
            );
        }
        let format = &self.faces.get(&style)?.format;
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut metrics = DWRITE_TEXT_METRICS::default();
        let shape = unsafe {
            let layout = self
                .factory
                .CreateTextLayout(&units, format, 1_000_000.0, 4096.0)
                .ok()?;
            layout.GetMetrics(&mut metrics).ok()?;
            layout
        };
        let layout = Layout {
            shape,
            width: metrics.widthIncludingTrailingWhitespace,
            height: metrics.height,
        };
        // Limit the cache by count and per-entry size. A long paragraph or
        // transient editor history must never become a second vault cache.
        if text.len() <= 384 {
            if self.count >= 512 {
                let oldest = self.stamp.saturating_sub(384);
                self.count = 0;
                for face in self.faces.values_mut() {
                    face.layouts.retain(|_, (last, _)| *last > oldest);
                    self.count += face.layouts.len();
                }
            }
            self.faces
                .get_mut(&style)?
                .layouts
                .insert(text.into(), (self.stamp, layout.clone()));
            self.count += 1;
        }
        Some(layout)
    }
}

pub struct Canvas {
    factory: ID2D1Factory,
    hwnd: HWND,
    dpi: f32,
    size: D2D_SIZE_U,
    display: Display,
    lost: bool,
    dc: Option<Surface>,
    fonts: RefCell<Fonts>,
    hover: RefCell<Vec<Hover>>,
    motion: Cell<bool>,
}

impl Canvas {
    pub fn new(hwnd: isize, dpi: f32) -> Result<Self, String> {
        let hwnd = HWND(hwnd as *mut _);
        let dpi = dpi.max(1.0);
        let size = D2D_SIZE_U {
            width: 1,
            height: 1,
        };
        let factory: ID2D1Factory = unsafe {
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("Direct2D initialization failed. {e}"))?
        };
        let display = Display::create(&factory, hwnd, size, dpi)
            .map_err(|e| format!("Cannot create the window surface. {e}"))?;
        let fonts = Fonts::new().map_err(|e| format!("DirectWrite initialization failed. {e}"))?;
        Ok(Self {
            hwnd,
            factory,
            dpi,
            size,
            display,
            fonts: RefCell::new(fonts),
            hover: RefCell::new(Vec::new()),
            motion: Cell::new(true),
            dc: None,
            lost: false,
        })
    }

    pub fn font_family(&self) -> String {
        self.fonts.borrow().family.clone()
    }

    pub fn resize(&mut self, w: u32, h: u32, dpi: f32) {
        if w == 0 || h == 0 {
            return;
        }
        if self.dpi != dpi {
            self.dpi = dpi.max(1.0);
            unsafe {
                self.display.window.SetDpi(self.dpi, self.dpi);
            }
        }
        if w != self.size.width || h != self.size.height {
            self.size = D2D_SIZE_U {
                width: w,
                height: h,
            };
            if unsafe { self.display.window.Resize(&self.size) }.is_err() {
                self.lost = true;
            }
        }
    }

    fn surface(&self) -> &Surface {
        self.dc.as_ref().unwrap_or(&self.display.surface)
    }

    pub fn begin(&mut self, bg: Color) {
        for h in self.hover.get_mut() {
            h.seen = false;
        }
        if self.lost {
            if let Ok(display) = Display::create(&self.factory, self.hwnd, self.size, self.dpi) {
                self.display = display;
                self.lost = false;
            }
        }
        self.display.surface.begin(bg);
    }

    pub fn end(&mut self) -> bool {
        self.hover.get_mut().retain(|h| h.seen);
        self.lost |= !self.display.surface.end();
        !self.lost
    }

    pub fn begin_dc(&mut self, hdc: isize, w: i32, h: i32, bg: Color) -> bool {
        if hdc == 0 || w <= 0 || h <= 0 || self.dc.is_some() {
            return false;
        }
        let bounds = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        let make_dc = || -> WinResult<Surface> {
            unsafe {
                let dc = self.factory.CreateDCRenderTarget(&properties(
                    self.dpi,
                    D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                ))?;
                dc.BindDC(HDC(hdc as *mut _), &bounds)?;
                Surface::new(dc.cast()?)
            }
        };
        let Ok(surface) = make_dc() else {
            return false;
        };
        surface.begin(bg);
        self.dc = Some(surface);
        true
    }

    pub fn end_dc(&mut self) {
        if let Some(surface) = self.dc.take() {
            surface.end();
        }
    }

    pub fn fill(&self, r: Rect, c: Color) {
        let s = self.surface();
        unsafe {
            s.target.FillRectangle(&r.bounds(), s.brush(c));
        }
    }

    pub fn overlay(&self, r: Rect, c: Color, opacity: f32) {
        let s = self.surface();
        s.current.set(None);
        unsafe {
            s.ink.SetColor(&color(c, opacity));
            s.target.FillRectangle(&r.bounds(), &s.ink);
        }
    }

    pub fn round(&self, r: Rect, radius: f32, c: Color) {
        let s = self.surface();
        unsafe {
            s.target
                .FillRoundedRectangle(&r.rounded(radius), s.brush(c));
        }
    }

    pub fn border(&self, r: Rect, radius: f32, c: Color, width: f32) {
        // Direct2D strokes straddle the path. The supplied rectangle is the
        // outside edge, including when it ends exactly at a scroll boundary.
        let half = width * 0.5;
        let outline = r.inset(half, half).rounded(radius - half);
        let s = self.surface();
        unsafe {
            s.target
                .DrawRoundedRectangle(&outline, s.brush(c), width, None);
        }
    }

    pub fn hover_animating(&self) -> bool {
        self.hover.borrow().iter().any(|h| h.moving)
    }

    pub fn animations(&self, enabled: bool) {
        if !enabled && self.motion.replace(false) {
            self.hover.borrow_mut().clear();
        } else if enabled {
            self.motion.set(true);
        }
    }

    /// Animate the content and outline together. The caller keeps the
    /// original rectangle for hit testing. Printing only samples live state.
    pub fn button(&self, r: Rect, hot: bool) -> Rect {
        if !self.motion.get() {
            return button_bounds(r, 0.);
        }
        let mut hover = self.hover.borrow_mut();
        let level = if let Some(h) = hover.iter_mut().find(|h| h.bounds == r) {
            let now = Instant::now();
            let (level, moving) = h.sample(now);
            if self.dc.is_none() {
                let changed = h.hot != hot;
                if changed {
                    h.start = now;
                    h.from = level;
                    h.hot = hot;
                }
                h.moving = moving || changed;
                h.seen = hot || h.moving;
            }
            level
        } else {
            if hot && self.dc.is_none() {
                hover.push(Hover {
                    bounds: r,
                    start: Instant::now(),
                    from: 0.,
                    hot: true,
                    seen: true,
                    moving: true,
                });
            }
            0.
        };
        button_bounds(r, level)
    }

    pub fn centered(&self, r: Rect, text: &str, size: f32, weight: u16, c: Color) {
        self.aligned(r, text, size, weight, c, true)
    }
    pub fn left(&self, r: Rect, text: &str, size: f32, weight: u16, c: Color) {
        self.aligned(r, text, size, weight, c, false)
    }
    fn aligned(&self, r: Rect, text: &str, size: f32, weight: u16, c: Color, center: bool) {
        let Some(layout) = self
            .fonts
            .borrow_mut()
            .shape(text, Style::new(size, weight, false, false))
        else {
            return;
        };
        let x = if center {
            r.x + (r.w - layout.width).max(0.) * 0.5
        } else {
            r.x
        };
        let y = r.y + (r.h - layout.height) * 0.5;
        let clip = layout.width > r.w || layout.height > r.h;
        if clip {
            self.clip(r);
        }
        let s = self.surface();
        unsafe {
            s.target.DrawTextLayout(
                point(x, y),
                &layout.shape,
                s.brush(c),
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
        if clip {
            self.pop();
        }
    }

    pub fn line(&self, x: f32, y: f32, x2: f32, y2: f32, c: Color, width: f32) {
        let s = self.surface();
        unsafe {
            s.target
                .DrawLine(point(x, y), point(x2, y2), s.brush(c), width, None);
        }
    }

    pub fn circle(&self, x: f32, y: f32, radius: f32, c: Color) {
        let s = self.surface();
        let ellipse = D2D1_ELLIPSE {
            point: point(x, y),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            s.target.FillEllipse(&ellipse, s.brush(c));
        }
    }

    pub fn clip(&self, r: Rect) {
        let s = self.surface();
        unsafe {
            s.target
                .PushAxisAlignedClip(&r.bounds(), D2D1_ANTIALIAS_MODE_ALIASED);
        }
        s.clips.set(s.clips.get() + 1);
    }

    pub fn pop(&self) {
        self.surface().pop();
    }

    pub fn text(&self, x: f32, y: f32, text: &str, size: f32, weight: u16, c: Color) {
        self.styled(x, y, text, size, weight, c, false, false);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn styled(
        &self,
        x: f32,
        y: f32,
        text: &str,
        size: f32,
        weight: u16,
        c: Color,
        italic: bool,
        mono: bool,
    ) {
        let key = Style::new(size, weight, italic, mono);
        if let Some(layout) = self.fonts.borrow_mut().shape(text, key) {
            let s = self.surface();
            unsafe {
                s.target.DrawTextLayout(
                    point(x, y),
                    &layout.shape,
                    s.brush(c),
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }
        }
    }

    pub fn measure(&self, text: &str, size: f32, weight: u16) -> f32 {
        self.width(text, size, weight, false, false)
    }

    pub fn width(&self, text: &str, size: f32, weight: u16, italic: bool, mono: bool) -> f32 {
        self.fonts
            .borrow_mut()
            .shape(text, Style::new(size, weight, italic, mono))
            .map_or(0.0, |l| l.width)
    }

    pub fn advances(
        &self,
        text: &str,
        size: f32,
        weight: u16,
        italic: bool,
        mono: bool,
    ) -> Vec<(usize, f32)> {
        self.fonts
            .borrow_mut()
            .shape(text, Style::new(size, weight, italic, mono))
            .map_or_else(Vec::new, |layout| layout.advances(text))
    }

    pub fn bitmap(&self, r: Rect, key: u64, w: u32, h: u32, pixels: impl FnOnce() -> Vec<u8>) {
        let Some(pitch) = w.checked_mul(4) else {
            return;
        };
        let Some(len) = (pitch as usize).checked_mul(h as usize) else {
            return;
        };
        if len == 0 || len > BITMAP_BUDGET {
            return;
        }
        let s = self.surface();
        let mut images = s.images.borrow_mut();
        let k = (key, w, h);
        if !images.contains_key(&k) {
            // Retain only the device bitmap. Regenerate the upload buffer on device loss.
            let bgra = pixels();
            if len > bgra.len() {
                return;
            }
            let prop = D2D1_BITMAP_PROPERTIES {
                pixelFormat: pixel_format(D2D1_ALPHA_MODE_PREMULTIPLIED),
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let size = D2D_SIZE_U {
                width: w,
                height: h,
            };
            let Ok(bitmap) = (unsafe {
                s.target
                    .CreateBitmap(size, Some(bgra.as_ptr().cast()), pitch, &prop)
            }) else {
                return;
            };
            if images.len() >= 256 {
                images.clear();
                s.previews.borrow_mut().0.clear();
            }
            images.insert(k, bitmap);
        }
        s.previews.borrow_mut().touch(k, |old| {
            images.remove(&old);
        });
        if let Some(bitmap) = images.get(&k) {
            unsafe {
                s.target.DrawBitmap(
                    bitmap,
                    Some(&r.bounds()),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_and_outline_stay_inside_hit_target() {
        for width in [20., 27.5, 32., 112., 428.] {
            let hit = Rect::new(9.5, 45.25, width, 29.);
            for step in 0..=115 {
                let visual = button_bounds(hit, step as f32 / 100.);
                let path = visual.inset(0.75, 0.75);
                assert!(path.x >= hit.x + 0.75 && path.y >= hit.y + 0.75);
                assert!(path.x + path.w + 0.75 <= hit.x + hit.w + 0.001);
                assert!(path.y + path.h + 0.75 <= hit.y + hit.h + 0.001);
            }
            assert!(button_bounds(hit, 1.13).y < button_bounds(hit, 1.).y);
            assert!(button_bounds(hit, 1.).y < button_bounds(hit, 0.).y);
            assert_eq!(button_bounds(hit, 1.14), button_bounds(hit, 2.));
        }
    }

    #[test]
    fn hover_reverses_without_a_jump_and_stops_at_rest() {
        use std::time::Duration;
        let start = Instant::now();
        let mut h = Hover {
            bounds: Rect::new(0., 0., 32., 30.),
            start,
            from: 0.,
            hot: true,
            seen: true,
            moving: true,
        };
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(h.sample(start), (0., true));
        assert!(h.sample(at(110)).0 > 1.08);
        assert_eq!(h.sample(at(200)), (1., false));
        let level = h.sample(at(55)).0;
        h.from = level;
        h.hot = false;
        h.start = at(55);
        assert_eq!(h.sample(at(55)).0, level);
        assert!(h.sample(at(125)).0 < level);
        assert_eq!(h.sample(at(201)), (0., false));
    }

    #[test]
    fn bitmap_budget_evicts_cold_previews_by_size_and_count() {
        let mut cache = PreviewBudget::default();
        for key in 0..4 {
            cache.touch((key, 960, 960), |_| panic!("evicted too early"));
        }
        cache.touch((0, 960, 960), |_| panic!("should reuse"));
        cache.touch((5, 64, 64), |_| panic!("icon"));
        cache.touch((4, 960, 960), |old| assert_eq!(old.0, 1));
        assert_eq!(cache.0.len(), 4);
        for key in 6..21 {
            cache.touch((key, 128, 128), |_| {});
        }
        assert_eq!(cache.0.len(), 12);
        assert_eq!(cache.0.front().unwrap().0, 9);
    }

    #[test]
    fn palette_and_half_open_rects() {
        assert_eq!(Theme::default(), Theme::new(1));
        assert_eq!(Theme::new(0).accent, 0x60a5fa);
        assert_eq!(Theme::new(255), Theme::default());
        assert_eq!(Theme::new(1).side, 0x191919);
        assert_eq!(Theme::new(2).bg, 0xfffefa);
        let left = Rect::new(0.0, 1.0, 40.0, 32.0);
        assert!(left.contains(0.0, 1.0));
        assert!(!left.contains(40.0, 5.0));
        assert!(!left.contains(1.0, 33.0));
        assert!(!Rect::default().contains(0.0, 0.0));
    }

    #[test]
    fn directwrite_cluster_offsets_respect_multibyte_text() {
        let mut fonts = Fonts::new().unwrap();
        let style = Style::new(14.0, 400, false, false);
        let s = "Cliff 夢 🪴 e\u{301} ";
        let layout = fonts.shape(s, style).unwrap();
        let positions = layout.advances(s);
        assert!(positions.iter().all(|(p, _)| s.is_char_boundary(*p)));
        let (end, advance) = positions.last().unwrap();
        assert_eq!(*end, s.len());
        assert!((advance - layout.width).abs() < 0.01);
        assert!(layout.width > fonts.shape(s.trim_end(), style).unwrap().width);
    }

    #[test]
    fn layout_cache_reuses_measurement_and_remains_bounded() {
        let mut fonts = Fonts::new().unwrap();
        let style = Style::new(14.0, 400, false, false);
        let expected = fonts.shape("Entry 1", style).unwrap();
        let repeated = fonts.shape("Entry 1", style).unwrap();
        assert_eq!(expected.shape.as_raw(), repeated.shape.as_raw());
        for n in 0..600 {
            fonts.shape(&format!("Entry {n}"), style).unwrap();
        }
        assert!(fonts.count <= 512);
        assert_eq!(fonts.count, fonts.faces[&style].layouts.len());
        assert_eq!(expected.width, fonts.shape("Entry 1", style).unwrap().width);
    }
}
